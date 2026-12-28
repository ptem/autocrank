mod custom_theme;
mod local;
mod repo;
mod sandbox;

use super::shell::{PageChrome, page_shell};
use crate::markdown::escape_html;
use crate::model::EffortLevel;
use crate::settings::{
    ColorScheme, EditorDefault, LocalSettingsFile, PreviewWidth, SettingsScope, inspect_drivers,
    load_global_settings, load_repo_settings, resolve_effective_settings,
};
use crate::workspace::{ThreadData, Workspace};

pub(super) fn render_driver_select_options(
    drivers: &[crate::settings::DriverProbe],
    selected: Option<&str>,
    empty_label: &str,
) -> String {
    let mut opts = format!(
        r#"<option value=""{}>{}</option>"#,
        if selected.is_none() { " selected" } else { "" },
        escape_html(empty_label)
    );
    let mut found_selected = selected.is_none();
    for d in drivers {
        let is_sel = selected == Some(d.name.as_str());
        if is_sel {
            found_selected = true;
        }
        let sel = if is_sel { " selected" } else { "" };
        opts.push_str(&format!(
            r#"<option value="{n}"{sel}>{n} ({st})</option>"#,
            n = escape_html(&d.name),
            st = escape_html(&d.status_label)
        ));
    }
    if !found_selected && let Some(sel_name) = selected {
        opts.push_str(&format!(
            r#"<option value="{n}" selected>{n} (configured)</option>"#,
            n = escape_html(sel_name)
        ));
    }
    opts
}

pub fn normalize_settings_section(raw: &str) -> &'static str {
    match raw.trim() {
        "drivers" => "drivers",
        "sandbox" => "sandbox",
        "workspace" => "workspace",
        "thread" => "thread",
        "env" => "env",
        _ => "appearance",
    }
}

pub fn repo_override_keys(cfg: &LocalSettingsFile) -> Vec<&'static str> {
    let mut out = Vec::new();
    if cfg.theme.is_some() {
        out.push("theme");
    }
    if cfg.has_any_custom_theme() {
        out.push("custom_theme");
    }
    if cfg.color_scheme.is_some() {
        out.push("color_scheme");
    }
    if cfg.editor_default.is_some() {
        out.push("editor_default");
    }
    if cfg.preview_width.is_some() {
        out.push("preview_width");
    }
    if cfg.show_full_model_slugs.is_some() {
        out.push("show_full_model_slugs");
    }
    if cfg.board_group_sources.is_some() {
        out.push("board_group_sources");
    }
    if cfg.board_preview_default_open.is_some() {
        out.push("board_preview_default_open");
    }
    if cfg.sync_auto_check_secs.is_some() {
        out.push("sync_auto_check_secs");
    }
    if cfg.default_dev_driver.is_some() {
        out.push("default_dev_driver");
    }
    if cfg.default_referee_driver.is_some() {
        out.push("default_referee_driver");
    }
    if cfg.default_dev_effort.is_some() {
        out.push("default_dev_effort");
    }
    if cfg.default_referee_effort.is_some() {
        out.push("default_referee_effort");
    }
    if cfg.driver_billing.is_some() {
        out.push("driver_billing");
    }
    if cfg.allow_unattended_workers.is_some() {
        out.push("allow_unattended_workers");
    }
    if cfg.allow_unsandboxed_lab_scripts.is_some() {
        out.push("allow_unsandboxed_lab_scripts");
    }
    if cfg.manuscript_char_cap.is_some() {
        out.push("manuscript_char_cap");
    }
    if cfg.referee_eval.is_some() {
        out.push("referee_eval");
    }
    if cfg.referee_eval_max_rounds.is_some() {
        out.push("referee_eval_max_rounds");
    }
    if let Some(ref sb) = cfg.sandbox {
        if sb.backend.is_some() {
            out.push("sandbox_backend");
        }
        if sb.on_unavailable.is_some() {
            out.push("sandbox_on_unavailable");
        }
        if sb.lab_scripts.is_some() {
            out.push("sandbox_lab_scripts");
        }
        if sb.pdf_parsers.is_some() {
            out.push("sandbox_pdf_parsers");
        }
        if sb.pdf_compilers.is_some() {
            out.push("sandbox_pdf_compilers");
        }
        if sb.checks.is_some() {
            out.push("sandbox_checks");
        }
        if sb.extra_ro_paths.is_some() {
            out.push("sandbox_extra_ro_paths");
        }
        if sb.extra_rw_paths.is_some() {
            out.push("sandbox_extra_rw_paths");
        }
    }
    out
}

pub(super) fn render_char_cap_ctrl(
    form_attr: Option<&str>,
    cur: Option<usize>,
    inherit_label: &str,
    placeholder: &str,
) -> String {
    let fa = form_attr
        .map(|id| format!(r#" form="{id}""#))
        .unwrap_or_default();
    let cur_str = cur.map(|n| n.to_string()).unwrap_or_default();
    let btn = |val: &str, lbl: &str, active: bool| -> String {
        let cls = if active { r#" class="active""# } else { "" };
        format!(
            r#"<button type="button"{cls} data-cap-preset="{val}">{}</button>"#,
            escape_html(lbl)
        )
    };
    let btns = format!(
        "{}{}{}{}{}",
        btn("", inherit_label, cur.is_none()),
        btn("700000", "700k", cur == Some(700_000)),
        btn("1500000", "1.5M", cur == Some(1_500_000)),
        btn("4000000", "4M", cur == Some(4_000_000)),
        btn("0", "Unlimited", cur == Some(0)),
    );
    format!(
        r#"<div class="settings-cap-ctrl" data-cap-ctrl="1"><div class="seg seg-sm" role="group" aria-label="Manuscript audit character cap presets">{btns}</div><input type="text" inputmode="numeric" class="settings-cap-input mono" name="manuscript_char_cap"{fa} value="{cur_val}" placeholder="{ph}" aria-label="Manuscript audit character cap (0 for unlimited)" data-cap-input="1" /></div>"#,
        cur_val = escape_html(&cur_str),
        ph = escape_html(placeholder),
    )
}

pub(super) fn fmt_interval(secs: u64) -> String {
    match secs {
        0 => "Manual".to_string(),
        60 => "1 min".to_string(),
        300 => "5 min".to_string(),
        900 => "15 min".to_string(),
        n if n.is_multiple_of(60) => format!("{} min", n / 60),
        n => format!("{n}s"),
    }
}

pub(super) fn fmt_theme(t: &str) -> &'static str {
    match t {
        "balmer" => "Hydrogen Balmer",
        "custom" => "Custom (Hex)",
        _ => "Default",
    }
}

pub(super) fn fmt_scheme(cs: ColorScheme) -> &'static str {
    match cs {
        ColorScheme::System => "System",
        ColorScheme::Dark => "Dark",
        ColorScheme::Light => "Light",
    }
}

pub(super) fn fmt_editor(ed: EditorDefault) -> &'static str {
    match ed {
        EditorDefault::Auto => "Auto",
        EditorDefault::Preview => "Preview",
        EditorDefault::Split => "Split",
    }
}

pub(super) fn fmt_preview_width(pw: PreviewWidth) -> &'static str {
    match pw {
        PreviewWidth::Standard => "Standard (76ch)",
        PreviewWidth::Wide => "Wide (104ch)",
        PreviewWidth::Full => "Full width",
    }
}

pub(super) fn fmt_effort(ef: EffortLevel) -> &'static str {
    match ef {
        EffortLevel::Low => "Low",
        EffortLevel::Medium => "Medium",
        EffortLevel::High => "High",
        EffortLevel::Max => "Max",
    }
}

pub(super) fn radio_opt(
    name: &str,
    value: &str,
    label: &str,
    checked: bool,
    form_id: Option<&str>,
) -> String {
    let form_attr = form_id
        .map(|id| format!(r#" form="{id}""#))
        .unwrap_or_default();
    format!(
        r#"<label class="settings-radio-opt"><input type="radio" name="{name}" value="{v}"{form_attr}{chk} /><span>{lbl}</span></label>"#,
        v = escape_html(value),
        chk = if checked { " checked" } else { "" },
        lbl = escape_html(label),
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum RowOverrideState {
    None,
    OverriddenHere,
    ShadowedByRepo,
}

impl RowOverrideState {
    pub(super) fn for_local(is_repo: bool, repo_has_override: bool) -> Self {
        if !repo_has_override {
            Self::None
        } else if is_repo {
            Self::OverriddenHere
        } else {
            Self::ShadowedByRepo
        }
    }
}

pub(super) fn render_env_char_cap_notice() -> String {
    match crate::settings::inspect_env_manuscript_char_cap() {
        crate::settings::EnvCharCapState::Unset => String::new(),
        crate::settings::EnvCharCapState::Active(cap) => format!(
            r#"<div class="settings-cap-env-note small">Active override: <code>AUTOCRANK_MANUSCRIPT_CHAR_CAP</code> forces <strong>{}</strong> in this process.</div>"#,
            escape_html(&crate::settings::format_char_cap_short(cap))
        ),
        crate::settings::EnvCharCapState::Invalid(raw) => format!(
            r#"<div class="settings-cap-env-note is-warn small">Ignored invalid <code>AUTOCRANK_MANUSCRIPT_CHAR_CAP={}</code> in environment; falling back to saved settings.</div>"#,
            escape_html(&raw)
        ),
    }
}

pub(super) fn render_inline_row(
    pref_key: Option<&str>,
    override_state: RowOverrideState,
    title: &str,
    desc_html: Option<&str>,
    ctrl_html: &str,
    search_terms: &str,
    extra_html: &str,
) -> String {
    let key_attr = pref_key
        .map(|k| format!(r#" data-pref-row="{k}""#))
        .unwrap_or_default();
    let dot_hidden = if override_state == RowOverrideState::OverriddenHere {
        ""
    } else {
        " hidden"
    };
    let shadow_hidden = if override_state == RowOverrideState::ShadowedByRepo {
        ""
    } else {
        " hidden"
    };
    let dot_html = pref_key
        .map(|k| {
            format!(
                r#"<span class="settings-ovr-dot" data-ovr-dot="{k}" title="Overridden in this repo"{dot_hidden}></span>"#
            )
        })
        .unwrap_or_default();
    let shadow_html = pref_key
        .map(|k| {
            format!(
                r#" <a href="/settings?scope=repo" class="settings-shadow-cue small" data-settings-scope="repo" data-shadow-cue="{k}" title="Repository override takes precedence over Global"{shadow_hidden}>Overridden in this repo</a>"#
            )
        })
        .unwrap_or_default();
    let desc = desc_html
        .map(|d| format!(r#"<div class="settings-item-desc">{d}</div>"#))
        .unwrap_or_default();
    format!(
        r#"<div class="settings-item" data-search-item="1" data-search-terms="{terms}"{key_attr}>
  <div class="settings-item-top">
    <div class="settings-item-info">
      <div class="settings-item-title">{dot_html}<span>{title}</span>{shadow_html}</div>
      {desc}
    </div>
    <div class="settings-item-ctrl">{ctrl_html}</div>
  </div>
  {extra_html}
</div>"#,
        terms = escape_html(search_terms),
        title = escape_html(title),
    )
}

fn nav_link(
    slug: &str,
    scope_str: &str,
    id: &str,
    label: &str,
    meta: Option<&str>,
    active_sec: &str,
) -> String {
    let cls = if id == active_sec { " active" } else { "" };
    let sel = if id == active_sec { "true" } else { "false" };
    let meta_html = meta
        .map(|m| {
            format!(
                r#"<span class="settings-nav-meta">{}</span>"#,
                escape_html(m)
            )
        })
        .unwrap_or_default();
    format!(
        r#"<a href="/settings?t={slug}&amp;section={id}&amp;scope={scope_str}" class="settings-nav-item{cls}" data-settings-tab="{id}" aria-selected="{sel}"><span class="settings-nav-name">{label}</span>{meta_html}</a>"#,
        label = escape_html(label),
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "shared Settings shell renderer for both overlay dialog and full-page fallback"
)]
fn render_settings_shell_inner(
    ws: &Workspace,
    td: &ThreadData,
    section: &str,
    scope: SettingsScope,
    flash: Option<&str>,
    err: Option<&str>,
    csrf_token: &str,
    is_overlay: bool,
) -> String {
    let sec = normalize_settings_section(section);
    let slug = escape_html(&td.slug);
    let scope_str = scope.as_str();
    let csrf = escape_html(csrf_token);

    let global_cfg = load_global_settings();
    let repo_cfg = load_repo_settings(&ws.root);
    let inherited_for_repo =
        resolve_effective_settings(&ws.config, &global_cfg, &LocalSettingsFile::default());
    let effective = resolve_effective_settings(&ws.config, &global_cfg, &repo_cfg);
    let drivers = inspect_drivers(&ws.root);
    let repo_overrides = repo_override_keys(&repo_cfg);
    let repo_ovr_count = repo_overrides.len();

    let is_local_sec = matches!(sec, "appearance" | "drivers" | "sandbox");
    let global_cls = if scope == SettingsScope::Global {
        " active"
    } else {
        ""
    };
    let repo_cls = if scope == SettingsScope::Repo {
        " active"
    } else {
        ""
    };
    let ovr_count_html = if repo_ovr_count > 0 {
        format!(
            r#" <span class="settings-ovr-count" data-repo-ovr-count="1">({repo_ovr_count})</span>"#
        )
    } else {
        r#" <span class="settings-ovr-count" data-repo-ovr-count="1" hidden></span>"#.to_string()
    };
    let scope_hidden = if is_local_sec { "" } else { " hidden" };
    let clear_hidden = if is_local_sec && scope == SettingsScope::Repo && repo_ovr_count > 0 {
        ""
    } else {
        " hidden"
    };

    let clear_repo_form = format!(
        r#"<form method="post" action="/settings/local" class="rr-inline-form settings-clear-form" data-settings-reset-form="1" data-no-dirty="1"{clear_hidden}>
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="thread" value="{slug}" />
  <input type="hidden" name="scope" value="repo" />
  <input type="hidden" name="section" value="{sec}" data-sync-section="1" />
  <input type="hidden" name="reset" value="1" />
  <button type="submit" class="rr-link-btn">Clear overrides</button>
</form>"#
    );

    let close_btn = if is_overlay {
        r#"<button type="button" class="settings-dlg-close" data-settings-close="1" title="Close (Esc)" aria-label="Close settings">&times;</button>"#
    } else {
        ""
    };
    let heading_html = if is_overlay {
        r#"<h2 class="settings-hdr-title" id="settings-dialog-title">Settings</h2>"#
    } else {
        r#"<h1 class="settings-hdr-title">Settings</h1>"#
    };

    let flash_html = if let Some(e) = err {
        format!(
            r#"<div class="settings-flash err" role="alert">{}</div>"#,
            escape_html(e)
        )
    } else if let Some(m) = flash {
        format!(
            r#"<div class="settings-flash" role="status">{}</div>"#,
            escape_html(m)
        )
    } else {
        String::new()
    };

    let appearance_panel = local::render_appearance_layout_panel(
        ws,
        &global_cfg,
        &repo_cfg,
        &inherited_for_repo,
        &effective,
        scope,
        sec == "appearance",
    );
    let local_ctx = local::LocalRenderCtx {
        ws,
        global_cfg: &global_cfg,
        repo_cfg: &repo_cfg,
        inherited_for_repo: &inherited_for_repo,
        drivers: &drivers,
        scope,
        slug: &slug,
        csrf: &csrf,
    };
    let drivers_panel = local::render_drivers_sync_panel(&local_ctx, sec == "drivers");
    let sandbox_panel = sandbox::render_sandbox_panel(&local_ctx, sec == "sandbox");
    let workspace_panel =
        repo::render_workspace_panel(ws, &drivers, &slug, &csrf, sec == "workspace");
    let thread_panel = repo::render_thread_panel(td, &slug, &csrf, sec == "thread");
    let env_panel = repo::render_env_panel(ws, sec == "env");

    let ws_theme = crate::settings::normalize_theme(ws.config.theme.as_deref())
        .unwrap_or_else(|| "default".to_string());
    let inh_for_scope = match scope {
        SettingsScope::Repo => serde_json::json!({
            "theme": inherited_for_repo.theme,
            "color_scheme": inherited_for_repo.color_scheme.as_str(),
            "editor_default": inherited_for_repo.editor_default.as_str(),
            "preview_width": inherited_for_repo.preview_width.as_str(),
            "custom_theme": {
                "light": {
                    "live": inherited_for_repo.custom_theme.light.live,
                    "success": inherited_for_repo.custom_theme.light.success,
                    "warning": inherited_for_repo.custom_theme.light.warning,
                    "error": inherited_for_repo.custom_theme.light.error,
                    "brand": inherited_for_repo.custom_theme.light.brand,
                },
                "dark": {
                    "live": inherited_for_repo.custom_theme.dark.live,
                    "success": inherited_for_repo.custom_theme.dark.success,
                    "warning": inherited_for_repo.custom_theme.dark.warning,
                    "error": inherited_for_repo.custom_theme.dark.error,
                    "brand": inherited_for_repo.custom_theme.dark.brand,
                }
            }
        }),
        SettingsScope::Global => serde_json::json!({
            "theme": ws_theme,
            "color_scheme": "system",
            "editor_default": "auto",
            "preview_width": "wide",
            "custom_theme": {
                "light": {
                    "live": crate::settings::ResolvedCustomTheme::default_light().live,
                    "success": crate::settings::ResolvedCustomTheme::default_light().success,
                    "warning": crate::settings::ResolvedCustomTheme::default_light().warning,
                    "error": crate::settings::ResolvedCustomTheme::default_light().error,
                    "brand": crate::settings::ResolvedCustomTheme::default_light().brand,
                },
                "dark": {
                    "live": crate::settings::ResolvedCustomTheme::default_dark().live,
                    "success": crate::settings::ResolvedCustomTheme::default_dark().success,
                    "warning": crate::settings::ResolvedCustomTheme::default_dark().warning,
                    "error": crate::settings::ResolvedCustomTheme::default_dark().error,
                    "brand": crate::settings::ResolvedCustomTheme::default_dark().brand,
                }
            }
        }),
    };
    let meta_json = crate::web::types::json_for_script(&serde_json::json!({
        "mode": if is_overlay { "overlay" } else { "page" },
        "thread": td.slug,
        "section": sec,
        "scope": scope_str,
        "repoOverrides": repo_overrides,
        "inherited": inh_for_scope,
        "effectiveScheme": effective.color_scheme.as_str(),
    }));

    let nav_html = format!(
        r#"<div class="settings-nav-group">
      <div class="settings-nav-group-hdr"><span>Preferences</span><span class="settings-nav-tag">instant</span></div>
      {nav_app}
      {nav_drv}
      {nav_sb}
    </div>
    <div class="settings-nav-group">
      <div class="settings-nav-group-hdr"><span>Repository</span><span class="settings-nav-tag">Git</span></div>
      {nav_ws}
      {nav_th}
    </div>
    <div class="settings-nav-group">
      <div class="settings-nav-group-hdr"><span>System</span></div>
      {nav_env}
    </div>"#,
        nav_app = nav_link(
            &slug,
            scope_str,
            "appearance",
            "Appearance & Layout",
            None,
            sec
        ),
        nav_drv = nav_link(&slug, scope_str, "drivers", "Drivers & Sync", None, sec),
        nav_sb = nav_link(&slug, scope_str, "sandbox", "Sandbox", None, sec),
        nav_ws = nav_link(
            &slug,
            scope_str,
            "workspace",
            "Workspace",
            Some("project.toml"),
            sec
        ),
        nav_th = nav_link(
            &slug,
            scope_str,
            "thread",
            "Active thread",
            Some(&td.slug),
            sec
        ),
        nav_env = nav_link(&slug, scope_str, "env", "Environment", None, sec),
    );

    let sidebar_footer = if is_overlay {
        format!(
            r#"<div class="settings-nav-footer">
      <span class="small muted">Press <code>Esc</code> to close</span>
      <a href="/settings?t={slug}&amp;section={sec}&amp;scope={scope_str}" class="small muted" data-settings-full-link="1">Full page</a>
    </div>"#
        )
    } else {
        String::new()
    };

    let main_open = if is_overlay {
        r#"<div class="settings-main" data-settings-main="1">"#
    } else {
        r#"<main class="settings-main" data-settings-main="1">"#
    };
    let main_close = if is_overlay { "</div>" } else { "</main>" };
    let mode_cls = if is_overlay {
        " settings-shell-overlay"
    } else {
        ""
    };

    format!(
        r#"<div class="settings-shell{mode_cls}" data-settings-root="1" data-settings-mode="{mode_str}" data-settings-scope="{scope_str}" data-settings-section="{sec}" data-settings-thread="{slug}" data-no-dirty="1">
  <script type="application/json" class="settings-meta-json">{meta_json}</script>
  <form id="settings-local-form" method="post" action="/settings/local" data-save-form="1" data-no-dirty="1" class="settings-hidden-form">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="hidden" name="thread" value="{slug}" />
    <input type="hidden" name="scope" value="{scope_str}" />
    <input type="hidden" name="section" value="{sec}" data-sync-section="1" />
    <input type="hidden" name="sandbox_touched" value="0" data-sandbox-touched="1" />
  </form>
  <div class="settings-topbar">
    <div class="settings-topbar-left">
      {heading_html}
      <div class="settings-search-wrap">
        <input type="search" class="settings-search-input" data-settings-search="1" placeholder="Filter settings (theme, width, driver, sync, lean)..." aria-label="Filter settings" autocomplete="off" spellcheck="false" />
        <span class="settings-search-kbd" aria-hidden="true">/</span>
      </div>
    </div>
    <div class="settings-topbar-right">
      <div class="settings-scope-wrap" data-settings-scope-wrap="1"{scope_hidden}>
        <div class="seg seg-sm" aria-label="Settings scope">
          <a href="/settings?t={slug}&amp;section={sec}&amp;scope=global" class="{global_cls}" data-settings-scope="global">Global</a>
          <a href="/settings?t={slug}&amp;section={sec}&amp;scope=repo" class="{repo_cls}" data-settings-scope="repo">This repo{ovr_count_html}</a>
        </div>
        {clear_repo_form}
      </div>
      <span class="settings-save-status" data-settings-status="1" role="status" aria-live="polite"></span>
      {close_btn}
    </div>
  </div>
  <div class="settings-body">
    <aside class="settings-nav">
      <nav aria-label="Settings sections">{nav_html}</nav>
      {sidebar_footer}
    </aside>
    {main_open}
      <div class="settings-inner">
        {flash_html}
        <div class="settings-search-empty small muted" data-settings-search-empty="1" hidden>No matching settings. Try <code>theme</code>, <code>width</code>, <code>driver</code>, <code>sync</code>, or <code>lean</code>.</div>
        {appearance_panel}
        {drivers_panel}
        {sandbox_panel}
        {workspace_panel}
        {thread_panel}
        {env_panel}
        <noscript>
          <div class="settings-actions">
            <span class="small muted">JavaScript disabled: submit local preference changes explicitly.</span>
            <button type="submit" form="settings-local-form" class="primary">Save preferences</button>
          </div>
        </noscript>
      </div>
    {main_close}
  </div>
</div>"#,
        mode_str = if is_overlay { "overlay" } else { "page" },
    )
}

pub fn render_settings_overlay(
    ws: &Workspace,
    td: &ThreadData,
    section: &str,
    scope: SettingsScope,
    flash: Option<&str>,
    err: Option<&str>,
    csrf_token: &str,
) -> String {
    render_settings_shell_inner(ws, td, section, scope, flash, err, csrf_token, true)
}

pub fn render_settings_page(
    ws: &Workspace,
    td: &ThreadData,
    section: &str,
    scope: SettingsScope,
    flash: Option<&str>,
    err: Option<&str>,
    chrome: PageChrome<'_>,
) -> String {
    let body_inner =
        render_settings_shell_inner(ws, td, section, scope, flash, err, chrome.csrf_token, false);
    page_shell(ws, td, "settings", "Settings", chrome, &body_inner)
}
