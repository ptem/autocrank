use crate::drivers::DriverConfig;
use crate::model::{EffortLevel, VerificationMode};
use crate::settings::{
    ColorScheme, CustomThemeColors, EditorDefault, EffectiveSettings, LocalSettingsFile,
    PreviewWidth, SettingsScope, load_global_settings, load_local_settings_file_strict,
    load_repo_settings, normalize_hex_color, normalize_theme, parse_command_vec,
    remove_driver_in_scope, repo_settings_path, resolve_effective_settings, save_local_settings,
    save_project_config, save_thread_config, upsert_driver_in_scope, user_settings_path,
};
use crate::web::http::{
    load_ws, load_ws_api, require_default_thread, require_default_thread_or_redirect,
    require_thread, save_err_response, verify_mutation, verify_mutation_json, wants_json,
};
use crate::web::state::AppState;
use crate::web::types::percent_encode_query;
use crate::web::views;
use crate::workspace::Workspace;
use axum::{
    Form,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, header},
    response::{Html, IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize, Default)]
pub struct SettingsQuery {
    pub t: Option<String>,
    pub section: Option<String>,
    pub scope: Option<String>,
    pub msg: Option<String>,
    pub err: Option<String>,
}

fn settings_redirect(
    thread: Option<&str>,
    section: &str,
    scope: Option<&str>,
    msg: Option<&str>,
    err: Option<&str>,
) -> String {
    let mut params = Vec::new();
    if let Some(t) = thread.filter(|s| !s.is_empty()) {
        params.push(format!("t={}", percent_encode_query(t)));
    }
    params.push(format!("section={}", percent_encode_query(section)));
    if let Some(sc) = scope.filter(|s| !s.is_empty()) {
        params.push(format!("scope={}", percent_encode_query(sc)));
    }
    if let Some(m) = msg.filter(|s| !s.is_empty()) {
        params.push(format!("msg={}", percent_encode_query(m)));
    }
    if let Some(e) = err.filter(|s| !s.is_empty()) {
        params.push(format!("err={}", percent_encode_query(e)));
    }
    format!("/settings?{}", params.join("&"))
}

pub(crate) fn settings_err(
    headers: &HeaderMap,
    thread: Option<&str>,
    section: &str,
    scope: Option<&str>,
    status: StatusCode,
    err: &str,
) -> Response {
    if wants_json(headers) {
        save_err_response(headers, status, err)
    } else {
        Redirect::to(&settings_redirect(thread, section, scope, None, Some(err))).into_response()
    }
}

pub(crate) fn settings_ok(
    headers: &HeaderMap,
    thread: Option<&str>,
    section: &str,
    scope: Option<&str>,
    msg: &str,
    payload: serde_json::Value,
) -> Response {
    if wants_json(headers) {
        axum::Json(payload).into_response()
    } else {
        Redirect::to(&settings_redirect(thread, section, scope, Some(msg), None)).into_response()
    }
}

pub(crate) fn verify_settings_mutation(
    state: &AppState,
    headers: &HeaderMap,
    form_csrf: &str,
) -> Result<(), Response> {
    let csrf_opt = (!form_csrf.is_empty()).then_some(form_csrf);
    if wants_json(headers) {
        verify_mutation_json(state, headers, csrf_opt)
    } else {
        verify_mutation(state, headers, csrf_opt).map_err(IntoResponse::into_response)
    }
}

async fn load_ws_for_settings(
    state: &AppState,
    headers: &HeaderMap,
) -> Result<Arc<Workspace>, Response> {
    if !wants_json(headers) {
        return load_ws(state).await;
    }
    match state.cached_workspace().await {
        Ok(cw) => Ok(Arc::clone(&cw.ws)),
        Err(e) => {
            if !state.mode.is_read_only()
                && crate::web::http::is_git_merge_in_progress_async(&state.root).await
            {
                Err(save_err_response(
                    headers,
                    StatusCode::CONFLICT,
                    "Workspace has an unresolved Git merge conflict. Open /sync to resolve.",
                ))
            } else {
                Err(save_err_response(
                    headers,
                    StatusCode::INTERNAL_SERVER_ERROR,
                    e.to_string(),
                ))
            }
        }
    }
}

fn effective_appearance_json(eff: &EffectiveSettings) -> serde_json::Value {
    let custom_theme = if eff.theme == "custom" {
        let l = &eff.custom_theme.light;
        let d = &eff.custom_theme.dark;
        serde_json::json!({
            "light": { "live": l.live, "success": l.success, "warning": l.warning, "error": l.error, "brand": l.brand },
            "dark": { "live": d.live, "success": d.success, "warning": d.warning, "error": d.error, "brand": d.brand }
        })
    } else {
        serde_json::Value::Null
    };
    serde_json::json!({
        "theme": eff.theme,
        "color_scheme": eff.color_scheme.as_str(),
        "editor_default": eff.editor_default.as_str(),
        "preview_width": eff.preview_width.as_str(),
        "show_full_model_slugs": eff.show_full_model_slugs,
        "board_group_sources": eff.board_group_sources,
        "board_preview_default_open": eff.board_preview_default_open,
        "custom_theme": custom_theme,
    })
}

fn parse_tristate_bool(raw: &str) -> Option<bool> {
    match raw.trim() {
        "1" | "true" => Some(true),
        "0" | "false" => Some(false),
        _ => None,
    }
}

fn non_empty_trimmed(raw: &str) -> Option<String> {
    let v = raw.trim();
    (!v.is_empty()).then(|| v.to_string())
}

fn resolve_settings_target<'a>(
    ws: &'a Workspace,
    q: &SettingsQuery,
    redirect_empty: bool,
) -> Result<
    (
        &'a crate::workspace::ThreadData,
        &'static str,
        SettingsScope,
    ),
    Response,
> {
    let td = match q.t.as_deref() {
        Some(slug) if ws.threads.contains_key(slug) => require_thread(ws, slug)?,
        _ if redirect_empty => require_default_thread_or_redirect(ws)?,
        _ => require_default_thread(ws)?,
    };
    let section = views::normalize_settings_section(q.section.as_deref().unwrap_or("appearance"));
    let scope = q
        .scope
        .as_deref()
        .map(SettingsScope::parse)
        .unwrap_or(SettingsScope::Global);
    Ok((td, section, scope))
}

pub async fn settings_page_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<SettingsQuery>,
) -> Result<Response, Response> {
    let cw = crate::web::http::load_ws_cached(&state).await?;
    let ws = &cw.ws;
    let (td, section, scope) = resolve_settings_target(ws, &q, true)?;
    let ws_eval = cw.eval().await;
    let chrome = state
        .page_chrome()
        .await
        .with_thread_board_attention(&td.slug, &ws_eval);
    let html = views::render_settings_page(
        ws,
        td,
        section,
        scope,
        q.msg.as_deref(),
        q.err.as_deref(),
        chrome,
    );
    Ok(Html(html).into_response())
}

pub async fn settings_overlay_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<SettingsQuery>,
) -> Result<Response, Response> {
    let ws = load_ws_api(&state).await?;
    let (td, section, scope) = resolve_settings_target(&ws, &q, false)?;
    let html = views::render_settings_overlay(
        &ws,
        td,
        section,
        scope,
        q.msg.as_deref(),
        q.err.as_deref(),
        &state.csrf_token,
    );
    Ok(([(header::CACHE_CONTROL, "no-store")], Html(html)).into_response())
}

#[derive(Deserialize)]
pub struct SaveLocalSettingsForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub thread: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub section: String,
    #[serde(default)]
    pub reset: String,
    #[serde(default)]
    pub sync_auto_check_secs: String,
    #[serde(default)]
    pub default_dev_driver: String,
    #[serde(default)]
    pub default_referee_driver: String,
    #[serde(default)]
    pub default_dev_effort: String,
    #[serde(default)]
    pub default_referee_effort: String,
    #[serde(default)]
    pub theme: String,
    #[serde(default)]
    pub custom_dark_live: String,
    #[serde(default)]
    pub custom_dark_success: String,
    #[serde(default)]
    pub custom_dark_warning: String,
    #[serde(default)]
    pub custom_dark_error: String,
    #[serde(default)]
    pub custom_dark_brand: String,
    #[serde(default)]
    pub custom_light_live: String,
    #[serde(default)]
    pub custom_light_success: String,
    #[serde(default)]
    pub custom_light_warning: String,
    #[serde(default)]
    pub custom_light_error: String,
    #[serde(default)]
    pub custom_light_brand: String,
    #[serde(default)]
    pub color_scheme: String,
    #[serde(default)]
    pub editor_default: String,
    #[serde(default)]
    pub preview_width: String,
    #[serde(default)]
    pub show_full_model_slugs: String,
    #[serde(default)]
    pub board_group_sources: String,
    #[serde(default)]
    pub board_preview_default_open: String,
    #[serde(default)]
    pub allow_unattended_workers: String,
    #[serde(default)]
    pub allow_unsandboxed_lab_scripts: Option<String>,
    #[serde(default)]
    pub manuscript_char_cap: String,
    #[serde(default)]
    pub referee_eval: Option<String>,
    #[serde(default)]
    pub referee_eval_max_rounds: Option<String>,
    #[serde(default)]
    pub driver_billing: Option<String>,
    #[serde(default)]
    pub sandbox_touched: Option<String>,
    #[serde(default)]
    pub sandbox_backend: Option<String>,
    #[serde(default)]
    pub sandbox_on_unavailable: Option<String>,
    #[serde(default)]
    pub sandbox_lab_scripts: Option<String>,
    #[serde(default)]
    pub sandbox_pdf_parsers: Option<String>,
    #[serde(default)]
    pub sandbox_pdf_compilers: Option<String>,
    #[serde(default)]
    pub sandbox_checks: Option<String>,
    #[serde(default)]
    pub sandbox_extra_ro_mode: Option<String>,
    #[serde(default)]
    pub sandbox_extra_ro_paths: Option<String>,
    #[serde(default)]
    pub sandbox_extra_rw_mode: Option<String>,
    #[serde(default)]
    pub sandbox_extra_rw_paths: Option<String>,
}

fn parse_palette(
    prefix: &str,
    theme_is_custom: bool,
    hues: [&str; 5],
) -> Result<Option<CustomThemeColors>, String> {
    let [live, success, warning, error, brand] = hues;
    let has_any = theme_is_custom || hues.iter().any(|s| !s.trim().is_empty());
    if !has_any {
        return Ok(None);
    }
    let hex = |label: &str, raw: &str| -> Result<Option<String>, String> {
        let t = raw.trim();
        if t.is_empty() {
            return Ok(None);
        }
        normalize_hex_color(t)
            .map(Some)
            .ok_or_else(|| format!("Invalid {prefix} {label} hex color `{t}` (use #rrggbb)."))
    };
    let c = CustomThemeColors {
        live: hex("live/accent", live)?,
        success: hex("clean/verified", success)?,
        warning: hex("attention/warning", warning)?,
        error: hex("error/suspect", error)?,
        brand: hex("brand mark", brand)?,
    };
    Ok((!c.is_empty()).then_some(c))
}

fn parse_sandbox_paths_field(
    mode: Option<&str>,
    raw_paths: Option<&str>,
    existing: Option<&Vec<String>>,
) -> Result<Option<Vec<String>>, String> {
    match mode.map(str::trim) {
        None => Ok(existing.cloned()),
        Some("" | "inherit" | "none") => Ok(None),
        Some("custom") => {
            let paths = crate::sandbox::parse_extra_paths_textarea(raw_paths.unwrap_or(""))?;
            Ok(Some(paths))
        }
        Some(other) => Err(format!("Invalid sandbox folder mode `{other}`.")),
    }
}

fn parse_sandbox_settings_form(
    form: &SaveLocalSettingsForm,
    existing: &LocalSettingsFile,
) -> Result<(Option<crate::sandbox::SandboxConfigFile>, bool), String> {
    let sandbox_active =
        form.section.trim() == "sandbox" || form.sandbox_touched.as_deref() == Some("1");
    let any_sent = form.sandbox_backend.is_some()
        || form.sandbox_on_unavailable.is_some()
        || form.sandbox_lab_scripts.is_some()
        || form.sandbox_pdf_parsers.is_some()
        || form.sandbox_pdf_compilers.is_some()
        || form.sandbox_checks.is_some()
        || form.sandbox_extra_ro_mode.is_some()
        || form.sandbox_extra_rw_mode.is_some();
    if !sandbox_active || !any_sent {
        return Ok((existing.sandbox.clone(), false));
    }
    let is_global = SettingsScope::parse(&form.scope) == SettingsScope::Global;
    let prev = existing.sandbox.clone().unwrap_or_default();
    fn parse_opt(raw: Option<&str>) -> Option<Option<&str>> {
        match raw.map(str::trim) {
            None => None,
            Some("" | "inherit") => Some(None),
            Some(v) => Some(Some(v)),
        }
    }
    let mut backend = match parse_opt(form.sandbox_backend.as_deref()) {
        None => prev.backend,
        Some(None) => None,
        Some(Some(v)) => Some(
            crate::sandbox::SandboxBackendChoice::parse(v)
                .ok_or_else(|| format!("Invalid sandbox setting `{v}`."))?,
        ),
    };
    let mut on_unavailable = match parse_opt(form.sandbox_on_unavailable.as_deref()) {
        None => prev.on_unavailable,
        Some(None) => None,
        Some(Some(v)) => Some(
            crate::sandbox::SandboxUnavailablePolicy::parse(v)
                .ok_or_else(|| format!("Invalid sandbox fallback policy `{v}`."))?,
        ),
    };
    let parse_surf =
        |raw: Option<&str>, cur: Option<crate::sandbox::SandboxSurfacePolicy>| match parse_opt(raw)
        {
            None => Ok(cur),
            Some(None) => Ok(None),
            Some(Some(v)) => crate::sandbox::SandboxSurfacePolicy::parse(v)
                .map(Some)
                .ok_or_else(|| format!("Invalid sandbox rule `{v}`.")),
        };
    let mut lab_scripts = parse_surf(form.sandbox_lab_scripts.as_deref(), prev.lab_scripts)?;
    let mut pdf_parsers = parse_surf(form.sandbox_pdf_parsers.as_deref(), prev.pdf_parsers)?;
    let mut pdf_compilers = parse_surf(form.sandbox_pdf_compilers.as_deref(), prev.pdf_compilers)?;
    let mut checks = parse_surf(form.sandbox_checks.as_deref(), prev.checks)?;
    let mut extra_ro_paths = parse_sandbox_paths_field(
        form.sandbox_extra_ro_mode.as_deref(),
        form.sandbox_extra_ro_paths.as_deref(),
        prev.extra_ro_paths.as_ref(),
    )?;
    let mut extra_rw_paths = parse_sandbox_paths_field(
        form.sandbox_extra_rw_mode.as_deref(),
        form.sandbox_extra_rw_paths.as_deref(),
        prev.extra_rw_paths.as_ref(),
    )?;
    // On Global scope, omit built-in default values so resetting to defaults clears `[sandbox]`.
    if is_global {
        if backend == Some(crate::sandbox::SandboxBackendChoice::Auto) {
            backend = None;
        }
        if on_unavailable == Some(crate::sandbox::SandboxUnavailablePolicy::BlockLabWarnOthers) {
            on_unavailable = None;
        }
        for s in [
            &mut lab_scripts,
            &mut pdf_parsers,
            &mut pdf_compilers,
            &mut checks,
        ] {
            if *s == Some(crate::sandbox::SandboxSurfacePolicy::Strict) {
                *s = None;
            }
        }
        if extra_ro_paths.as_ref().is_some_and(Vec::is_empty) {
            extra_ro_paths = None;
        }
        if extra_rw_paths.as_ref().is_some_and(Vec::is_empty) {
            extra_rw_paths = None;
        }
    }
    let sb = crate::sandbox::SandboxConfigFile {
        backend,
        on_unavailable,
        lab_scripts,
        pdf_parsers,
        pdf_compilers,
        checks,
        extra_ro_paths,
        extra_rw_paths,
    };
    Ok(((!sb.is_empty()).then_some(sb), true))
}

fn parse_local_settings_form(
    form: &SaveLocalSettingsForm,
    existing: &LocalSettingsFile,
) -> Result<LocalSettingsFile, String> {
    if form.reset == "1" {
        return Ok(LocalSettingsFile::default());
    }
    let sync_auto_check_secs = match form.sync_auto_check_secs.trim() {
        "" | "inherit" => None,
        raw => match raw.parse::<u64>() {
            Ok(n) if n <= 86_400 => Some(n),
            _ => return Err("Invalid sync auto-check interval.".to_string()),
        },
    };
    let theme = match form.theme.trim() {
        "" | "inherit" => None,
        raw => normalize_theme(Some(raw)),
    };
    let is_custom = theme.as_deref() == Some("custom");
    let custom_theme_dark = parse_palette(
        "dark",
        is_custom,
        [
            &form.custom_dark_live,
            &form.custom_dark_success,
            &form.custom_dark_warning,
            &form.custom_dark_error,
            &form.custom_dark_brand,
        ],
    )?;
    let custom_theme_light = parse_palette(
        "light",
        is_custom,
        [
            &form.custom_light_live,
            &form.custom_light_success,
            &form.custom_light_warning,
            &form.custom_light_error,
            &form.custom_light_brand,
        ],
    )?;
    fn parse_opt(s: &str) -> Option<&str> {
        match s.trim() {
            "" | "inherit" => None,
            raw => Some(raw),
        }
    }
    let (sandbox, sandbox_submitted) = parse_sandbox_settings_form(form, existing)?;
    Ok(LocalSettingsFile {
        sync_auto_check_secs,
        default_dev_driver: non_empty_trimmed(&form.default_dev_driver),
        default_referee_driver: non_empty_trimmed(&form.default_referee_driver),
        default_dev_effort: parse_opt(&form.default_dev_effort).and_then(EffortLevel::parse),
        default_referee_effort: parse_opt(&form.default_referee_effort)
            .and_then(EffortLevel::parse),
        theme,
        custom_theme: None,
        custom_theme_light,
        custom_theme_dark,
        color_scheme: parse_opt(&form.color_scheme).and_then(ColorScheme::parse),
        editor_default: parse_opt(&form.editor_default).and_then(EditorDefault::parse),
        preview_width: parse_opt(&form.preview_width).and_then(PreviewWidth::parse),
        show_full_model_slugs: parse_tristate_bool(&form.show_full_model_slugs),
        board_group_sources: parse_tristate_bool(&form.board_group_sources),
        board_preview_default_open: parse_tristate_bool(&form.board_preview_default_open),
        allow_unattended_workers: parse_tristate_bool(&form.allow_unattended_workers),
        allow_unsandboxed_lab_scripts: match form.allow_unsandboxed_lab_scripts.as_deref() {
            Some(raw) => parse_tristate_bool(raw),
            None if sandbox_submitted => None,
            None => existing.allow_unsandboxed_lab_scripts,
        },
        manuscript_char_cap: crate::settings::parse_manuscript_char_cap_input(
            &form.manuscript_char_cap,
        )?,
        referee_eval: match form.referee_eval.as_deref() {
            Some(raw) => parse_opt(raw).and_then(crate::settings::RefereeEvalMode::parse),
            None => existing.referee_eval,
        },
        referee_eval_max_rounds: match form.referee_eval_max_rounds.as_deref() {
            Some(raw) => match raw.trim() {
                "" | "inherit" => None,
                n_raw => match n_raw.parse::<u8>() {
                    Ok(n) if n <= crate::settings::MAX_REFEREE_EVAL_ROUNDS => Some(n),
                    _ => {
                        return Err(format!(
                            "Invalid referee eval round cap `{n_raw}` (expected 0..={}).",
                            crate::settings::MAX_REFEREE_EVAL_ROUNDS
                        ));
                    }
                },
            },
            None => existing.referee_eval_max_rounds,
        },
        driver_billing: match form.driver_billing.as_deref() {
            Some(raw) => match parse_opt(raw) {
                None => None,
                Some(v) => match crate::settings::DriverBillingMode::parse(v) {
                    Some(mode) => Some(mode),
                    None => {
                        return Err(format!(
                            "Invalid runner billing mode `{v}` (expected `quota_only`, `allow_api_key`, or `inherit`)."
                        ));
                    }
                },
            },
            None => existing.driver_billing,
        },
        sandbox,
        max_cook_tokens: existing.max_cook_tokens,
        max_cook_cost_usd: existing.max_cook_cost_usd,
        pricing: existing.pricing.clone(),
    })
}

pub async fn save_local_settings_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SaveLocalSettingsForm>,
) -> Response {
    if let Err(resp) = verify_settings_mutation(&state, &headers, &form.csrf) {
        return resp;
    }
    let scope = SettingsScope::parse(&form.scope);
    let sec = match views::normalize_settings_section(&form.section) {
        "drivers" => "drivers",
        "sandbox" => "sandbox",
        _ => "appearance",
    };
    let err = |st, m: &str| {
        settings_err(
            &headers,
            Some(&form.thread),
            sec,
            Some(scope.as_str()),
            st,
            m,
        )
    };

    let target_path = match scope {
        SettingsScope::Global => match user_settings_path() {
            Some(p) => p,
            None => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not determine ~/.config/autocrank path.",
                );
            }
        },
        SettingsScope::Repo => match repo_settings_path(&state.root) {
            Some(p) => p,
            None => {
                return err(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not determine ~/.config/autocrank/repos path.",
                );
            }
        },
    };
    let existing_cfg = match load_local_settings_file_strict(&target_path) {
        Ok(c) => c,
        Err(e) => {
            return err(
                StatusCode::CONFLICT,
                &format!("Refusing to overwrite malformed settings file: {e}"),
            );
        }
    };

    let cfg = match parse_local_settings_form(&form, &existing_cfg) {
        Ok(c) => c,
        Err(msg) => return err(StatusCode::BAD_REQUEST, &msg),
    };

    match save_local_settings(&state.root, scope, &cfg) {
        Ok(path) => {
            state.swarm.invalidate_catalog();
            let msg = if form.reset == "1" {
                "Cleared repository overrides.".to_string()
            } else if cfg.is_empty() {
                "Reset to inherited defaults.".to_string()
            } else {
                format!("Saved preferences to {}.", path.display())
            };
            let payload = if wants_json(&headers) {
                let project_cfg = Workspace::load(&state.root)
                    .map(|w| w.config)
                    .unwrap_or_default();
                let global_cfg = if scope == SettingsScope::Global {
                    cfg.clone()
                } else {
                    load_global_settings()
                };
                let repo_cfg = if scope == SettingsScope::Repo {
                    cfg.clone()
                } else {
                    load_repo_settings(&state.root)
                };
                let eff = resolve_effective_settings(&project_cfg, &global_cfg, &repo_cfg);
                let overridden_keys = views::repo_override_keys(&repo_cfg);
                serde_json::json!({
                    "ok": true,
                    "message": msg,
                    "effective": effective_appearance_json(&eff),
                    "repo_override_count": overridden_keys.len(),
                    "overridden_keys": overridden_keys,
                })
            } else {
                serde_json::Value::Null
            };
            settings_ok(
                &headers,
                Some(&form.thread),
                sec,
                Some(scope.as_str()),
                &msg,
                payload,
            )
        }
        Err(e) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Failed to save preferences: {e}"),
        ),
    }
}

#[derive(Deserialize)]
pub struct SaveDriverForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub thread: String,
    #[serde(default)]
    pub scope: String,
    #[serde(default)]
    pub op: String,
    pub name: String,
    #[serde(default)]
    pub kind: String,
    #[serde(default)]
    pub cmd: String,
    #[serde(default)]
    pub base_url: String,
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub api_key_env: String,
    #[serde(default)]
    pub model_family: String,
}

pub async fn save_driver_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SaveDriverForm>,
) -> Response {
    if let Err(resp) = verify_settings_mutation(&state, &headers, &form.csrf) {
        return resp;
    }
    let scope = SettingsScope::parse(&form.scope);
    let err = |st, m: &str| {
        settings_err(
            &headers,
            Some(&form.thread),
            "drivers",
            Some(scope.as_str()),
            st,
            m,
        )
    };
    if form.op == "remove" {
        return match remove_driver_in_scope(&state.root, scope, &form.name) {
            Ok(true) => {
                state.swarm.invalidate_catalog();
                let msg = format!("Removed driver `{}`.", form.name.trim());
                settings_ok(
                    &headers,
                    Some(&form.thread),
                    "drivers",
                    Some(scope.as_str()),
                    &msg,
                    serde_json::json!({ "ok": true, "message": msg }),
                )
            }
            Ok(false) => err(StatusCode::NOT_FOUND, "Driver not defined in this scope."),
            Err(e) => err(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("Failed to remove driver: {e}"),
            ),
        };
    }

    let api_env = form.api_key_env.trim();
    if !api_env.is_empty()
        && !api_env
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return err(
            StatusCode::BAD_REQUEST,
            "API key env var must be an environment variable name (e.g. OPENAI_API_KEY), never a raw secret.",
        );
    }

    let mf = form.model_family.trim().to_ascii_lowercase();
    if !mf.is_empty()
        && (mf.len() > 32
            || !mf
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'))
    {
        return err(
            StatusCode::BAD_REQUEST,
            "Model family must use lowercase letters, digits, `-`, or `_` (or leave blank for auto-detection).",
        );
    }
    let model_family = (!mf.is_empty() && mf != "auto").then_some(mf);
    let existing = match crate::drivers::load_drivers(&state.root) {
        Ok(d) => d.drivers.get(form.name.trim()).cloned(),
        Err(e) => {
            return err(
                StatusCode::BAD_REQUEST,
                &format!("Cannot read existing drivers.toml before saving: {e}"),
            );
        }
    };

    let cfg = match form.kind.trim() {
        "cli" => match parse_command_vec(&form.cmd) {
            Ok(cmd) => DriverConfig::Cli {
                cmd,
                stdin_prompt: match existing {
                    Some(DriverConfig::Cli { stdin_prompt, .. }) => stdin_prompt,
                    _ => true,
                },
                model_family,
            },
            Err(e) => {
                return err(
                    StatusCode::BAD_REQUEST,
                    &format!("Invalid CLI command: {e}"),
                );
            }
        },
        "anthropic" => {
            let model = form.model.trim();
            if model.is_empty() {
                return err(
                    StatusCode::BAD_REQUEST,
                    "Anthropic driver requires a model name.",
                );
            }
            DriverConfig::Anthropic {
                model: model.to_string(),
                api_key_env: if api_env.is_empty() {
                    "ANTHROPIC_API_KEY".to_string()
                } else {
                    api_env.to_string()
                },
                max_tokens: match existing {
                    Some(DriverConfig::Anthropic { max_tokens, .. }) => max_tokens,
                    _ => 4096,
                },
                model_family,
            }
        }
        _ => {
            let (base_url, model) = (form.base_url.trim(), form.model.trim());
            if base_url.is_empty() || model.is_empty() {
                return err(
                    StatusCode::BAD_REQUEST,
                    "OpenAI-compatible driver requires both Base URL and Model.",
                );
            }
            let mut cfg = match existing {
                Some(prev @ DriverConfig::OpenAiCompat { .. }) => prev,
                _ => DriverConfig::OpenAiCompat {
                    base_url: String::new(),
                    model: String::new(),
                    api_key_env: None,
                    max_tokens: None,
                    model_family: None,
                    billing_exempt: false,
                    stream: None,
                    read_timeout_secs: None,
                    temperature: None,
                    seed: None,
                    reasoning_effort_mode: None,
                    max_tokens_param: None,
                    extra_body: None,
                },
            };
            if let DriverConfig::OpenAiCompat {
                base_url: ref mut cur_url,
                model: ref mut cur_model,
                api_key_env: ref mut cur_key_env,
                model_family: ref mut cur_family,
                billing_exempt: ref mut cur_exempt,
                ..
            } = cfg
            {
                // Never silently carry `billing_exempt` across a base_url change.
                if cur_url.trim() != base_url {
                    *cur_exempt = false;
                }
                *cur_url = base_url.to_string();
                *cur_model = model.to_string();
                *cur_key_env = (!api_env.is_empty()).then(|| api_env.to_string());
                *cur_family = model_family;
            }
            cfg
        }
    };

    match upsert_driver_in_scope(&state.root, scope, &form.name, cfg) {
        Ok(path) => {
            state.swarm.invalidate_catalog();
            let msg = format!("Saved driver `{}` to {}.", form.name.trim(), path.display());
            settings_ok(
                &headers,
                Some(&form.thread),
                "drivers",
                Some(scope.as_str()),
                &msg,
                serde_json::json!({ "ok": true, "message": msg }),
            )
        }
        Err(e) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Failed to save driver: {e}"),
        ),
    }
}

#[derive(Deserialize)]
pub struct SaveWorkspaceSettingsForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub thread: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub theme: String,
    #[serde(default)]
    pub default_dev_driver: String,
    #[serde(default)]
    pub default_referee_driver: String,
    #[serde(default)]
    pub default_dev_effort: String,
    #[serde(default)]
    pub default_referee_effort: String,
    #[serde(default)]
    pub pdf_compiler: String,
    #[serde(default)]
    pub manuscript_char_cap: String,
}

pub async fn save_workspace_settings_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SaveWorkspaceSettingsForm>,
) -> Response {
    if let Err(resp) = verify_settings_mutation(&state, &headers, &form.csrf) {
        return resp;
    }
    let ws = match load_ws_for_settings(&state, &headers).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    let err = |st, m: &str| settings_err(&headers, Some(&form.thread), "workspace", None, st, m);
    let name = form.name.trim();
    if name.is_empty() {
        return err(StatusCode::BAD_REQUEST, "Project name cannot be empty.");
    }
    let pdf_compiler = if form.pdf_compiler.trim().is_empty() {
        None
    } else {
        match parse_command_vec(&form.pdf_compiler) {
            Ok(v) => {
                if !crate::runners::is_typst_compiler_cmd(&v)
                    && let Some((bin, rest)) = v.split_first()
                    && let Err(e) = crate::runners::sanitize_tex_compiler_args(bin, rest)
                {
                    return err(
                        StatusCode::BAD_REQUEST,
                        &format!("Invalid PDF compiler command: {e}"),
                    );
                }
                Some(v)
            }
            Err(e) => {
                return err(
                    StatusCode::BAD_REQUEST,
                    &format!("Invalid PDF compiler command: {e}"),
                );
            }
        }
    };

    let manuscript_char_cap =
        match crate::settings::parse_manuscript_char_cap_input(&form.manuscript_char_cap) {
            Ok(v) => v,
            Err(e) => return err(StatusCode::BAD_REQUEST, &e),
        };

    let pdf_compiler_changed = pdf_compiler != ws.config.pdf_compiler;
    let mut cfg = ws.config.clone();
    cfg.name = name.to_string();
    cfg.description = form.description.trim().to_string();
    cfg.theme = normalize_theme(Some(&form.theme)).filter(|t| t == "balmer");
    cfg.default_dev_driver = non_empty_trimmed(&form.default_dev_driver);
    cfg.default_referee_driver = non_empty_trimmed(&form.default_referee_driver);
    cfg.default_dev_effort = EffortLevel::parse(&form.default_dev_effort);
    cfg.default_referee_effort = EffortLevel::parse(&form.default_referee_effort);
    cfg.pdf_compiler = pdf_compiler;
    cfg.manuscript_char_cap = manuscript_char_cap;

    match save_project_config(&state.root, &cfg) {
        Ok(()) => {
            if pdf_compiler_changed && let Some(ref comp) = cfg.pdf_compiler {
                let is_typst = crate::runners::is_typst_compiler_cmd(comp);
                if crate::settings::classify_pdf_compiler(comp, is_typst)
                    == crate::settings::CommandTrustClass::RequiresTrust
                {
                    let _ = crate::settings::record_trusted_pdf_compiler(&state.root, comp);
                }
            }
            let msg = "Saved project.toml.";
            let payload = if wants_json(&headers) {
                let eff = resolve_effective_settings(
                    &cfg,
                    &load_global_settings(),
                    &load_repo_settings(&state.root),
                );
                serde_json::json!({
                    "ok": true,
                    "message": msg,
                    "effective": effective_appearance_json(&eff),
                })
            } else {
                serde_json::Value::Null
            };
            settings_ok(
                &headers,
                Some(&form.thread),
                "workspace",
                None,
                msg,
                payload,
            )
        }
        Err(e) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Failed to write project.toml: {e}"),
        ),
    }
}

#[derive(Deserialize)]
pub struct SaveRunnerForm {
    #[serde(default)]
    pub csrf: String,
    #[serde(default)]
    pub thread: String,
    #[serde(default)]
    pub op: String,
    pub ext: String,
    #[serde(default)]
    pub cmd: String,
}

pub async fn save_runner_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SaveRunnerForm>,
) -> Response {
    if let Err(resp) = verify_settings_mutation(&state, &headers, &form.csrf) {
        return resp;
    }
    let ws = match load_ws_for_settings(&state, &headers).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    let err = |st, m: &str| settings_err(&headers, Some(&form.thread), "workspace", None, st, m);
    let ext = form.ext.trim().trim_start_matches('.').to_ascii_lowercase();
    if ext.is_empty() || !ext.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return err(
            StatusCode::BAD_REQUEST,
            "Runner extension must be alphanumeric (e.g. py, lean, jl).",
        );
    }
    let mut cfg = ws.config.clone();
    let saved_runner = if form.op == "remove" {
        cfg.runners.remove(&ext);
        None
    } else {
        match parse_command_vec(&form.cmd) {
            Ok(v) => {
                cfg.runners.insert(ext.clone(), v.clone());
                Some(v)
            }
            Err(e) => {
                return err(
                    StatusCode::BAD_REQUEST,
                    &format!("Invalid runner command: {e}"),
                );
            }
        }
    };

    match save_project_config(&state.root, &cfg) {
        Ok(()) => {
            if let Some(ref v) = saved_runner {
                let is_formal = crate::settings::is_formal_lean_runner_key(&ws, &ext);
                if crate::settings::classify_runner_command(&ext, v, is_formal)
                    == crate::settings::CommandTrustClass::RequiresTrust
                {
                    let _ = crate::settings::record_trusted_runner(&state.root, &ext, v);
                }
            }
            let msg = if form.op == "remove" {
                format!("Removed `.{ext}` runner from project.toml.")
            } else {
                format!("Saved `.{ext}` runner in project.toml.")
            };
            settings_ok(
                &headers,
                Some(&form.thread),
                "workspace",
                None,
                &msg,
                serde_json::json!({ "ok": true, "message": msg }),
            )
        }
        Err(e) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Failed to update runners: {e}"),
        ),
    }
}

#[derive(Deserialize)]
pub struct SaveThreadSettingsForm {
    #[serde(default)]
    pub csrf: String,
    pub thread: String,
    pub title: String,
    #[serde(default)]
    pub question: String,
    pub mode: String,
}

pub async fn save_thread_settings_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SaveThreadSettingsForm>,
) -> Response {
    if let Err(resp) = verify_settings_mutation(&state, &headers, &form.csrf) {
        return resp;
    }
    let ws = match load_ws_for_settings(&state, &headers).await {
        Ok(w) => w,
        Err(r) => return r,
    };
    let td = match require_thread(&ws, &form.thread) {
        Ok(t) => t,
        Err(r) => {
            return if wants_json(&headers) {
                save_err_response(
                    &headers,
                    StatusCode::NOT_FOUND,
                    format!("Thread `{}` not found.", form.thread),
                )
            } else {
                r
            };
        }
    };
    let err = |st, m: &str| settings_err(&headers, Some(&td.slug), "thread", None, st, m);
    let title = form.title.trim();
    if title.is_empty() {
        return err(StatusCode::BAD_REQUEST, "Thread title cannot be empty.");
    }
    let Some(mode) = VerificationMode::parse(&form.mode) else {
        return err(StatusCode::BAD_REQUEST, "Invalid verification mode.");
    };
    let mut cfg = td.config.clone();
    cfg.title = title.to_string();
    cfg.question = form.question.trim().to_string();
    cfg.mode = mode;

    match save_thread_config(&state.root, &td.slug, &cfg) {
        Ok(()) => {
            let msg = format!("Saved threads/{}/thread.toml.", td.slug);
            settings_ok(
                &headers,
                Some(&td.slug),
                "thread",
                None,
                &msg,
                serde_json::json!({ "ok": true, "message": msg }),
            )
        }
        Err(e) => err(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Failed to save thread.toml: {e}"),
        ),
    }
}
