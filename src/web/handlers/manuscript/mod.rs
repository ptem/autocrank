mod audit;
mod history;
mod slots;
mod structure;

pub(in crate::web::handlers) use audit::{ManuscriptVerifyJobReq, spawn_manuscript_verify_job};
pub use audit::{
    manuscript_audit_report_handler, slot_audit_proof_handler, slot_fidelity_handler,
    verify_workspace_manuscript_handler,
};
pub use history::{redo_manuscript_handler, save_section_tex_handler, undo_manuscript_handler};
pub use slots::{
    edit_slot_handler, preview_tex_handler, slot_editor_handler, splice_backing_handler,
    update_meta_handler,
};
pub use structure::structure_manuscript_handler;

use crate::manuscript::{
    CardSyncAction, CreateManuscriptOptions, FormatFormFields, ManuscriptEngine,
    ManuscriptStartPreset, SeedTarget, compile_manuscript_pdf_cancellable, compute_slot_diff_hunks,
    create_manuscript_with_options, export_manuscript_to_gerby_with_backing, inspect_manuscript,
    list_manuscripts, load_paper_manifest, manuscript_dir, parse_compile_error_summary,
    parse_fenced_manuscript, parse_format_config_fields, read_optional_file,
    save_global_manuscript_format, save_paper_manifest, sync_manuscript_files,
    update_prose_block_in_file, validate_manuscript_slug,
};
use crate::merkle::sha256_bytes;
use crate::web::http::{
    form_error_response, json_error, load_ws_cached, load_ws_cached_api, serve_pdf_file,
    verify_mutation, wants_json,
};
use crate::web::state::AppState;
use crate::web::types::percent_encode_query;
use crate::web::views::manuscript::{
    ManuscriptViewOpts, build_manuscript_partial, render_manuscript_diff_fragment,
    render_manuscript_page,
};
use crate::workspace::{Workspace, atomic_write_bytes, is_valid_slug, slugify};
use axum::{
    Form, Json,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;

#[derive(Deserialize, Default)]
pub struct ManuscriptQuery {
    t: Option<String>,
    msg: Option<String>,
    err: Option<String>,
    job: Option<String>,
}

#[derive(Deserialize, Default)]
pub struct DiffQuery {
    slot: Option<String>,
}

fn pick_active_thread<'a>(
    ws: &'a Workspace,
    q_thread: Option<&str>,
) -> Option<&'a crate::workspace::ThreadData> {
    if let Some(t) = q_thread
        && let Some(td) = ws.threads.get(t)
    {
        return Some(td);
    }
    ws.threads.values().next()
}

pub async fn manuscript_index_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ManuscriptQuery>,
) -> Result<Response, Response> {
    let cw = load_ws_cached(&state).await?;
    let ws = &cw.ws;
    let (list, list_err) = match list_manuscripts(&ws.root) {
        Ok(l) => (l, None),
        Err(e) => (
            Vec::new(),
            Some(format!("Could not list manuscripts: {e:#}")),
        ),
    };
    if let Some(first) = list.first() {
        let mut dest = format!("/manuscript/{}", percent_encode_query(&first.slug));
        if let Some(ref t) = q.t
            && !t.is_empty()
            && is_valid_slug(t)
        {
            dest.push_str(&format!("?t={}", percent_encode_query(t)));
        }
        return Ok(Redirect::to(&dest).into_response());
    }
    let Some(td) = pick_active_thread(ws, q.t.as_deref()) else {
        return Ok(Redirect::to("/").into_response());
    };
    let ws_eval = cw.eval().await;
    let drivers = cw.drivers().await;
    let chrome = state.page_chrome().await;
    let err = q.err.as_deref().or(list_err.as_deref());
    let html = render_manuscript_page(
        ws,
        td,
        &ws_eval,
        &drivers,
        ManuscriptViewOpts {
            active_slug: None,
            active_job: None,
            msg: q.msg.as_deref(),
            err,
            history: None,
            precomputed_insp: None,
        },
        chrome,
    );
    Ok(Html(html).into_response())
}

pub async fn manuscript_page_handler(
    State(state): State<Arc<AppState>>,
    AxPath(slug): AxPath<String>,
    Query(q): Query<ManuscriptQuery>,
) -> Result<Response, Response> {
    if validate_manuscript_slug(&slug).is_err() {
        return Err((StatusCode::BAD_REQUEST, "Invalid manuscript slug").into_response());
    }
    let cw = load_ws_cached(&state).await?;
    let ws = &cw.ws;
    let Some(td) = pick_active_thread(ws, q.t.as_deref()) else {
        return Ok(Redirect::to("/").into_response());
    };
    let td_slug = td.slug.clone();
    let ws_eval = cw.eval().await;
    let drivers = cw.drivers().await;
    let insp = cw.manuscript_inspection(&slug).await.ok();
    let active_job = if state.mode.is_read_only() {
        None
    } else {
        q.job.clone()
    };
    let msg = q.msg.clone();
    let err = q.err.clone();
    let sync_ind = state.sync_indicator().await;
    let swarm_strip = state.swarm_strip_summary();
    let mode = state.mode;
    let csrf = state.csrf_token.clone();
    let history = state.manuscript_history_summary(&slug);
    let html = tokio::task::spawn_blocking(move || {
        let ws = &cw.ws;
        let td = &ws.threads[&td_slug];
        let chrome =
            crate::web::types::PageChrome::new(mode, &csrf, sync_ind).with_swarm_strip(swarm_strip);
        render_manuscript_page(
            ws,
            td,
            &ws_eval,
            &drivers,
            ManuscriptViewOpts {
                active_slug: Some(&slug),
                active_job: active_job.as_deref(),
                msg: msg.as_deref(),
                err: err.as_deref(),
                history: Some(&history),
                precomputed_insp: insp.as_deref(),
            },
            chrome,
        )
    })
    .await
    .map_err(|e| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            crate::web::http::internal_err_msg(&state, e, "Manuscript render task failed"),
        )
            .into_response()
    })?;
    Ok(Html(html).into_response())
}

pub async fn manuscript_partial_handler(
    State(state): State<Arc<AppState>>,
    AxPath(slug): AxPath<String>,
    Query(q): Query<ManuscriptQuery>,
) -> Result<Response, Response> {
    if validate_manuscript_slug(&slug).is_err() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Invalid manuscript slug",
        ));
    }
    let cw = load_ws_cached_api(&state).await?;
    let ws_eval = cw.eval().await;
    let drivers = cw.drivers().await;
    let insp = cw
        .manuscript_inspection(&slug)
        .await
        .map_err(|e| json_error(StatusCode::NOT_FOUND, e.to_string()))?;
    let active_job = if state.mode.is_read_only() {
        None
    } else {
        q.job.clone()
    };
    let msg = q.msg.clone();
    let err = q.err.clone();
    let mode = state.mode;
    let csrf = state.csrf_token.clone();
    let history = state.manuscript_history_summary(&slug);
    let payload = tokio::task::spawn_blocking(move || {
        build_manuscript_partial(
            &cw.ws,
            &ws_eval,
            &drivers,
            &slug,
            ManuscriptViewOpts {
                active_slug: Some(&slug),
                active_job: active_job.as_deref(),
                msg: msg.as_deref(),
                err: err.as_deref(),
                history: Some(&history),
                precomputed_insp: Some(insp.as_ref()),
            },
            mode,
            &csrf,
        )
    })
    .await
    .map_err(|e| json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
    .map_err(|e| json_error(StatusCode::NOT_FOUND, e.to_string()))?;
    Ok(Json(serde_json::json!({ "ok": true, "partial": payload })).into_response())
}

pub async fn manuscript_pdf_handler(
    State(state): State<Arc<AppState>>,
    AxPath(slug): AxPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if validate_manuscript_slug(&slug).is_err() {
        return Err((StatusCode::BAD_REQUEST, "Invalid manuscript slug").into_response());
    }
    let dir = manuscript_dir(&state.root, &slug)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()).into_response())?;
    let pdf = dir.join("paper.pdf");
    if !pdf.is_file() {
        return Err((
            StatusCode::NOT_FOUND,
            "Manuscript PDF not found (compile paper.tex/paper.typ first)",
        )
            .into_response());
    }
    Ok(serve_pdf_file(&pdf, &headers, false).await)
}

pub async fn manuscript_diff_handler(
    State(state): State<Arc<AppState>>,
    AxPath((slug, thread, card)): AxPath<(String, String, String)>,
    Query(q): Query<DiffQuery>,
) -> Result<Response, Response> {
    if validate_manuscript_slug(&slug).is_err() || !is_valid_slug(&thread) || !is_valid_slug(&card)
    {
        return Err((StatusCode::BAD_REQUEST, "Invalid slug").into_response());
    }
    let cw = load_ws_cached_api(&state).await?;
    let ws = &cw.ws;
    let ws_eval = cw.eval().await;
    let insp = inspect_manuscript(ws, &ws_eval, &slug)
        .map_err(|e| (StatusCode::NOT_FOUND, e.to_string()).into_response())?;
    let card_ref = format!("{thread}/{card}");
    let slot = q
        .slot
        .as_deref()
        .and_then(|s| insp.slots.get(s))
        .or_else(|| insp.slots.values().find(|s| s.card_ref == card_ref));
    let Some(slot) = slot else {
        return Err((StatusCode::NOT_FOUND, "Card slot not found in manuscript").into_response());
    };
    let hunks = compute_slot_diff_hunks(ws, &insp, slot);
    Ok(Html(render_manuscript_diff_fragment(
        slot,
        &hunks,
        insp.manifest.engine,
        state.mode.is_read_only(),
    ))
    .into_response())
}

#[derive(Deserialize)]
pub struct NewManuscriptForm {
    #[serde(default)]
    csrf: String,
    title: String,
    #[serde(default)]
    slug: String,
    #[serde(default)]
    authors: String,
    #[serde(default)]
    engine: String,
    #[serde(default)]
    preset: String,
    #[serde(default)]
    seed_thread: String,
    #[serde(default)]
    seed_for: String,
}

pub async fn new_manuscript_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<NewManuscriptForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let _ms_guard = state.manuscript_lock.lock().await;
    let cw = match load_ws_cached_api(&state).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let raw_slug = if form.slug.trim().is_empty() {
        slugify(form.title.trim())
    } else {
        form.slug.trim().to_ascii_lowercase()
    };
    let eng = ManuscriptEngine::parse(&form.engine).unwrap_or(ManuscriptEngine::Tex);
    let preset = ManuscriptStartPreset::parse(&form.preset).unwrap_or(ManuscriptStartPreset::Paper);
    let authors: Vec<String> = form
        .authors
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let seed = if !form.seed_for.trim().is_empty() {
        let sf = form.seed_for.trim();
        let Some((t, c)) = sf.split_once('/') else {
            return form_error_response(
                &headers,
                "/manuscript",
                StatusCode::BAD_REQUEST,
                format!("Invalid target card `{sf}` (expected `<thread>/<card>`)"),
            );
        };
        if t.trim().is_empty() || c.trim().is_empty() {
            return form_error_response(
                &headers,
                "/manuscript",
                StatusCode::BAD_REQUEST,
                format!("Invalid target card `{sf}` (expected `<thread>/<card>`)"),
            );
        }
        Some(SeedTarget::Prereqs {
            thread: t.trim().to_string(),
            card: c.trim().to_string(),
        })
    } else if !form.seed_thread.trim().is_empty() {
        Some(SeedTarget::Thread(form.seed_thread.trim().to_string()))
    } else {
        None
    };
    let title = form.title.trim().to_string();
    let is_json = wants_json(&headers);
    let ws_eval = cw.eval().await;
    history::with_manuscript_domain_lock(Arc::clone(&state), move |_state| {
        match create_manuscript_with_options(
            &cw.ws,
            &ws_eval,
            CreateManuscriptOptions {
                slug: raw_slug.clone(),
                title,
                authors,
                engine: eng,
                preset,
                abstract_text: None,
                seed,
            },
        ) {
            Ok(_) => {
                let dest = format!("/manuscript/{}", percent_encode_query(&raw_slug));
                if is_json {
                    Json(serde_json::json!({ "ok": true, "slug": raw_slug, "redirect": dest }))
                        .into_response()
                } else {
                    Redirect::to(&dest).into_response()
                }
            }
            Err(e) => {
                if is_json {
                    json_error(StatusCode::BAD_REQUEST, e.to_string())
                } else {
                    Redirect::to(&format!(
                        "/manuscript?err={}",
                        percent_encode_query(&e.to_string())
                    ))
                    .into_response()
                }
            }
        }
    })
    .await
}

#[derive(Deserialize)]
pub struct SaveProseRequest {
    prose_id: String,
    text: String,
    #[serde(default)]
    expected_source_sha256: String,
}

pub async fn save_prose_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Json(req): Json<SaveProseRequest>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() || req.prose_id.trim().is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "Invalid slug or prose_id");
    }
    let _ms_guard = state.manuscript_lock.lock().await;
    let cw = match load_ws_cached_api(&state).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let ws_eval = cw.eval().await;
    history::with_manuscript_domain_lock(Arc::clone(&state), move |state| {
        let ws = &cw.ws;
        let before = history::capture_before_snapshot(&ws.root, &slug);
        let exp =
            (!req.expected_source_sha256.is_empty()).then_some(req.expected_source_sha256.as_str());
        match update_prose_block_in_file(ws, &ws_eval, &slug, &req.prose_id, &req.text, exp) {
            Ok(new_sha) => {
                let coalesce_key = format!("prose:{}", req.prose_id);
                history::record_after_snapshot(
                    &state,
                    &slug,
                    "Edit prose",
                    Some(&coalesce_key),
                    before,
                );
                let hist_summary = state.manuscript_history_summary(&slug);
                let rendered_html = if req.text.trim().is_empty() {
                    r#"<span class="subtle">Click to write prose...</span>"#.to_string()
                } else {
                    crate::web::views::manuscript::render_manuscript_prose_preview_for_slug(
                        ws, &ws_eval, &slug, &req.text,
                    )
                };
                Json(serde_json::json!({
                    "ok": true,
                    "source_sha256": new_sha,
                    "rendered_html": rendered_html,
                    "history": hist_summary
                }))
                .into_response()
            }
            Err(e) => {
                let msg = e.to_string();
                let code = if msg.starts_with("CONFLICT:") {
                    StatusCode::CONFLICT
                } else {
                    StatusCode::BAD_REQUEST
                };
                json_error(code, msg)
            }
        }
    })
    .await
}

#[derive(Deserialize)]
pub struct SyncCardsRequest {
    action: String,
    #[serde(default)]
    slot: String,
}

pub async fn sync_cards_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Json(req): Json<SyncCardsRequest>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() {
        return json_error(StatusCode::BAD_REQUEST, "Invalid manuscript slug");
    }
    let _ms_guard = state.manuscript_lock.lock().await;
    let cw = match load_ws_cached_api(&state).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let ws_eval = cw.eval().await;
    history::with_manuscript_domain_lock(Arc::clone(&state), move |state| {
        let ws = &cw.ws;
        let before = history::capture_before_snapshot(&ws.root, &slug);
        let (act, hist_label) = match req.action.as_str() {
            "accept_slot" => (CardSyncAction::AcceptSlot(req.slot), "Accept card update"),
            "accept_all_clean" => (CardSyncAction::AcceptAllClean, "Sync all clean cards"),
            "keep_local" => (
                CardSyncAction::KeepLocalOverride(req.slot),
                "Keep local wording",
            ),
            other => {
                return json_error(
                    StatusCode::BAD_REQUEST,
                    format!("Unknown sync action `{other}`"),
                );
            }
        };
        if let Err(e) = sync_manuscript_files(ws, &ws_eval, &slug, &act, &BTreeMap::new()) {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
        history::record_after_snapshot(&state, &slug, hist_label, None, before);
        match history::build_partial_for_state(&state, ws, &ws_eval, &slug, None, None) {
            Ok(partial) => {
                Json(serde_json::json!({ "ok": true, "partial": partial })).into_response()
            }
            Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        }
    })
    .await
}

#[derive(Deserialize)]
pub struct SaveFormatForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    thread: String,
    #[serde(default)]
    scope: String,
    #[serde(default)]
    preset: String,
    #[serde(default)]
    font_size: String,
    #[serde(default)]
    margins: String,
    #[serde(default)]
    eq_numbering: String,
    #[serde(default)]
    thm_numbering: String,
    #[serde(default)]
    bib_style: String,
    #[serde(default)]
    notation: String,
    #[serde(default)]
    extra_preamble: String,
}

impl SaveFormatForm {
    fn to_fields(&self) -> FormatFormFields<'_> {
        FormatFormFields {
            preset: &self.preset,
            font_size: &self.font_size,
            margins: &self.margins,
            eq_numbering: &self.eq_numbering,
            thm_numbering: &self.thm_numbering,
            bib_style: &self.bib_style,
            extra_preamble: &self.extra_preamble,
        }
    }
}

pub async fn save_paper_format_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Form(form): Form<SaveFormatForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if validate_manuscript_slug(&slug).is_err() {
        return (StatusCode::BAD_REQUEST, "Invalid manuscript slug").into_response();
    }
    let _ms_guard = state.manuscript_lock.lock().await;
    let cw = match load_ws_cached_api(&state).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let ws_eval = cw.eval().await;
    let parsed_fmt = match parse_format_config_fields(form.to_fields()) {
        Ok(f) => f,
        Err(e) => {
            return form_error_response(
                &headers,
                &format!("/manuscript/{slug}"),
                StatusCode::BAD_REQUEST,
                e.to_string(),
            );
        }
    };
    let notation_raw = form.notation.trim().to_string();
    let notation_parsed = if notation_raw.is_empty() {
        None
    } else {
        match crate::manuscript::NotationStyle::parse(&notation_raw) {
            Some(crate::manuscript::NotationStyle::Compact) => Some(None),
            Some(n) => Some(Some(n)),
            None => {
                return form_error_response(
                    &headers,
                    &format!("/manuscript/{slug}"),
                    StatusCode::BAD_REQUEST,
                    format!("Unknown notation style `{notation_raw}`"),
                );
            }
        }
    };
    let is_json = wants_json(&headers);
    history::with_manuscript_domain_lock(Arc::clone(&state), move |state| {
        let ws = &cw.ws;
        let before = history::capture_before_snapshot(&ws.root, &slug);
        let mut manifest = match load_paper_manifest(&ws.root, &slug) {
            Ok(m) => m,
            Err(e) => return json_error(StatusCode::NOT_FOUND, e.to_string()),
        };
        manifest.format = (!parsed_fmt.is_empty()).then_some(parsed_fmt);
        if let Some(n_opt) = notation_parsed {
            manifest.notation = n_opt;
        }
        if let Err(e) = save_paper_manifest(&ws.root, &slug, &manifest) {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
        if let Err(e) = sync_manuscript_files(
            ws,
            &ws_eval,
            &slug,
            &CardSyncAction::PreserveExisting,
            &BTreeMap::new(),
        ) {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
        history::record_after_snapshot(&state, &slug, "Update paper format", None, before);
        let dest = format!(
            "/manuscript/{}?msg=Paper+formatting+saved",
            percent_encode_query(&slug)
        );
        if is_json {
            if let Ok(partial) = history::build_partial_for_state(
                &state,
                ws,
                &ws_eval,
                &slug,
                Some("Paper formatting saved."),
                None,
            ) {
                return Json(serde_json::json!({ "ok": true, "partial": partial })).into_response();
            }
            return Json(serde_json::json!({ "ok": true, "message": "Saved" })).into_response();
        }
        Redirect::to(&dest).into_response()
    })
    .await
}

pub async fn save_settings_manuscript_format_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SaveFormatForm>,
) -> Response {
    use crate::web::handlers::settings::{settings_err, settings_ok, verify_settings_mutation};
    if let Err(resp) = verify_settings_mutation(&state, &headers, &form.csrf) {
        return resp;
    }
    let thread = Some(form.thread.as_str());
    let err = |st, m: &str| settings_err(&headers, thread, "workspace", None, st, m);
    let parsed_fmt = match parse_format_config_fields(form.to_fields()) {
        Ok(f) => f,
        Err(e) => return err(StatusCode::BAD_REQUEST, &e.to_string()),
    };

    if form.scope.eq_ignore_ascii_case("project") {
        let proj_path = state.root.join("project.toml");
        let raw = match fs::read_to_string(&proj_path) {
            Ok(s) => s,
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
        let mut cfg: crate::model::ProjectConfig = match toml::from_str(&raw) {
            Ok(c) => c,
            Err(e) => return err(StatusCode::BAD_REQUEST, &e.to_string()),
        };
        cfg.manuscript_format = (!parsed_fmt.is_empty()).then_some(parsed_fmt);
        let out = match toml::to_string_pretty(&cfg) {
            Ok(s) => s,
            Err(e) => return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
        };
        if let Err(e) = atomic_write_bytes(&proj_path, out.as_bytes()) {
            return err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string());
        }
        let msg = "Saved project paper formatting.";
        return settings_ok(
            &headers,
            thread,
            "workspace",
            None,
            msg,
            serde_json::json!({ "ok": true, "message": msg }),
        );
    }

    match save_global_manuscript_format(&parsed_fmt) {
        Ok(_) => {
            let msg = "Saved global paper formatting.";
            settings_ok(
                &headers,
                thread,
                "workspace",
                None,
                msg,
                serde_json::json!({ "ok": true, "message": msg }),
            )
        }
        Err(e) => err(StatusCode::INTERNAL_SERVER_ERROR, &e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct SaveSourceRequest {
    raw_text: String,
    #[serde(default)]
    expected_source_sha256: String,
    #[serde(default)]
    acknowledge_card_edits: bool,
}

#[derive(serde::Serialize)]
struct ModifiedCardBlockNotice {
    slot: String,
    card_ref: String,
    title: String,
    kind: &'static str,
}

fn detect_modified_card_blocks(
    ws: &Workspace,
    manifest: &crate::manuscript::PaperManifest,
    old_raw: &str,
    new_raw: &str,
) -> Vec<ModifiedCardBlockNotice> {
    let old_parsed = parse_fenced_manuscript(old_raw, manifest.engine);
    let new_parsed = parse_fenced_manuscript(new_raw, manifest.engine);
    let mut out = Vec::new();
    for (card_ref, slot_id, _, _) in manifest.placed_cards() {
        let Some(old_blk) = old_parsed.card_blocks.get(&slot_id) else {
            continue;
        };
        let title = card_ref
            .split_once('/')
            .and_then(|(th, cid)| ws.threads.get(th)?.claims.get(cid))
            .map(|c| c.frontmatter.title.clone())
            .unwrap_or_else(|| card_ref.clone());
        match new_parsed.card_blocks.get(&slot_id) {
            None => out.push(ModifiedCardBlockNotice {
                slot: slot_id,
                card_ref,
                title,
                kind: "fence_removed",
            }),
            Some(new_blk) if old_blk.body.trim() != new_blk.body.trim() => {
                out.push(ModifiedCardBlockNotice {
                    slot: slot_id,
                    card_ref,
                    title,
                    kind: "edited",
                });
            }
            _ => {}
        }
    }
    out
}

pub async fn save_source_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Json(req): Json<SaveSourceRequest>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() {
        return json_error(StatusCode::BAD_REQUEST, "Invalid manuscript slug");
    }
    let _ms_guard = state.manuscript_lock.lock().await;
    let cw = match load_ws_cached_api(&state).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let ws_eval = cw.eval().await;
    history::with_manuscript_domain_lock(Arc::clone(&state), move |state| {
        let ws = &cw.ws;
        let before = history::capture_before_snapshot(&ws.root, &slug);
        let manifest = match load_paper_manifest(&ws.root, &slug) {
            Ok(m) => m,
            Err(e) => return json_error(StatusCode::NOT_FOUND, e.to_string()),
        };
        let dir = match manuscript_dir(&ws.root, &slug) {
            Ok(d) => d,
            Err(e) => return json_error(StatusCode::BAD_REQUEST, e.to_string()),
        };
        let src_path = dir.join(manifest.engine.source_filename());
        let existing = match read_optional_file(&src_path) {
            Ok(s) => s,
            Err(e) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
        if !req.expected_source_sha256.is_empty()
            && sha256_bytes(existing.as_bytes()) != req.expected_source_sha256
        {
            return json_error(
                StatusCode::CONFLICT,
                "Manuscript source changed on disk; reload before saving.",
            );
        }
        let normalized = req.raw_text.replace("\r\n", "\n");
        if !req.acknowledge_card_edits {
            let modified_cards = detect_modified_card_blocks(ws, &manifest, &existing, &normalized);
            if !modified_cards.is_empty() {
                return Json(serde_json::json!({
                    "ok": false,
                    "needs_confirmation": true,
                    "modified_cards": modified_cards
                }))
                .into_response();
            }
        }
        if let Err(e) = atomic_write_bytes(&src_path, normalized.as_bytes()) {
            return json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
        history::record_after_snapshot(&state, &slug, "Edit raw source", None, before);
        match history::build_partial_for_state(
            &state,
            ws,
            &ws_eval,
            &slug,
            Some("Saved manuscript source."),
            None,
        ) {
            Ok(partial) => {
                Json(serde_json::json!({ "ok": true, "partial": partial })).into_response()
            }
            Err(e) => json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        }
    })
    .await
}

#[derive(Deserialize, Default)]
pub struct ExportGerbyRequest {
    #[serde(default)]
    verified_only: bool,
    #[serde(default)]
    include_backing: bool,
}

pub async fn export_gerby_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Json(req): Json<ExportGerbyRequest>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() {
        return json_error(StatusCode::BAD_REQUEST, "Invalid manuscript slug");
    }
    let cw = match load_ws_cached_api(&state).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let ws = &cw.ws;
    let ws_eval = cw.eval().await;
    let out_dir = match crate::fsutil::verify_anchored_dir_chain(
        &ws.root,
        &format!("manuscripts/{slug}/gerby"),
    ) {
        Ok(d) => d,
        Err(e) => return json_error(StatusCode::BAD_REQUEST, e.to_string()),
    };
    match export_manuscript_to_gerby_with_backing(
        ws,
        &ws_eval,
        &slug,
        &out_dir,
        req.verified_only,
        req.include_backing,
    ) {
        Ok(stats) => {
            let rel_out = format!("manuscripts/{slug}/gerby/");
            let skip_note = if stats.cards_skipped_unverified > 0 {
                format!(", {} unverified skipped", stats.cards_skipped_unverified)
            } else {
                String::new()
            };
            Json(serde_json::json!({
                "ok": true,
                "out_rel": rel_out,
                "stats": stats,
                "message": format!(
                    "Exported Gerby fileset to {} ({} chapter(s), {} card(s), {} tags / {} new{skip_note}).",
                    rel_out,
                    stats.chapters,
                    stats.cards_exported,
                    stats.total_tags,
                    stats.newly_minted_tags
                )
            }))
            .into_response()
        }
        Err(e) => json_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

pub async fn compile_manuscript_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() {
        return json_error(StatusCode::BAD_REQUEST, "Invalid manuscript slug");
    }
    let cw = match load_ws_cached_api(&state).await {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    let ws = &cw.ws;
    let ws_eval = cw.eval().await;
    match compile_manuscript_pdf_cancellable(ws, &slug, Some(state.shutdown_rx())).await {
        Ok((pdf_path, log_tail)) => {
            let pdf_version = fs::metadata(&pdf_path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis().to_string())
                .unwrap_or_else(|| chrono::Utc::now().timestamp_millis().to_string());
            let pdf_anchors = inspect_manuscript(ws, &ws_eval, &slug)
                .map(|i| i.pdf_anchors)
                .unwrap_or_default();
            Json(serde_json::json!({
                "ok": true,
                "pdf_url": format!("/manuscript/{}/pdf", percent_encode_query(&slug)),
                "pdf_version": pdf_version,
                "pdf_anchors": pdf_anchors,
                "message": "Compiled paper.pdf.",
                "log_tail": log_tail
            }))
            .into_response()
        }
        Err(e) => {
            let sum = parse_compile_error_summary(&e.to_string());
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "ok": false,
                    "error": sum.headline,
                    "error_line": sum.error_line,
                    "log_excerpt": sum.excerpt
                })),
            )
                .into_response()
        }
    }
}
