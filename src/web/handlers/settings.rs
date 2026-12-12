use crate::drivers::DriverConfig;
use crate::model::{EffortLevel, VerificationMode};
use crate::settings::{
    ColorScheme, CustomThemeColors, EditorDefault, LocalSettingsFile, PreviewWidth, SettingsScope,
    normalize_hex_color, normalize_theme, parse_command_vec, remove_driver_in_scope,
    save_local_settings, save_project_config, save_thread_config, upsert_driver_in_scope,
};
use crate::web::views;
use crate::web::{
    AppState, load_ws, percent_encode_query, require_default_thread, require_thread,
    verify_mutation,
};
use axum::{
    Form,
    extract::{Query, State},
    http::HeaderMap,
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

pub async fn settings_page_handler(
    State(state): State<Arc<AppState>>,
    Query(q): Query<SettingsQuery>,
) -> Result<Response, Response> {
    let ws = load_ws(&state)?;
    let td = match q.t.as_deref() {
        Some(slug) if ws.threads.contains_key(slug) => require_thread(&ws, slug)?,
        _ => require_default_thread(&ws)?,
    };
    let section = q.section.as_deref().unwrap_or("local");
    let scope = q
        .scope
        .as_deref()
        .map(SettingsScope::parse)
        .unwrap_or(SettingsScope::Global);
    let chrome = state.page_chrome().await;
    let html = views::render_settings_page(
        &ws,
        td,
        section,
        scope,
        q.msg.as_deref(),
        q.err.as_deref(),
        chrome,
    );
    Ok(Html(html).into_response())
}

#[derive(Deserialize)]
pub struct SaveLocalSettingsForm {
    pub csrf: String,
    #[serde(default)]
    pub thread: String,
    #[serde(default)]
    pub scope: String,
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
    pub custom_live: String,
    #[serde(default)]
    pub custom_success: String,
    #[serde(default)]
    pub custom_warning: String,
    #[serde(default)]
    pub custom_error: String,
    #[serde(default)]
    pub custom_brand: String,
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
}

pub async fn save_local_settings_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SaveLocalSettingsForm>,
) -> Response {
    if let Err(resp) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return resp.into_response();
    }
    let scope = SettingsScope::parse(&form.scope);
    let cfg = if form.reset == "1" {
        LocalSettingsFile::default()
    } else {
        let sync_auto_check_secs = match form.sync_auto_check_secs.trim() {
            "" | "inherit" => None,
            raw => match raw.parse::<u64>() {
                Ok(n) if n <= 86_400 => Some(n),
                _ => {
                    return Redirect::to(&settings_redirect(
                        Some(&form.thread),
                        "local",
                        Some(scope.as_str()),
                        None,
                        Some("Invalid sync auto-check interval."),
                    ))
                    .into_response();
                }
            },
        };
        let default_dev_driver = {
            let v = form.default_dev_driver.trim();
            if v.is_empty() {
                None
            } else {
                Some(v.to_string())
            }
        };
        let default_referee_driver = {
            let v = form.default_referee_driver.trim();
            if v.is_empty() {
                None
            } else {
                Some(v.to_string())
            }
        };
        let default_dev_effort = match form.default_dev_effort.trim() {
            "" | "inherit" => None,
            raw => EffortLevel::parse(raw),
        };
        let default_referee_effort = match form.default_referee_effort.trim() {
            "" | "inherit" => None,
            raw => EffortLevel::parse(raw),
        };
        let theme = match form.theme.trim() {
            "" | "inherit" => None,
            raw => normalize_theme(Some(raw)),
        };
        let parse_opt_hex = |label: &str, raw: &str| -> Result<Option<String>, String> {
            let t = raw.trim();
            if t.is_empty() {
                return Ok(None);
            }
            normalize_hex_color(t)
                .map(Some)
                .ok_or_else(|| format!("Invalid {label} hex color `{t}` (use #rrggbb)."))
        };
        fn pick_dark<'a>(primary: &'a str, legacy: &'a str) -> &'a str {
            if !primary.trim().is_empty() {
                primary
            } else {
                legacy
            }
        }
        let parse_palette = |prefix: &str,
                             live: &str,
                             success: &str,
                             warning: &str,
                             error: &str,
                             brand: &str|
         -> Result<Option<CustomThemeColors>, String> {
            let has_any = theme.as_deref() == Some("custom")
                || !live.trim().is_empty()
                || !success.trim().is_empty()
                || !warning.trim().is_empty()
                || !error.trim().is_empty()
                || !brand.trim().is_empty();
            if !has_any {
                return Ok(None);
            }
            let c = CustomThemeColors {
                live: parse_opt_hex(&format!("{prefix} live/accent"), live)?,
                success: parse_opt_hex(&format!("{prefix} clean/verified"), success)?,
                warning: parse_opt_hex(&format!("{prefix} attention/warning"), warning)?,
                error: parse_opt_hex(&format!("{prefix} error/suspect"), error)?,
                brand: parse_opt_hex(&format!("{prefix} brand mark"), brand)?,
            };
            Ok((!c.is_empty()).then_some(c))
        };
        let custom_theme_dark = match parse_palette(
            "dark",
            pick_dark(&form.custom_dark_live, &form.custom_live),
            pick_dark(&form.custom_dark_success, &form.custom_success),
            pick_dark(&form.custom_dark_warning, &form.custom_warning),
            pick_dark(&form.custom_dark_error, &form.custom_error),
            pick_dark(&form.custom_dark_brand, &form.custom_brand),
        ) {
            Ok(v) => v,
            Err(msg) => {
                return Redirect::to(&settings_redirect(
                    Some(&form.thread),
                    "local",
                    Some(scope.as_str()),
                    None,
                    Some(&msg),
                ))
                .into_response();
            }
        };
        let custom_theme_light = match parse_palette(
            "light",
            &form.custom_light_live,
            &form.custom_light_success,
            &form.custom_light_warning,
            &form.custom_light_error,
            &form.custom_light_brand,
        ) {
            Ok(v) => v,
            Err(msg) => {
                return Redirect::to(&settings_redirect(
                    Some(&form.thread),
                    "local",
                    Some(scope.as_str()),
                    None,
                    Some(&msg),
                ))
                .into_response();
            }
        };
        let color_scheme = match form.color_scheme.trim() {
            "" | "inherit" => None,
            raw => ColorScheme::parse(raw),
        };
        let editor_default = match form.editor_default.trim() {
            "" | "inherit" => None,
            raw => EditorDefault::parse(raw),
        };
        let preview_width = match form.preview_width.trim() {
            "" | "inherit" => None,
            raw => PreviewWidth::parse(raw),
        };
        let show_full_model_slugs = match form.show_full_model_slugs.trim() {
            "" | "inherit" => None,
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        };
        let board_group_sources = match form.board_group_sources.trim() {
            "" | "inherit" => None,
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        };
        let board_preview_default_open = match form.board_preview_default_open.trim() {
            "" | "inherit" => None,
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        };
        let allow_unattended_workers = match form.allow_unattended_workers.trim() {
            "" | "inherit" => None,
            "1" | "true" => Some(true),
            "0" | "false" => Some(false),
            _ => None,
        };
        LocalSettingsFile {
            sync_auto_check_secs,
            default_dev_driver,
            default_referee_driver,
            default_dev_effort,
            default_referee_effort,
            theme,
            custom_theme: None,
            custom_theme_light,
            custom_theme_dark,
            color_scheme,
            editor_default,
            preview_width,
            show_full_model_slugs,
            board_group_sources,
            board_preview_default_open,
            allow_unattended_workers,
        }
    };

    match save_local_settings(&state.root, scope, &cfg) {
        Ok(path) => {
            let msg = if form.reset == "1" {
                "Cleared repository overrides.".to_string()
            } else if cfg.is_empty() {
                "Reset to inherited defaults.".to_string()
            } else {
                format!("Saved preferences to {}.", path.display())
            };
            Redirect::to(&settings_redirect(
                Some(&form.thread),
                "local",
                Some(scope.as_str()),
                Some(&msg),
                None,
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&settings_redirect(
            Some(&form.thread),
            "local",
            Some(scope.as_str()),
            None,
            Some(&format!("Failed to save preferences: {e}")),
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct SaveDriverForm {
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
    if let Err(resp) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return resp.into_response();
    }
    let scope = SettingsScope::parse(&form.scope);
    if form.op == "remove" {
        return match remove_driver_in_scope(&state.root, scope, &form.name) {
            Ok(true) => {
                state.swarm.invalidate_catalog();
                Redirect::to(&settings_redirect(
                    Some(&form.thread),
                    "local",
                    Some(scope.as_str()),
                    Some(&format!("Removed driver `{}`.", form.name.trim())),
                    None,
                ))
                .into_response()
            }
            Ok(false) => Redirect::to(&settings_redirect(
                Some(&form.thread),
                "local",
                Some(scope.as_str()),
                None,
                Some("Driver not defined in this scope."),
            ))
            .into_response(),
            Err(e) => Redirect::to(&settings_redirect(
                Some(&form.thread),
                "local",
                Some(scope.as_str()),
                None,
                Some(&format!("Failed to remove driver: {e}")),
            ))
            .into_response(),
        };
    }

    let api_env_trimmed = form.api_key_env.trim();
    if !api_env_trimmed.is_empty()
        && !api_env_trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_')
    {
        return Redirect::to(&settings_redirect(
            Some(&form.thread),
            "local",
            Some(scope.as_str()),
            None,
            Some("API key env var must be an environment variable name (e.g. OPENAI_API_KEY), never a raw secret."),
        ))
        .into_response();
    }

    let model_family_trimmed = form.model_family.trim().to_ascii_lowercase();
    if !model_family_trimmed.is_empty()
        && (model_family_trimmed.len() > 32
            || !model_family_trimmed
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_'))
    {
        return Redirect::to(&settings_redirect(
            Some(&form.thread),
            "local",
            Some(scope.as_str()),
            None,
            Some("Model family must use lowercase letters, digits, `-`, or `_` (or leave blank for auto-detection)."),
        ))
        .into_response();
    }
    let model_family_opt = if model_family_trimmed.is_empty() || model_family_trimmed == "auto" {
        None
    } else {
        Some(model_family_trimmed)
    };

    // Preserve existing `stdin_prompt` / `max_tokens` when updating an existing same-kind driver.
    let existing_cfg = crate::drivers::load_drivers(&state.root)
        .ok()
        .and_then(|d| d.drivers.get(form.name.trim()).cloned());

    let cfg = match form.kind.trim() {
        "cli" => match parse_command_vec(&form.cmd) {
            Ok(cmd) => {
                let stdin_prompt = match existing_cfg {
                    Some(DriverConfig::Cli { stdin_prompt, .. }) => stdin_prompt,
                    _ => true,
                };
                DriverConfig::Cli {
                    cmd,
                    stdin_prompt,
                    model_family: model_family_opt,
                }
            }
            Err(e) => {
                return Redirect::to(&settings_redirect(
                    Some(&form.thread),
                    "local",
                    Some(scope.as_str()),
                    None,
                    Some(&format!("Invalid CLI command: {e}")),
                ))
                .into_response();
            }
        },
        "anthropic" => {
            let model = form.model.trim();
            if model.is_empty() {
                return Redirect::to(&settings_redirect(
                    Some(&form.thread),
                    "local",
                    Some(scope.as_str()),
                    None,
                    Some("Anthropic driver requires a model name."),
                ))
                .into_response();
            }
            let env_var = if api_env_trimmed.is_empty() {
                "ANTHROPIC_API_KEY".to_string()
            } else {
                api_env_trimmed.to_string()
            };
            let max_tokens = match existing_cfg {
                Some(DriverConfig::Anthropic { max_tokens, .. }) => max_tokens,
                _ => 4096,
            };
            DriverConfig::Anthropic {
                model: model.to_string(),
                api_key_env: env_var,
                max_tokens,
                model_family: model_family_opt,
            }
        }
        _ => {
            let base_url = form.base_url.trim();
            let model = form.model.trim();
            if base_url.is_empty() || model.is_empty() {
                return Redirect::to(&settings_redirect(
                    Some(&form.thread),
                    "local",
                    Some(scope.as_str()),
                    None,
                    Some("OpenAI-compatible driver requires both Base URL and Model."),
                ))
                .into_response();
            }
            let max_tokens = match existing_cfg {
                Some(DriverConfig::OpenAiCompat { max_tokens, .. }) => max_tokens,
                _ => Some(4096),
            };
            DriverConfig::OpenAiCompat {
                base_url: base_url.to_string(),
                model: model.to_string(),
                api_key_env: if api_env_trimmed.is_empty() {
                    None
                } else {
                    Some(api_env_trimmed.to_string())
                },
                max_tokens,
                model_family: model_family_opt,
            }
        }
    };

    match upsert_driver_in_scope(&state.root, scope, &form.name, cfg) {
        Ok(path) => {
            state.swarm.invalidate_catalog();
            Redirect::to(&settings_redirect(
                Some(&form.thread),
                "local",
                Some(scope.as_str()),
                Some(&format!(
                    "Saved driver `{}` to {}.",
                    form.name.trim(),
                    path.display()
                )),
                None,
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&settings_redirect(
            Some(&form.thread),
            "local",
            Some(scope.as_str()),
            None,
            Some(&format!("Failed to save driver: {e}")),
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct SaveWorkspaceSettingsForm {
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
}

pub async fn save_workspace_settings_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<SaveWorkspaceSettingsForm>,
) -> Response {
    if let Err(resp) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return resp.into_response();
    }
    let ws = match load_ws(&state) {
        Ok(w) => w,
        Err(r) => return r,
    };
    let name = form.name.trim();
    if name.is_empty() {
        return Redirect::to(&settings_redirect(
            Some(&form.thread),
            "workspace",
            None,
            None,
            Some("Project name cannot be empty."),
        ))
        .into_response();
    }
    let pdf_compiler = if form.pdf_compiler.trim().is_empty() {
        None
    } else {
        match parse_command_vec(&form.pdf_compiler) {
            Ok(v) => Some(v),
            Err(e) => {
                return Redirect::to(&settings_redirect(
                    Some(&form.thread),
                    "workspace",
                    None,
                    None,
                    Some(&format!("Invalid PDF compiler command: {e}")),
                ))
                .into_response();
            }
        }
    };

    let mut cfg = ws.config.clone();
    cfg.name = name.to_string();
    cfg.description = form.description.trim().to_string();
    cfg.theme = normalize_theme(Some(&form.theme)).filter(|t| t == "balmer");
    cfg.default_dev_driver = {
        let v = form.default_dev_driver.trim();
        if v.is_empty() {
            None
        } else {
            Some(v.to_string())
        }
    };
    cfg.default_referee_driver = {
        let v = form.default_referee_driver.trim();
        if v.is_empty() {
            None
        } else {
            Some(v.to_string())
        }
    };
    cfg.default_dev_effort = EffortLevel::parse(&form.default_dev_effort);
    cfg.default_referee_effort = EffortLevel::parse(&form.default_referee_effort);
    cfg.pdf_compiler = pdf_compiler;

    match save_project_config(&state.root, &cfg) {
        Ok(()) => Redirect::to(&settings_redirect(
            Some(&form.thread),
            "workspace",
            None,
            Some("Saved project.toml."),
            None,
        ))
        .into_response(),
        Err(e) => Redirect::to(&settings_redirect(
            Some(&form.thread),
            "workspace",
            None,
            None,
            Some(&format!("Failed to write project.toml: {e}")),
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct SaveRunnerForm {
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
    if let Err(resp) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return resp.into_response();
    }
    let ws = match load_ws(&state) {
        Ok(w) => w,
        Err(r) => return r,
    };
    let ext = form.ext.trim().trim_start_matches('.').to_ascii_lowercase();
    if ext.is_empty() || !ext.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
        return Redirect::to(&settings_redirect(
            Some(&form.thread),
            "workspace",
            None,
            None,
            Some("Runner extension must be alphanumeric (e.g. py, lean, jl)."),
        ))
        .into_response();
    }
    let mut cfg = ws.config.clone();
    if form.op == "remove" {
        cfg.runners.remove(&ext);
    } else {
        let cmd = match parse_command_vec(&form.cmd) {
            Ok(v) => v,
            Err(e) => {
                return Redirect::to(&settings_redirect(
                    Some(&form.thread),
                    "workspace",
                    None,
                    None,
                    Some(&format!("Invalid runner command: {e}")),
                ))
                .into_response();
            }
        };
        cfg.runners.insert(ext.clone(), cmd);
    }

    match save_project_config(&state.root, &cfg) {
        Ok(()) => {
            let msg = if form.op == "remove" {
                format!("Removed `.{ext}` runner from project.toml.")
            } else {
                format!("Saved `.{ext}` runner in project.toml.")
            };
            Redirect::to(&settings_redirect(
                Some(&form.thread),
                "workspace",
                None,
                Some(&msg),
                None,
            ))
            .into_response()
        }
        Err(e) => Redirect::to(&settings_redirect(
            Some(&form.thread),
            "workspace",
            None,
            None,
            Some(&format!("Failed to update runners: {e}")),
        ))
        .into_response(),
    }
}

#[derive(Deserialize)]
pub struct SaveThreadSettingsForm {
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
    if let Err(resp) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return resp.into_response();
    }
    let ws = match load_ws(&state) {
        Ok(w) => w,
        Err(r) => return r,
    };
    let td = match require_thread(&ws, &form.thread) {
        Ok(t) => t,
        Err(r) => return r,
    };
    let title = form.title.trim();
    if title.is_empty() {
        return Redirect::to(&settings_redirect(
            Some(&td.slug),
            "thread",
            None,
            None,
            Some("Thread title cannot be empty."),
        ))
        .into_response();
    }
    let Some(mode) = VerificationMode::parse(&form.mode) else {
        return Redirect::to(&settings_redirect(
            Some(&td.slug),
            "thread",
            None,
            None,
            Some("Invalid verification mode."),
        ))
        .into_response();
    };
    let mut cfg = td.config.clone();
    cfg.title = title.to_string();
    cfg.question = form.question.trim().to_string();
    cfg.mode = mode;

    match save_thread_config(&state.root, &td.slug, &cfg) {
        Ok(()) => Redirect::to(&settings_redirect(
            Some(&td.slug),
            "thread",
            None,
            Some(&format!("Saved threads/{}/thread.toml.", td.slug)),
            None,
        ))
        .into_response(),
        Err(e) => Redirect::to(&settings_redirect(
            Some(&td.slug),
            "thread",
            None,
            None,
            Some(&format!("Failed to save thread.toml: {e}")),
        ))
        .into_response(),
    }
}
