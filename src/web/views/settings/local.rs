use super::custom_theme::render_custom_theme_panel;
use super::{
    RowOverrideState, fmt_editor, fmt_effort, fmt_interval, fmt_preview_width, fmt_scheme,
    fmt_theme, radio_opt, render_char_cap_ctrl, render_env_char_cap_notice, render_inline_row,
};
use crate::markdown::escape_html;
use crate::model::EffortLevel;
use crate::settings::{
    ColorScheme, DEFAULT_SYNC_AUTO_CHECK_SECS, DriverProbe, EditorDefault, EffectiveSettings,
    LocalSettingsFile, PreviewWidth, SettingsScope, format_model_label, normalize_theme,
    user_settings_path,
};
use crate::workspace::Workspace;

pub(super) const LOCAL_FORM_ID: Option<&str> = Some("settings-local-form");

pub(super) fn scope_subtitle(scope: SettingsScope) -> String {
    match scope {
        SettingsScope::Global => {
            let path = user_settings_path()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "~/.config/autocrank/settings.toml".to_string());
            format!(
                "Applies on this machine (<code>{}</code>). Changes save automatically.",
                escape_html(&path)
            )
        }
        SettingsScope::Repo => {
            "Overrides global defaults for this repository (<code>~/.config/autocrank/repos/…/local.toml</code>, stored outside the repo). Changes save automatically.".to_string()
        }
    }
}

fn tristate_bool_radios(
    field: &str,
    is_repo: bool,
    active_val: Option<bool>,
    inherited_val: bool,
    default_val: bool,
    labels: (&str, &str, &str, &str),
) -> String {
    let (inh_true, inh_false, lbl_true, lbl_false) = labels;
    let mut out = String::new();
    if is_repo {
        let inh_lbl = if inherited_val { inh_true } else { inh_false };
        out.push_str(&radio_opt(
            field,
            "inherit",
            inh_lbl,
            active_val.is_none(),
            LOCAL_FORM_ID,
        ));
    }
    let true_first = default_val;
    let first = if true_first {
        ("1", lbl_true, true)
    } else {
        ("0", lbl_false, false)
    };
    let second = if true_first {
        ("0", lbl_false, false)
    } else {
        ("1", lbl_true, true)
    };
    for (val, lbl, b) in [first, second] {
        let chk = if is_repo {
            active_val == Some(b)
        } else {
            active_val.unwrap_or(default_val) == b
        };
        out.push_str(&radio_opt(field, val, lbl, chk, LOCAL_FORM_ID));
    }
    format!(r#"<div class="settings-radio-group">{out}</div>"#)
}

fn render_workbench_and_board_blocks(
    active_cfg: &LocalSettingsFile,
    repo_cfg: &LocalSettingsFile,
    inherited_for_repo: &EffectiveSettings,
    is_repo: bool,
) -> String {
    let cur_ed = active_cfg.editor_default;
    let mut ed_radios = String::new();
    if is_repo {
        ed_radios.push_str(&radio_opt(
            "editor_default",
            "inherit",
            &format!(
                "Inherit ({})",
                fmt_editor(inherited_for_repo.editor_default)
            ),
            cur_ed.is_none(),
            LOCAL_FORM_ID,
        ));
    }
    for ed in [
        EditorDefault::Auto,
        EditorDefault::Preview,
        EditorDefault::Split,
    ] {
        let chk = if is_repo {
            cur_ed == Some(ed)
        } else {
            cur_ed.unwrap_or(EditorDefault::Auto) == ed
        };
        ed_radios.push_str(&radio_opt(
            "editor_default",
            ed.as_str(),
            fmt_editor(ed),
            chk,
            LOCAL_FORM_ID,
        ));
    }
    let ed_ctrl = format!(r#"<div class="settings-radio-group">{ed_radios}</div>"#);

    let cur_pw = active_cfg.preview_width;
    let mut pw_radios = String::new();
    if is_repo {
        pw_radios.push_str(&radio_opt(
            "preview_width",
            "inherit",
            &format!(
                "Inherit ({})",
                fmt_preview_width(inherited_for_repo.preview_width)
            ),
            cur_pw.is_none(),
            LOCAL_FORM_ID,
        ));
    }
    for pw in [
        PreviewWidth::Standard,
        PreviewWidth::Wide,
        PreviewWidth::Full,
    ] {
        let chk = if is_repo {
            cur_pw == Some(pw)
        } else {
            cur_pw.unwrap_or(PreviewWidth::Wide) == pw
        };
        pw_radios.push_str(&radio_opt(
            "preview_width",
            pw.as_str(),
            fmt_preview_width(pw),
            chk,
            LOCAL_FORM_ID,
        ));
    }
    let pw_ctrl = format!(r#"<div class="settings-radio-group">{pw_radios}</div>"#);

    let slug_ctrl = tristate_bool_radios(
        "show_full_model_slugs",
        is_repo,
        active_cfg.show_full_model_slugs,
        inherited_for_repo.show_full_model_slugs,
        false,
        (
            "Inherit (Full slugs)",
            "Inherit (Short names)",
            "Full slugs",
            "Short names",
        ),
    );
    let slug_ex_a = format_model_label("claude-opus-4-6-20260401", false);
    let slug_ex_b = format_model_label("gpt-5.4-high-reasoning-2026", false);
    let slug_desc = format!(
        "Compact names (<code>{slug_ex_a}</code>, <code>{slug_ex_b}</code>) on cards and runners; full dated slugs stay in tooltips and <code>/stats</code>."
    );
    let grp_ctrl = tristate_bool_radios(
        "board_group_sources",
        is_repo,
        active_cfg.board_group_sources,
        inherited_for_repo.board_group_sources,
        true,
        (
            "Inherit (Stacks)",
            "Inherit (Expanded)",
            "Collapsible stacks",
            "Always expanded",
        ),
    );
    let prev_ctrl = tristate_bool_radios(
        "board_preview_default_open",
        is_repo,
        active_cfg.board_preview_default_open,
        inherited_for_repo.board_preview_default_open,
        true,
        (
            "Inherit (Open)",
            "Inherit (Collapsed)",
            "Open by default",
            "Collapsed",
        ),
    );

    let r_editor = render_inline_row(
        Some("editor_default"),
        RowOverrideState::for_local(is_repo, repo_cfg.editor_default.is_some()),
        "Default editor layout",
        Some("Auto opens Preview below 1720px and Split on ultrawide monitors in Lab."),
        &ed_ctrl,
        "default editor layout lab auto preview split",
        "",
    );
    let r_width = render_inline_row(
        Some("preview_width"),
        RowOverrideState::for_local(is_repo, repo_cfg.preview_width.is_some()),
        "Preview text width",
        Some("Line measure for rendered mathematical prose in Lab."),
        &pw_ctrl,
        "preview text width sizing measure 76ch 104ch standard wide full prose layout",
        "",
    );
    let r_slugs = render_inline_row(
        Some("show_full_model_slugs"),
        RowOverrideState::for_local(is_repo, repo_cfg.show_full_model_slugs.is_some()),
        "Runner model labels",
        Some(&slug_desc),
        &slug_ctrl,
        "runner model labels short compact full dated slugs badges",
        "",
    );
    let r_grp = render_inline_row(
        Some("board_group_sources"),
        RowOverrideState::for_local(is_repo, repo_cfg.board_group_sources.is_some()),
        "Source stack grouping",
        Some(
            "Groups 2+ excerpts from the same paper into a collapsible stack on the Board; suspect excerpts always stay visible.",
        ),
        &grp_ctrl,
        "board source grouping collapsible stacks expanded paper excerpts",
        "",
    );
    let r_prev = render_inline_row(
        Some("board_preview_default_open"),
        RowOverrideState::for_local(is_repo, repo_cfg.board_preview_default_open.is_some()),
        "Inline KaTeX preview drawer",
        Some(
            "Keep the bottom preview drawer open by default on the Board (toggle anytime with <code>Space</code>).",
        ),
        &prev_ctrl,
        "board inline katex preview drawer open collapsed bottom space",
        "",
    );

    format!(
        r#"  <div class="settings-group-block" data-search-group="1">
    <div class="settings-subhead">Editor &amp; Lab</div>
    {r_editor}
    {r_width}
    {r_slugs}
  </div>
  <div class="settings-group-block" data-search-group="1">
    <div class="settings-subhead">Board</div>
    {r_grp}
    {r_prev}
  </div>"#
    )
}

pub(super) fn render_appearance_layout_panel(
    ws: &Workspace,
    global_cfg: &LocalSettingsFile,
    repo_cfg: &LocalSettingsFile,
    inherited_for_repo: &EffectiveSettings,
    effective: &EffectiveSettings,
    scope: SettingsScope,
    is_active: bool,
) -> String {
    let active_cfg = match scope {
        SettingsScope::Global => global_cfg,
        SettingsScope::Repo => repo_cfg,
    };
    let hidden = if is_active { "" } else { " hidden" };
    let is_repo = scope == SettingsScope::Repo;

    let cur_theme = normalize_theme(active_cfg.theme.as_deref());
    let ws_theme = normalize_theme(ws.config.theme.as_deref()).unwrap_or_else(|| "default".into());
    let inh_theme_lbl = match scope {
        SettingsScope::Repo => format!("Inherit ({})", fmt_theme(&inherited_for_repo.theme)),
        SettingsScope::Global => format!("Workspace ({})", fmt_theme(&ws_theme)),
    };
    let theme_radios = format!(
        r#"<div class="settings-radio-group">{}{}{}{}</div>"#,
        radio_opt(
            "theme",
            "inherit",
            &inh_theme_lbl,
            cur_theme.is_none(),
            LOCAL_FORM_ID
        ),
        radio_opt(
            "theme",
            "default",
            "Default",
            cur_theme.as_deref() == Some("default"),
            LOCAL_FORM_ID
        ),
        radio_opt(
            "theme",
            "balmer",
            "Hydrogen Balmer",
            cur_theme.as_deref() == Some("balmer"),
            LOCAL_FORM_ID
        ),
        radio_opt(
            "theme",
            "custom",
            "Custom (Hex)",
            cur_theme.as_deref() == Some("custom"),
            LOCAL_FORM_ID
        ),
    );
    let custom_panel = render_custom_theme_panel(
        active_cfg,
        inherited_for_repo,
        effective,
        cur_theme.as_deref(),
        scope,
    );

    let cur_scheme = active_cfg.color_scheme;
    let mut scheme_radios = String::new();
    if is_repo {
        scheme_radios.push_str(&radio_opt(
            "color_scheme",
            "inherit",
            &format!("Inherit ({})", fmt_scheme(inherited_for_repo.color_scheme)),
            cur_scheme.is_none(),
            LOCAL_FORM_ID,
        ));
    }
    for cs in [ColorScheme::System, ColorScheme::Dark, ColorScheme::Light] {
        let chk = if is_repo {
            cur_scheme == Some(cs)
        } else {
            cur_scheme.unwrap_or(ColorScheme::System) == cs
        };
        scheme_radios.push_str(&radio_opt(
            "color_scheme",
            cs.as_str(),
            fmt_scheme(cs),
            chk,
            LOCAL_FORM_ID,
        ));
    }
    let scheme_ctrl = format!(r#"<div class="settings-radio-group">{scheme_radios}</div>"#);

    let r_theme = render_inline_row(
        Some("theme"),
        RowOverrideState::for_local(
            is_repo,
            repo_cfg.theme.is_some() || repo_cfg.has_any_custom_theme(),
        ),
        "Theme",
        Some("Applies immediately across the live workspace."),
        &theme_radios,
        "theme appearance default hydrogen balmer custom hex colors palette contrast",
        &custom_panel,
    );
    let r_scheme = render_inline_row(
        Some("color_scheme"),
        RowOverrideState::for_local(is_repo, repo_cfg.color_scheme.is_some()),
        "Color scheme",
        Some("Follow OS preference or pin Dark or Light explicitly."),
        &scheme_ctrl,
        "color scheme dark light system appearance mode",
        "",
    );
    let wb_board_blocks =
        render_workbench_and_board_blocks(active_cfg, repo_cfg, inherited_for_repo, is_repo);
    let sub = scope_subtitle(scope);

    format!(
        r#"<section class="settings-panel" data-settings-panel="appearance" data-panel-label="Appearance &amp; Layout"{hidden}>
  <div class="settings-head" data-panel-head="1">
    <div>
      <h2 class="settings-pane-title">Appearance &amp; Layout</h2>
      <p>{sub}</p>
    </div>
  </div>
  <div class="settings-group-block" data-search-group="1">
    {r_theme}
    {r_scheme}
  </div>
{wb_board_blocks}
</section>"#
    )
}

fn render_configured_drivers_block(
    drivers: &[DriverProbe],
    scope: SettingsScope,
    slug: &str,
    csrf: &str,
    quota_only: bool,
) -> String {
    let is_repo = scope == SettingsScope::Repo;
    let scope_str = scope.as_str();
    let expected_scope_lbl = if is_repo { "this repo" } else { "global" };
    let drv_target_file = if is_repo {
        "~/.config/autocrank/repos/…/drivers.toml"
    } else {
        "~/.config/autocrank/drivers.toml"
    };
    let driver_rows: String = drivers
        .iter()
        .map(|d| {
            let (kind_val, cmd_val, base_url_val, model_val, api_key_env_val) = match &d.config {
                crate::drivers::DriverConfig::Cli { cmd, .. } => (
                    "cli",
                    crate::settings::format_command_vec(cmd),
                    String::new(),
                    String::new(),
                    String::new(),
                ),
                crate::drivers::DriverConfig::Anthropic {
                    model, api_key_env, ..
                } => (
                    "anthropic",
                    String::new(),
                    String::new(),
                    model.clone(),
                    api_key_env.clone(),
                ),
                crate::drivers::DriverConfig::OpenAiCompat {
                    base_url,
                    model,
                    api_key_env,
                    ..
                } => (
                    "openai_compat",
                    String::new(),
                    base_url.clone(),
                    model.clone(),
                    api_key_env.clone().unwrap_or_default(),
                ),
            };
            let explicit_fam = d.config.explicit_model_family().unwrap_or("");
            let edit_btn = format!(
                r#"<button type="button" class="ctrl-xs settings-edit-btn" data-drv-edit="1" data-drv-name="{n}" data-drv-kind="{kind_val}" data-drv-cmd="{cmd}" data-drv-base-url="{url}" data-drv-model="{model}" data-drv-api-key-env="{api_env}" data-drv-model-family="{fam}">Edit</button>"#,
                n = escape_html(&d.name),
                cmd = escape_html(&cmd_val),
                url = escape_html(&base_url_val),
                model = escape_html(&model_val),
                api_env = escape_html(&api_key_env_val),
                fam = escape_html(explicit_fam),
            );
            let rm_btn = if d.source_scope == expected_scope_lbl {
                format!(
                    r#"{edit_btn}<form method="post" action="/settings/driver" class="rr-inline-form" data-settings-ajax-form="driver" data-no-dirty="1">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="thread" value="{slug}" />
  <input type="hidden" name="scope" value="{scope_str}" />
  <input type="hidden" name="op" value="remove" />
  <input type="hidden" name="name" value="{n}" />
  <button type="submit" class="rr-link-btn warn">Remove</button>
</form>"#,
                    n = escape_html(&d.name)
                )
            } else {
                format!(
                    r#"{edit_btn}<span class="small muted">{}</span>"#,
                    d.source_scope
                )
            };
            let fam_note = d
                .model_family
                .as_deref()
                .map(|f| format!(r#" <span class="small muted">({f})</span>"#, f = escape_html(f)))
                .unwrap_or_default();
            let is_metered = crate::drivers::is_metered_http_driver(&d.config);
            let (st_label, st_tone, st_title) = if quota_only && is_metered {
                let tip = if d.status_label == "ready" {
                    "Blocked while API billing guard is set to Subscriptions only".to_string()
                } else {
                    format!(
                        "Blocked while API billing guard is set to Subscriptions only (currently: {})",
                        d.status_label
                    )
                };
                ("blocked (subscriptions only)".to_string(), "warning", tip)
            } else {
                (d.status_label.clone(), d.status_tone, d.status_label.clone())
            };
            let metered_attrs = if is_metered {
                format!(
                    r#" data-metered-http="1" data-raw-status="{}" data-raw-tone="{}""#,
                    escape_html(&d.status_label),
                    d.status_tone
                )
            } else {
                String::new()
            };
            format!(
                r#"<div class="settings-list-row" data-search-item="1" data-search-terms="{terms}"{metered_attrs}>
  <code class="settings-trunc" title="{n}"><strong>{n}</strong></code>
  <span class="muted settings-trunc" title="{k}{fam_plain}"><code>{k}</code>{fam_note}</span>
  <span class="muted settings-trunc" title="{tgt}"><code>{tgt}</code></span>
  <span class="rr-status-inline {st_tone}" data-drv-status="1" title="{st_tip}"><span class="rr-dot {st_tone}"></span><span data-drv-status-lbl="1">{st}</span></span>
  <span class="settings-row-act">{rm_btn}</span>
</div>"#,
                terms = escape_html(&format!(
                    "driver {} {} {} {}",
                    d.name,
                    d.kind_label,
                    d.model_family.as_deref().unwrap_or(""),
                    d.target_summary
                )),
                n = escape_html(&d.name),
                k = d.kind_label,
                fam_plain = d
                    .model_family
                    .as_deref()
                    .map(|f| format!(" ({})", escape_html(f)))
                    .unwrap_or_default(),
                tgt = escape_html(&d.target_summary),
                st_tip = escape_html(&st_title),
                st = escape_html(&st_label),
            )
        })
        .collect();

    format!(
        r#"  <div class="settings-group-block settings-drivers-block" data-search-group="1">
    <div class="settings-subhead-row">
      <div class="settings-subhead">Configured drivers <code class="settings-subhead-code">{drv_target_file}</code></div>
      <span class="small muted">Store env var names (<code>OPENAI_API_KEY</code>), never raw keys.</span>
    </div>
    <div class="settings-list">{driver_rows}</div>
    <details class="rr-subform settings-drv-details" data-search-item="1" data-search-terms="add override driver openai_compat ollama vllm cli anthropic base_url api_key_env model_family">
      <summary class="small"><span class="link-like">+ Add or override a driver in {drv_target_file}</span></summary>
      <form method="post" action="/settings/driver" class="form-stack settings-drv-form" data-settings-ajax-form="driver" data-no-dirty="1">
        <input type="hidden" name="csrf" value="{csrf}" />
        <input type="hidden" name="thread" value="{slug}" />
        <input type="hidden" name="scope" value="{scope_str}" />
        <input type="hidden" name="op" value="upsert" />
        <div class="settings-grid-2">
          <label class="settings-field">
            <span>Driver name</span>
            <input type="text" name="name" placeholder="vllm-local" required />
          </label>
          <label class="settings-field">
            <span>Kind</span>
            <select name="kind" data-drv-kind-sel="1">
              <option value="openai_compat">OpenAI-compatible (Ollama / vLLM / OpenAI / Gemini)</option>
              <option value="cli">CLI (local binary)</option>
              <option value="anthropic">Anthropic (Messages API)</option>
            </select>
          </label>
        </div>
        <label class="settings-field" data-drv-for="cli" style="display:none">
          <span>Command (prompt sent on stdin)</span>
          <input type="text" name="cmd" placeholder="claude -p" />
        </label>
        <label class="settings-field" data-drv-for="openai_compat">
          <span>Base URL</span>
          <input type="text" name="base_url" placeholder="http://127.0.0.1:11434/v1" />
        </label>
        <div class="settings-grid-2" data-drv-for="api">
          <label class="settings-field">
            <span>Model</span>
            <input type="text" name="model" placeholder="qwen2.5:32b" />
          </label>
          <label class="settings-field">
            <span>API key env var (blank for local)</span>
            <input type="text" name="api_key_env" placeholder="OPENAI_API_KEY" />
          </label>
        </div>
        <label class="settings-field">
          <span>Model family (optional override)</span>
          <input type="text" name="model_family" placeholder="auto (e.g. anthropic, openai, google, qwen)" />
        </label>
        <div class="settings-form-right"><button type="submit" class="primary">Save driver</button></div>
      </form>
    </details>
  </div>"#
    )
}

fn render_seam_cap_row(
    ws: &Workspace,
    active_cfg: &LocalSettingsFile,
    repo_cfg: &LocalSettingsFile,
    inherited_for_repo: &EffectiveSettings,
    is_repo: bool,
) -> String {
    let cap_inh = if is_repo {
        inherited_for_repo.manuscript_char_cap
    } else {
        ws.config
            .manuscript_char_cap
            .map(|n| (n > 0).then_some(n))
            .unwrap_or(Some(crate::settings::DEFAULT_MANUSCRIPT_CHAR_CAP))
    };
    let cap_inh_lbl = if is_repo {
        format!(
            "Inherit ({})",
            crate::settings::format_char_cap_short(cap_inh)
        )
    } else {
        format!(
            "Workspace ({})",
            crate::settings::format_char_cap_short(cap_inh)
        )
    };
    let cap_ph = match cap_inh {
        Some(n) => n.to_string(),
        None => "0 (unlimited)".to_string(),
    };
    let cap_ctrl = render_char_cap_ctrl(
        LOCAL_FORM_ID,
        active_cfg.manuscript_char_cap,
        &cap_inh_lbl,
        &cap_ph,
    );
    let env_notice = render_env_char_cap_notice();
    render_inline_row(
        Some("manuscript_char_cap"),
        RowOverrideState::for_local(is_repo, repo_cfg.manuscript_char_cap.is_some()),
        "Manuscript audit char cap",
        Some(
            "Whole-manuscript body char cap for blind manuscript audit runs. Use <code>0</code> for unlimited or enter a custom count (e.g. <code>1.5M</code>). Overridden by <code>AUTOCRANK_MANUSCRIPT_CHAR_CAP</code>.",
        ),
        &cap_ctrl,
        "manuscript seam audit char cap limit budget oversized unlimited context window tokens",
        &env_notice,
    )
}

pub(super) struct LocalRenderCtx<'a> {
    pub ws: &'a Workspace,
    pub global_cfg: &'a LocalSettingsFile,
    pub repo_cfg: &'a LocalSettingsFile,
    pub inherited_for_repo: &'a EffectiveSettings,
    pub drivers: &'a [DriverProbe],
    pub scope: SettingsScope,
    pub slug: &'a str,
    pub csrf: &'a str,
}

fn build_driver_select_opts(
    drivers: &[DriverProbe],
    scope: SettingsScope,
    selected: Option<&str>,
    inherited: Option<&str>,
) -> String {
    let inherit_lbl = match (scope, inherited) {
        (SettingsScope::Repo, Some(d)) => format!("Inherit ({d})"),
        (SettingsScope::Repo, None) => "Inherit (none)".to_string(),
        (SettingsScope::Global, Some(d)) => format!("Workspace default ({d})"),
        (SettingsScope::Global, None) => "Workspace default".to_string(),
    };
    super::render_driver_select_options(drivers, selected, &inherit_lbl)
}

fn build_effort_radios(
    field: &str,
    is_repo: bool,
    active_val: Option<EffortLevel>,
    inh_val: EffortLevel,
) -> String {
    let mut r = String::new();
    let inh_lbl = if is_repo {
        format!("Inherit ({})", fmt_effort(inh_val))
    } else {
        format!("Workspace ({})", fmt_effort(inh_val))
    };
    r.push_str(&radio_opt(
        field,
        "inherit",
        &inh_lbl,
        active_val.is_none(),
        LOCAL_FORM_ID,
    ));
    for ef in [
        EffortLevel::Low,
        EffortLevel::Medium,
        EffortLevel::High,
        EffortLevel::Max,
    ] {
        r.push_str(&radio_opt(
            field,
            ef.as_str(),
            fmt_effort(ef),
            active_val == Some(ef),
            LOCAL_FORM_ID,
        ));
    }
    format!(r#"<div class="settings-radio-group">{r}</div>"#)
}

fn render_referee_eval_rows(
    active_cfg: &LocalSettingsFile,
    repo_cfg: &LocalSettingsFile,
    inherited_for_repo: &EffectiveSettings,
    is_repo: bool,
) -> (String, String) {
    let ref_eval_ctrl = {
        let cur = active_cfg.referee_eval;
        let inh_lbl = match inherited_for_repo.referee_eval {
            crate::settings::RefereeEvalMode::Auto => "Inherit (Auto)",
            crate::settings::RefereeEvalMode::Off => "Inherit (Off)",
        };
        let mut r = String::new();
        if is_repo {
            r.push_str(&radio_opt(
                "referee_eval",
                "inherit",
                inh_lbl,
                cur.is_none(),
                LOCAL_FORM_ID,
            ));
        }
        let eff_mode = cur.unwrap_or(crate::settings::RefereeEvalMode::Auto);
        for (mode, lbl) in [
            (crate::settings::RefereeEvalMode::Auto, "Auto (sandboxed)"),
            (crate::settings::RefereeEvalMode::Off, "Off"),
        ] {
            let chk = if is_repo {
                cur == Some(mode)
            } else {
                eff_mode == mode
            };
            r.push_str(&radio_opt(
                "referee_eval",
                mode.as_str(),
                lbl,
                chk,
                LOCAL_FORM_ID,
            ));
        }
        format!(
            r#"<div class="settings-radio-group" data-inherited-billing="{}">{r}</div>"#,
            inherited_for_repo.driver_billing.as_str()
        )
    };

    let ref_eval_rounds_ctrl = {
        let cur = active_cfg.referee_eval_max_rounds;
        let mut r = String::new();
        if is_repo {
            r.push_str(&radio_opt(
                "referee_eval_max_rounds",
                "inherit",
                &format!("Inherit ({})", inherited_for_repo.referee_eval_max_rounds),
                cur.is_none(),
                LOCAL_FORM_ID,
            ));
        }
        let eff_rounds = cur.unwrap_or(crate::settings::DEFAULT_REFEREE_EVAL_MAX_ROUNDS);
        let mut rounds_matched = is_repo && cur.is_none();
        for val in [1u8, 2, 3, 5] {
            let chk = if is_repo {
                cur == Some(val)
            } else {
                eff_rounds == val
            };
            if chk {
                rounds_matched = true;
            }
            r.push_str(&radio_opt(
                "referee_eval_max_rounds",
                &val.to_string(),
                &format!("{val}"),
                chk,
                LOCAL_FORM_ID,
            ));
        }
        if !rounds_matched && let Some(custom_val) = cur {
            r.push_str(&radio_opt(
                "referee_eval_max_rounds",
                &custom_val.to_string(),
                &format!("{custom_val}"),
                true,
                LOCAL_FORM_ID,
            ));
        }
        format!(
            r#"<div class="settings-radio-group" data-inherited-billing="{}">{r}</div>"#,
            inherited_for_repo.driver_billing.as_str()
        )
    };

    let sb_detected = crate::sandbox::detect_backend().label();
    let ref_eval_desc = format!(
        "Allows automated blind referees to run isolated offline Python/SymPy and Sage snippets (zero workspace or network access) before emitting a verdict. Detected sandbox backend: <code>{sb_detected}</code> (fails closed when <code>none</code>). Local only."
    );
    let r_ref_eval = render_inline_row(
        Some("referee_eval"),
        RowOverrideState::for_local(is_repo, repo_cfg.referee_eval.is_some()),
        "Blind referee Python/Sage scratchpad",
        Some(&ref_eval_desc),
        &ref_eval_ctrl,
        "blind referee python sympy sage scratchpad eval sandbox bwrap seatbelt",
        "",
    );
    let r_ref_eval_rounds = render_inline_row(
        Some("referee_eval_max_rounds"),
        RowOverrideState::for_local(is_repo, repo_cfg.referee_eval_max_rounds.is_some()),
        "Referee scratchpad round cap",
        Some(
            "Maximum sandboxed evaluation rounds per blind referee pass (at most 4 snippets total). Local only.",
        ),
        &ref_eval_rounds_ctrl,
        "blind referee scratchpad max rounds python sage eval budget",
        "",
    );
    (r_ref_eval, r_ref_eval_rounds)
}

pub(super) fn render_drivers_sync_panel(ctx: &LocalRenderCtx<'_>, is_active: bool) -> String {
    let LocalRenderCtx {
        ws,
        global_cfg,
        repo_cfg,
        inherited_for_repo,
        drivers,
        scope,
        slug,
        csrf,
    } = *ctx;
    let active_cfg = match scope {
        SettingsScope::Global => global_cfg,
        SettingsScope::Repo => repo_cfg,
    };
    let hidden = if is_active { "" } else { " hidden" };
    let is_repo = scope == SettingsScope::Repo;

    let dev_inh = if is_repo {
        inherited_for_repo.default_dev_driver.as_deref()
    } else {
        ws.config.default_dev_driver.as_deref()
    };
    let ref_inh = if is_repo {
        inherited_for_repo.default_referee_driver.as_deref()
    } else {
        ws.config.default_referee_driver.as_deref()
    };
    let dev_sel = format!(
        r#"<select class="settings-select" name="default_dev_driver" form="settings-local-form" aria-label="Default dev / cook driver">{}</select>"#,
        build_driver_select_opts(
            drivers,
            scope,
            active_cfg.default_dev_driver.as_deref(),
            dev_inh
        )
    );
    let ref_sel = format!(
        r#"<select class="settings-select" name="default_referee_driver" form="settings-local-form" aria-label="Default blind referee driver">{}</select>"#,
        build_driver_select_opts(
            drivers,
            scope,
            active_cfg.default_referee_driver.as_deref(),
            ref_inh
        )
    );

    let dev_eff_inh = if is_repo {
        inherited_for_repo.default_dev_effort
    } else {
        ws.config.default_dev_effort.unwrap_or(EffortLevel::High)
    };
    let ref_eff_inh = if is_repo {
        inherited_for_repo.default_referee_effort
    } else {
        ws.config
            .default_referee_effort
            .unwrap_or(EffortLevel::High)
    };
    let dev_eff_ctrl = build_effort_radios(
        "default_dev_effort",
        is_repo,
        active_cfg.default_dev_effort,
        dev_eff_inh,
    );
    let ref_eff_ctrl = build_effort_radios(
        "default_referee_effort",
        is_repo,
        active_cfg.default_referee_effort,
        ref_eff_inh,
    );
    let unatt_ctrl = tristate_bool_radios(
        "allow_unattended_workers",
        is_repo,
        active_cfg.allow_unattended_workers,
        inherited_for_repo.allow_unattended_workers,
        false,
        (
            "Inherit (Allow automatically)",
            "Inherit (Ask first time)",
            "Allow automatically",
            "Ask first time",
        ),
    );

    let cur_sync = active_cfg.sync_auto_check_secs;
    let mut sync_r = String::new();
    if is_repo {
        sync_r.push_str(&radio_opt(
            "sync_auto_check_secs",
            "inherit",
            &format!(
                "Inherit ({})",
                fmt_interval(inherited_for_repo.sync_auto_check_secs)
            ),
            cur_sync.is_none(),
            LOCAL_FORM_ID,
        ));
    }
    let eff_sync = cur_sync.unwrap_or(DEFAULT_SYNC_AUTO_CHECK_SECS);
    let mut sync_matched = is_repo && cur_sync.is_none();
    for (val, lbl) in [
        (0u64, "Manual"),
        (60, "1 min"),
        (300, "5 min"),
        (900, "15 min"),
    ] {
        let chk = if is_repo {
            cur_sync == Some(val)
        } else {
            eff_sync == val
        };
        if chk {
            sync_matched = true;
        }
        sync_r.push_str(&radio_opt(
            "sync_auto_check_secs",
            &val.to_string(),
            lbl,
            chk,
            LOCAL_FORM_ID,
        ));
    }
    if !sync_matched && let Some(custom_val) = cur_sync {
        sync_r.push_str(&radio_opt(
            "sync_auto_check_secs",
            &custom_val.to_string(),
            &fmt_interval(custom_val),
            true,
            LOCAL_FORM_ID,
        ));
    }
    let sync_ctrl = format!(r#"<div class="settings-radio-group">{sync_r}</div>"#);

    let sub = scope_subtitle(scope);
    let r_dev = render_inline_row(
        Some("default_dev_driver"),
        RowOverrideState::for_local(is_repo, repo_cfg.default_dev_driver.is_some()),
        "Default dev / cook driver",
        Some(
            "Preferred driver for Cook dev workers without editing shared <code>project.toml</code>.",
        ),
        &dev_sel,
        "default dev cook driver llm agent claude codex gemini agy ollama",
        "",
    );
    let r_ref = render_inline_row(
        Some("default_referee_driver"),
        RowOverrideState::for_local(is_repo, repo_cfg.default_referee_driver.is_some()),
        "Default blind referee driver",
        Some("Pick a separate model family from your dev driver for cross-family checks."),
        &ref_sel,
        "default blind referee driver cross family review audit",
        "",
    );
    let r_dev_eff = render_inline_row(
        Some("default_dev_effort"),
        RowOverrideState::for_local(is_repo, repo_cfg.default_dev_effort.is_some()),
        "Default dev / cook effort",
        None,
        &dev_eff_ctrl,
        "default dev cook effort low medium high max reasoning",
        "",
    );
    let r_ref_eff = render_inline_row(
        Some("default_referee_effort"),
        RowOverrideState::for_local(is_repo, repo_cfg.default_referee_effort.is_some()),
        "Default blind referee effort",
        None,
        &ref_eff_ctrl,
        "default blind referee effort low medium high max reasoning",
        "",
    );
    let r_cap = render_seam_cap_row(ws, active_cfg, repo_cfg, inherited_for_repo, is_repo);
    let eff_billing = if is_repo {
        active_cfg
            .driver_billing
            .unwrap_or(inherited_for_repo.driver_billing)
    } else {
        active_cfg
            .driver_billing
            .unwrap_or(crate::settings::DriverBillingMode::QuotaOnly)
    };
    let billing_ctrl = {
        let cur = active_cfg.driver_billing;
        let inh_lbl = match inherited_for_repo.driver_billing {
            crate::settings::DriverBillingMode::QuotaOnly => "Inherit (Subscriptions only)",
            crate::settings::DriverBillingMode::AllowApiKey => "Inherit (Allow API keys)",
        };
        let mut r = String::new();
        if is_repo {
            r.push_str(&radio_opt(
                "driver_billing",
                "inherit",
                inh_lbl,
                cur.is_none(),
                LOCAL_FORM_ID,
            ));
        }
        let eff_mode = cur.unwrap_or(crate::settings::DriverBillingMode::QuotaOnly);
        for (mode, lbl) in [
            (
                crate::settings::DriverBillingMode::QuotaOnly,
                "Subscriptions only",
            ),
            (
                crate::settings::DriverBillingMode::AllowApiKey,
                "Allow API keys",
            ),
        ] {
            let chk = if is_repo {
                cur == Some(mode)
            } else {
                eff_mode == mode
            };
            r.push_str(&radio_opt(
                "driver_billing",
                mode.as_str(),
                lbl,
                chk,
                LOCAL_FORM_ID,
            ));
        }
        format!(
            r#"<div class="settings-radio-group" data-inherited-billing="{}">{r}</div>"#,
            inherited_for_repo.driver_billing.as_str()
        )
    };
    let r_billing = render_inline_row(
        Some("driver_billing"),
        RowOverrideState::for_local(is_repo, repo_cfg.driver_billing.is_some()),
        "API billing guard",
        Some(
            r#"<span title="Strips ambient API-key env vars from subscription CLIs, blocks AGY BYOK modelProvider overrides, and blocks metered HTTP API drivers (does not inspect .env or CLI auth files). CLI override: --allow-api-billing or AUTOCRANK_ALLOW_API_BILLING=1.">Blocks metered API keys and HTTP drivers so runs stay on subscription quotas (local endpoints stay allowed). Local only.</span>"#,
        ),
        &billing_ctrl,
        "runner api billing guard quota subscriptions key byok agy modelProvider metered",
        "",
    );
    let r_unatt = render_inline_row(
        Some("allow_unattended_workers"),
        RowOverrideState::for_local(is_repo, repo_cfg.allow_unattended_workers.is_some()),
        "Unattended Cook worker permissions",
        Some(
            "Allows headless Cook workers in isolated git worktrees to run with non-interactive tool flags for Claude, Codex, Gemini, and AGY. Local only.",
        ),
        &unatt_ctrl,
        "unattended cook worker permissions dangerously skip sandbox yolo headless opt-in",
        "",
    );
    let (r_ref_eval, r_ref_eval_rounds) =
        render_referee_eval_rows(active_cfg, repo_cfg, inherited_for_repo, is_repo);
    let r_sync = render_inline_row(
        Some("sync_auto_check_secs"),
        RowOverrideState::for_local(is_repo, repo_cfg.sync_auto_check_secs.is_some()),
        "Sync upstream check interval",
        Some(
            "Runs a non-blocking <code>git fetch --prune</code> when opening <code>/sync</code> if the last check is older than this interval.",
        ),
        &sync_ctrl,
        "sync upstream auto check interval git fetch prune manual minutes polling",
        "",
    );
    let configured_block = render_configured_drivers_block(
        drivers,
        scope,
        slug,
        csrf,
        eff_billing == crate::settings::DriverBillingMode::QuotaOnly,
    );

    format!(
        r#"<section class="settings-panel" data-settings-panel="drivers" data-panel-label="Drivers &amp; Sync"{hidden}>
  <div class="settings-head" data-panel-head="1">
    <div>
      <h2 class="settings-pane-title">Drivers &amp; Sync</h2>
      <p>{sub}</p>
    </div>
  </div>
  <div class="settings-group-block" data-search-group="1">
    <div class="settings-subhead">Defaults &amp; Permissions</div>
    {r_dev}
    {r_ref}
    {r_dev_eff}
    {r_ref_eff}
    {r_cap}
    {r_billing}
    {r_unatt}
    {r_ref_eval}
    {r_ref_eval_rounds}
    {r_sync}
  </div>
{configured_block}
</section>"#
    )
}
