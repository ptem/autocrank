mod structure;

pub use structure::structure_manuscript_handler;

use crate::drivers::load_drivers;
use crate::manuscript::{
    CardSyncAction, FormatFormFields, ManuscriptEngine, WORKSPACE_MANUSCRIPT_NAMESPACE,
    compile_manuscript_pdf, create_manuscript, export_manuscript_to_gerby, inspect_manuscript,
    list_manuscripts, load_paper_manifest, manuscript_dir, parse_compile_error_summary,
    parse_fenced_manuscript, parse_format_config_fields, save_global_manuscript_format,
    save_paper_manifest, sync_manuscript_files, update_prose_block_in_file,
    validate_manuscript_slug, verify_manuscript_with_lock,
};
use crate::merkle::{evaluate_workspace, sha256_bytes};
use crate::web::http::{
    form_error_response, load_ws, load_ws_api, serve_pdf_file, verify_mutation, wants_json,
};
use crate::web::state::{
    AppState, append_job_line, next_job_id, percent_encode_query, register_job,
    try_claim_active_job,
};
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

pub(super) fn json_err(status: StatusCode, msg: impl Into<String>) -> Response {
    (
        status,
        Json(serde_json::json!({ "ok": false, "error": msg.into() })),
    )
        .into_response()
}

pub async fn manuscript_index_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<ManuscriptQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let list = list_manuscripts(&ws.root).unwrap_or_default();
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
    let Some(td) = pick_active_thread(&ws, q.t.as_deref()) else {
        return Err((StatusCode::NOT_FOUND, "No threads in workspace").into_response());
    };
    let ws_eval = evaluate_workspace(&ws);
    let drivers = load_drivers(&state.root).unwrap_or_default();
    let chrome = state.page_chrome().await;
    let html = render_manuscript_page(
        &ws,
        td,
        &ws_eval,
        &drivers,
        ManuscriptViewOpts {
            active_slug: None,
            active_job: None,
            msg: q.msg.as_deref(),
            err: q.err.as_deref(),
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
    let ws = load_ws(&state)?;
    let Some(td) = pick_active_thread(&ws, q.t.as_deref()) else {
        return Err((StatusCode::NOT_FOUND, "No threads in workspace").into_response());
    };
    let ws_eval = evaluate_workspace(&ws);
    let drivers = load_drivers(&state.root).unwrap_or_default();
    let active_job = if state.mode.is_read_only() {
        None
    } else {
        q.job.as_deref()
    };
    let chrome = state.page_chrome().await;
    let html = render_manuscript_page(
        &ws,
        td,
        &ws_eval,
        &drivers,
        ManuscriptViewOpts {
            active_slug: Some(&slug),
            active_job,
            msg: q.msg.as_deref(),
            err: q.err.as_deref(),
        },
        chrome,
    );
    Ok(Html(html).into_response())
}

pub async fn manuscript_partial_handler(
    State(state): State<Arc<AppState>>,
    AxPath(slug): AxPath<String>,
    Query(q): Query<ManuscriptQuery>,
) -> Result<Response, Response> {
    if validate_manuscript_slug(&slug).is_err() {
        return Err(json_err(StatusCode::BAD_REQUEST, "Invalid manuscript slug"));
    }
    let ws = load_ws_api(&state)?;
    let ws_eval = evaluate_workspace(&ws);
    let drivers = load_drivers(&state.root).unwrap_or_default();
    let active_job = if state.mode.is_read_only() {
        None
    } else {
        q.job.as_deref()
    };
    let payload = build_manuscript_partial(
        &ws,
        &ws_eval,
        &drivers,
        &slug,
        ManuscriptViewOpts {
            active_slug: Some(&slug),
            active_job,
            msg: q.msg.as_deref(),
            err: q.err.as_deref(),
        },
        state.mode,
        &state.csrf_token,
    )
    .map_err(|e| json_err(StatusCode::NOT_FOUND, e.to_string()))?;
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
    let ws = load_ws_api(&state)?;
    let dir = manuscript_dir(&ws.root, &slug)
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()).into_response())?;
    let pdf = dir.join("paper.pdf");
    if !pdf.is_file() {
        return Err((
            StatusCode::NOT_FOUND,
            "Manuscript PDF not found (compile paper.tex/paper.typ first)",
        )
            .into_response());
    }
    Ok(serve_pdf_file(&pdf, &headers, false))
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
    let ws = load_ws_api(&state)?;
    let ws_eval = evaluate_workspace(&ws);
    let insp = inspect_manuscript(&ws, &ws_eval, &slug)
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
    Ok(Html(render_manuscript_diff_fragment(
        slot,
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
}

pub async fn new_manuscript_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<NewManuscriptForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let ws_eval = evaluate_workspace(&ws);
    let raw_slug = if form.slug.trim().is_empty() {
        slugify(form.title.trim())
    } else {
        form.slug.trim().to_ascii_lowercase()
    };
    let eng = ManuscriptEngine::parse(&form.engine).unwrap_or(ManuscriptEngine::Tex);
    let authors: Vec<String> = form
        .authors
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    match create_manuscript(&ws, &ws_eval, &raw_slug, form.title.trim(), authors, eng) {
        Ok(_) => {
            let dest = format!("/manuscript/{}", percent_encode_query(&raw_slug));
            if wants_json(&headers) {
                Json(serde_json::json!({ "ok": true, "slug": raw_slug, "redirect": dest }))
                    .into_response()
            } else {
                Redirect::to(&dest).into_response()
            }
        }
        Err(e) => form_error_response(
            &headers,
            "/manuscript",
            StatusCode::BAD_REQUEST,
            e.to_string(),
        ),
    }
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
        return json_err(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() || req.prose_id.trim().is_empty() {
        return json_err(StatusCode::BAD_REQUEST, "Invalid slug or prose_id");
    }
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let ws_eval = evaluate_workspace(&ws);
    let exp =
        (!req.expected_source_sha256.is_empty()).then_some(req.expected_source_sha256.as_str());
    match update_prose_block_in_file(&ws, &ws_eval, &slug, &req.prose_id, &req.text, exp) {
        Ok(new_sha) => {
            let rendered_html = if req.text.trim().is_empty() {
                r#"<span class="subtle">Click to write prose...</span>"#.to_string()
            } else {
                crate::web::views::manuscript::render_manuscript_prose_preview(&req.text)
            };
            Json(serde_json::json!({
                "ok": true,
                "source_sha256": new_sha,
                "rendered_html": rendered_html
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
            json_err(code, msg)
        }
    }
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
        return json_err(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() {
        return json_err(StatusCode::BAD_REQUEST, "Invalid manuscript slug");
    }
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let ws_eval = evaluate_workspace(&ws);
    let act = match req.action.as_str() {
        "accept_slot" => CardSyncAction::AcceptSlot(req.slot),
        "accept_all_clean" => CardSyncAction::AcceptAllClean,
        "keep_local" => CardSyncAction::KeepLocalOverride(req.slot),
        other => {
            return json_err(
                StatusCode::BAD_REQUEST,
                format!("Unknown sync action `{other}`"),
            );
        }
    };
    if let Err(e) = sync_manuscript_files(&ws, &ws_eval, &slug, &act, &BTreeMap::new()) {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let drivers = load_drivers(&state.root).unwrap_or_default();
    match build_manuscript_partial(
        &ws,
        &ws_eval,
        &drivers,
        &slug,
        ManuscriptViewOpts {
            active_slug: Some(&slug),
            active_job: None,
            msg: None,
            err: None,
        },
        state.mode,
        &state.csrf_token,
    ) {
        Ok(partial) => Json(serde_json::json!({ "ok": true, "partial": partial })).into_response(),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct SaveFormatForm {
    #[serde(default)]
    csrf: String,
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
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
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
    let mut manifest = match load_paper_manifest(&ws.root, &slug) {
        Ok(m) => m,
        Err(e) => return json_err(StatusCode::NOT_FOUND, e.to_string()),
    };
    manifest.format = (!parsed_fmt.is_empty()).then_some(parsed_fmt);
    if let Err(e) = save_paper_manifest(&ws.root, &slug, &manifest) {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let ws_eval = evaluate_workspace(&ws);
    if let Err(e) = sync_manuscript_files(
        &ws,
        &ws_eval,
        &slug,
        &CardSyncAction::PreserveExisting,
        &BTreeMap::new(),
    ) {
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let dest = format!(
        "/manuscript/{}?msg=Paper+formatting+saved",
        percent_encode_query(&slug)
    );
    if wants_json(&headers) {
        let drivers = load_drivers(&state.root).unwrap_or_default();
        if let Ok(partial) = build_manuscript_partial(
            &ws,
            &ws_eval,
            &drivers,
            &slug,
            ManuscriptViewOpts {
                active_slug: Some(&slug),
                active_job: None,
                msg: Some("Paper formatting saved."),
                err: None,
            },
            state.mode,
            &state.csrf_token,
        ) {
            return Json(serde_json::json!({ "ok": true, "partial": partial })).into_response();
        }
        return Json(serde_json::json!({ "ok": true, "message": "Saved" })).into_response();
    }
    Redirect::to(&dest).into_response()
}

pub async fn save_settings_manuscript_format_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SaveFormatForm>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return json_err(code, msg);
    }
    let parsed_fmt = match parse_format_config_fields(form.to_fields()) {
        Ok(f) => f,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
    };

    if form.scope.eq_ignore_ascii_case("project") {
        let proj_path = state.root.join("project.toml");
        let raw = match fs::read_to_string(&proj_path) {
            Ok(s) => s,
            Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
        let mut cfg: crate::model::ProjectConfig = match toml::from_str(&raw) {
            Ok(c) => c,
            Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
        };
        cfg.manuscript_format = (!parsed_fmt.is_empty()).then_some(parsed_fmt);
        let out = match toml::to_string_pretty(&cfg) {
            Ok(s) => s,
            Err(e) => return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
        };
        if let Err(e) = atomic_write_bytes(&proj_path, out.as_bytes()) {
            return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
        }
        return Json(
            serde_json::json!({ "ok": true, "message": "Saved project paper formatting" }),
        )
        .into_response();
    }

    match save_global_manuscript_format(&parsed_fmt) {
        Ok(_) => {
            Json(serde_json::json!({ "ok": true, "message": "Saved global paper formatting" }))
                .into_response()
        }
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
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
        return json_err(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() {
        return json_err(StatusCode::BAD_REQUEST, "Invalid manuscript slug");
    }
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let manifest = match load_paper_manifest(&ws.root, &slug) {
        Ok(m) => m,
        Err(e) => return json_err(StatusCode::NOT_FOUND, e.to_string()),
    };
    let dir = match manuscript_dir(&ws.root, &slug) {
        Ok(d) => d,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let src_path = dir.join(manifest.engine.source_filename());
    let existing = fs::read(&src_path).unwrap_or_default();
    if !req.expected_source_sha256.is_empty()
        && sha256_bytes(&existing) != req.expected_source_sha256
    {
        return json_err(
            StatusCode::CONFLICT,
            "Manuscript source changed on disk; reload before saving.",
        );
    }
    let normalized = req.raw_text.replace("\r\n", "\n");
    if !req.acknowledge_card_edits {
        let existing_str = String::from_utf8_lossy(&existing);
        let modified_cards =
            detect_modified_card_blocks(&ws, &manifest, &existing_str, &normalized);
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
        return json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string());
    }
    let ws_eval = evaluate_workspace(&ws);
    let drivers = load_drivers(&state.root).unwrap_or_default();
    match build_manuscript_partial(
        &ws,
        &ws_eval,
        &drivers,
        &slug,
        ManuscriptViewOpts {
            active_slug: Some(&slug),
            active_job: None,
            msg: Some("Saved manuscript source."),
            err: None,
        },
        state.mode,
        &state.csrf_token,
    ) {
        Ok(partial) => Json(serde_json::json!({ "ok": true, "partial": partial })).into_response(),
        Err(e) => json_err(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()),
    }
}

#[derive(Deserialize, Default)]
pub struct ExportGerbyRequest {
    #[serde(default)]
    verified_only: bool,
}

pub async fn export_gerby_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Json(req): Json<ExportGerbyRequest>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_err(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() {
        return json_err(StatusCode::BAD_REQUEST, "Invalid manuscript slug");
    }
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let dir = match manuscript_dir(&ws.root, &slug) {
        Ok(d) => d,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
    };
    let out_dir = dir.join("gerby");
    let ws_eval = evaluate_workspace(&ws);
    match export_manuscript_to_gerby(&ws, &ws_eval, &slug, &out_dir, req.verified_only) {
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
        Err(e) => json_err(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

pub async fn compile_manuscript_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_err(code, msg);
    }
    if validate_manuscript_slug(&slug).is_err() {
        return json_err(StatusCode::BAD_REQUEST, "Invalid manuscript slug");
    }
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    match compile_manuscript_pdf(&ws, &slug).await {
        Ok((_pdf, log_tail)) => Json(serde_json::json!({
            "ok": true,
            "pdf_url": format!("/manuscript/{}/pdf", percent_encode_query(&slug)),
            "message": "Compiled paper.pdf.",
            "log_tail": log_tail
        }))
        .into_response(),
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

#[derive(Deserialize)]
pub struct VerifyWorkspaceManuscriptForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    driver: String,
}

pub async fn verify_workspace_manuscript_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Form(form): Form<VerifyWorkspaceManuscriptForm>,
) -> Response {
    if let Err(e) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return e.into_response();
    }
    if validate_manuscript_slug(&slug).is_err() {
        return (StatusCode::BAD_REQUEST, "Invalid manuscript slug").into_response();
    }
    let manifest = match load_paper_manifest(&state.root, &slug) {
        Ok(m) => m,
        Err(e) => {
            return form_error_response(
                &headers,
                &format!("/manuscript/{slug}"),
                StatusCode::NOT_FOUND,
                e.to_string(),
            );
        }
    };
    let rel_path = manifest.rel_source_path(&slug);
    let job_id = next_job_id("manuscript");
    let active_key = format!("manuscript:{WORKSPACE_MANUSCRIPT_NAMESPACE}/{rel_path}");
    let active_guard = match try_claim_active_job(&state, active_key, &job_id) {
        Ok(g) => g,
        Err(existing_job_id) => {
            return Redirect::to(&format!(
                "/manuscript/{}?job={existing_job_id}",
                percent_encode_query(&slug)
            ))
            .into_response();
        }
    };
    let job_guard = register_job(&state, job_id.clone());
    let state_bg = state;
    let rel_bg = rel_path;
    let driver_bg = form.driver;
    let jid_bg = job_id.clone();

    tokio::spawn(async move {
        let _active_guard = active_guard;
        let _job_guard = job_guard;
        append_job_line(
            &state_bg,
            &jid_bg,
            format!("Starting blind standalone seam audit on `{rel_bg}`..."),
        );
        match Workspace::load(&state_bg.root) {
            Ok(ws) => {
                let eff = crate::settings::load_effective_settings(&ws);
                let resolved_driver = if driver_bg.trim().is_empty() {
                    eff.default_referee_driver
                        .clone()
                        .unwrap_or_else(|| "claude-code".into())
                } else {
                    driver_bg.trim().to_string()
                };
                match verify_manuscript_with_lock(
                    &ws,
                    WORKSPACE_MANUSCRIPT_NAMESPACE,
                    &rel_bg,
                    &resolved_driver,
                    None,
                    eff.default_referee_effort,
                    false,
                    Some(&state_bg.evidence_lock),
                )
                .await
                {
                    Ok((pre, rec, inv)) => {
                        if let Some(ref inv) = inv {
                            for w in &inv.warnings {
                                append_job_line(&state_bg, &jid_bg, format!("[warn] {w}"));
                            }
                        }
                        for w in &pre.warnings {
                            append_job_line(
                                &state_bg,
                                &jid_bg,
                                format!("[precheck:warn:{}] {}", w.code, w.message),
                            );
                        }
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            format!("Verdict: {} ({})", rec.verdict, rec.reviewer),
                        );
                        for m in &rec.must_fix {
                            append_job_line(&state_bg, &jid_bg, format!("[MUST_FIX] {m}"));
                        }
                        for ig in &rec.ignorable {
                            append_job_line(&state_bg, &jid_bg, format!("[IGNORABLE] {ig}"));
                        }
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            "[done] Reload or click Checks/Seam audit to see updated receipt."
                                .into(),
                        );
                    }
                    Err(e) => append_job_line(&state_bg, &jid_bg, format!("[error] {e}")),
                }
            }
            Err(e) => append_job_line(&state_bg, &jid_bg, format!("[error] {e}")),
        }
    });

    Redirect::to(&format!(
        "/manuscript/{}?job={job_id}",
        percent_encode_query(&slug)
    ))
    .into_response()
}
