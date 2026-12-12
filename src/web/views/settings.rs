use super::shell::{PageChrome, page_shell};
use crate::markdown::escape_html;
use crate::model::{EffortLevel, VerificationMode};
use crate::settings::{
    ColorScheme, DEFAULT_SYNC_AUTO_CHECK_SECS, EditorDefault, LocalSettingsFile, PreviewWidth,
    SettingsScope, format_command_vec, format_model_label, inspect_drivers, inspect_env_tools,
    inspect_flake_nix, load_global_settings, load_repo_settings, normalize_theme,
    repo_settings_path, resolve_effective_settings, user_settings_path,
};
use crate::workspace::{ThreadData, Workspace};

fn fmt_interval(secs: u64) -> String {
    match secs {
        0 => "Manual only".to_string(),
        60 => "1 min".to_string(),
        300 => "5 min".to_string(),
        900 => "15 min".to_string(),
        n if n.is_multiple_of(60) => format!("{} min", n / 60),
        n => format!("{n}s"),
    }
}

fn fmt_theme(t: &str) -> &'static str {
    match t {
        "balmer" => "Hydrogen Balmer",
        "custom" => "Custom (Hex)",
        _ => "Default",
    }
}

fn fmt_scheme(cs: ColorScheme) -> &'static str {
    match cs {
        ColorScheme::System => "System",
        ColorScheme::Dark => "Dark",
        ColorScheme::Light => "Light",
    }
}

fn fmt_editor(ed: EditorDefault) -> &'static str {
    match ed {
        EditorDefault::Auto => "Auto (<1720px Preview)",
        EditorDefault::Preview => "Preview",
        EditorDefault::Split => "Split",
    }
}

fn fmt_preview_width(pw: PreviewWidth) -> &'static str {
    match pw {
        PreviewWidth::Standard => "Standard (76ch)",
        PreviewWidth::Wide => "Wide (104ch)",
        PreviewWidth::Full => "Full width",
    }
}

fn fmt_effort(ef: EffortLevel) -> &'static str {
    match ef {
        EffortLevel::Low => "Low",
        EffortLevel::Medium => "Medium",
        EffortLevel::High => "High",
        EffortLevel::Max => "Max",
    }
}

fn radio_opt(name: &str, value: &str, label: &str, checked: bool) -> String {
    format!(
        r#"<label class="settings-radio-opt"><input type="radio" name="{name}" value="{v}"{chk} /><span>{lbl}</span></label>"#,
        v = escape_html(value),
        chk = if checked { " checked" } else { "" },
        lbl = escape_html(label),
    )
}

#[expect(
    clippy::too_many_lines,
    reason = "legacy view monolith; shrinks once inline JS moves to assets/js in P2-21"
)]
pub fn render_settings_page(
    ws: &Workspace,
    td: &ThreadData,
    section: &str,
    scope: SettingsScope,
    flash: Option<&str>,
    err: Option<&str>,
    chrome: PageChrome<'_>,
) -> String {
    let csrf_token = chrome.csrf_token;
    let sec = match section {
        "workspace" | "thread" | "env" => section,
        _ => "local",
    };
    let slug = escape_html(&td.slug);
    let scope_str = scope.as_str();
    let csrf = escape_html(csrf_token);

    let global_cfg = load_global_settings();
    let repo_cfg = load_repo_settings(&ws.root);
    let inherited_for_repo =
        resolve_effective_settings(&ws.config, &global_cfg, &LocalSettingsFile::default());
    let drivers = inspect_drivers(&ws.root);

    let nav_items = [
        ("local", "This machine", "Local · never synced"),
        ("workspace", "Workspace", "Shared · project.toml"),
        ("thread", "Active thread", "Shared · thread.toml"),
        ("env", "Environment & Nix", "Read-only diagnostics"),
    ];
    let nav_html: String = nav_items
        .iter()
        .map(|(id, name, sub)| {
            let cls = if *id == sec { "active" } else { "" };
            format!(
                r#"<a href="/settings?t={slug}&amp;section={id}&amp;scope={scope_str}" class="{cls}"><span class="settings-nav-name">{name}</span><span class="settings-nav-sub">{sub}</span></a>"#
            )
        })
        .collect();

    let flash_html = if let Some(e) = err {
        format!(
            r#"<div class="settings-flash err">{}</div>"#,
            escape_html(e)
        )
    } else if let Some(m) = flash {
        format!(r#"<div class="settings-flash">{}</div>"#, escape_html(m))
    } else {
        String::new()
    };

    let pane_html = match sec {
        "local" => {
            let active_cfg = match scope {
                SettingsScope::Global => &global_cfg,
                SettingsScope::Repo => &repo_cfg,
            };
            let target_path = match scope {
                SettingsScope::Global => user_settings_path()
                    .map(|p| p.display().to_string())
                    .unwrap_or_else(|| "~/.config/autocrank/settings.toml".to_string()),
                SettingsScope::Repo => repo_settings_path(&ws.root).display().to_string(),
            };
            let scope_desc = match scope {
                SettingsScope::Global => format!(
                    "Applies to every workspace on this machine (<code>{}</code>). Never committed to Git.",
                    escape_html(&target_path)
                ),
                SettingsScope::Repo => "Overrides global defaults for this repository only (<code>.autocrank/local.toml</code>, gitignored). Leave any field on Inherit to track your global setting.".to_string(),
            };
            let global_cls = if scope == SettingsScope::Global {
                "active"
            } else {
                ""
            };
            let repo_cls = if scope == SettingsScope::Repo {
                "active"
            } else {
                ""
            };

            // Sync auto-check radio group
            let mut sync_radios = String::new();
            let cur_sync = active_cfg.sync_auto_check_secs;
            if scope == SettingsScope::Repo {
                sync_radios.push_str(&radio_opt(
                    "sync_auto_check_secs",
                    "inherit",
                    &format!(
                        "Inherit ({})",
                        fmt_interval(inherited_for_repo.sync_auto_check_secs)
                    ),
                    cur_sync.is_none(),
                ));
            }
            let effective_sync_for_global = cur_sync.unwrap_or(DEFAULT_SYNC_AUTO_CHECK_SECS);
            for (val, lbl) in [
                (0u64, "Manual only"),
                (60, "1 min"),
                (300, "5 min"),
                (900, "15 min"),
            ] {
                let checked = match scope {
                    SettingsScope::Global => effective_sync_for_global == val,
                    SettingsScope::Repo => cur_sync == Some(val),
                };
                sync_radios.push_str(&radio_opt(
                    "sync_auto_check_secs",
                    &val.to_string(),
                    lbl,
                    checked,
                ));
            }

            // Driver selects
            let build_driver_opts = |selected: Option<&str>, inherited: Option<&str>| -> String {
                let inherit_lbl = match (scope, inherited) {
                    (SettingsScope::Repo, Some(d)) => format!("Inherit ({d})"),
                    (SettingsScope::Repo, None) => "Inherit (none)".to_string(),
                    (SettingsScope::Global, Some(d)) => format!("Workspace default ({d})"),
                    (SettingsScope::Global, None) => "Workspace default".to_string(),
                };
                let mut opts = format!(
                    r#"<option value=""{}>{}</option>"#,
                    if selected.is_none() { " selected" } else { "" },
                    escape_html(&inherit_lbl)
                );
                for d in &drivers {
                    let sel = if selected == Some(d.name.as_str()) {
                        " selected"
                    } else {
                        ""
                    };
                    opts.push_str(&format!(
                        r#"<option value="{n}"{sel}>{n} ({st})</option>"#,
                        n = escape_html(&d.name),
                        st = escape_html(&d.status_label)
                    ));
                }
                opts
            };
            let dev_inherited = match scope {
                SettingsScope::Repo => inherited_for_repo.default_dev_driver.as_deref(),
                SettingsScope::Global => ws.config.default_dev_driver.as_deref(),
            };
            let ref_inherited = match scope {
                SettingsScope::Repo => inherited_for_repo.default_referee_driver.as_deref(),
                SettingsScope::Global => ws.config.default_referee_driver.as_deref(),
            };
            let dev_opts =
                build_driver_opts(active_cfg.default_dev_driver.as_deref(), dev_inherited);
            let ref_opts =
                build_driver_opts(active_cfg.default_referee_driver.as_deref(), ref_inherited);

            // Effort radio groups (dev & referee)
            let build_effort_radios =
                |field: &str, active_val: Option<EffortLevel>, inherited_val: EffortLevel| {
                    let mut radios = String::new();
                    let inherit_lbl = match scope {
                        SettingsScope::Repo => format!("Inherit ({})", fmt_effort(inherited_val)),
                        SettingsScope::Global => {
                            format!("Workspace default ({})", fmt_effort(inherited_val))
                        }
                    };
                    radios.push_str(&radio_opt(
                        field,
                        "inherit",
                        &inherit_lbl,
                        active_val.is_none(),
                    ));
                    for ef in [
                        EffortLevel::Low,
                        EffortLevel::Medium,
                        EffortLevel::High,
                        EffortLevel::Max,
                    ] {
                        radios.push_str(&radio_opt(
                            field,
                            ef.as_str(),
                            fmt_effort(ef),
                            active_val == Some(ef),
                        ));
                    }
                    radios
                };
            let dev_effort_inherited = match scope {
                SettingsScope::Repo => inherited_for_repo.default_dev_effort,
                SettingsScope::Global => ws.config.default_dev_effort.unwrap_or(EffortLevel::High),
            };
            let ref_effort_inherited = match scope {
                SettingsScope::Repo => inherited_for_repo.default_referee_effort,
                SettingsScope::Global => ws
                    .config
                    .default_referee_effort
                    .unwrap_or(EffortLevel::High),
            };
            let dev_effort_radios = build_effort_radios(
                "default_dev_effort",
                active_cfg.default_dev_effort,
                dev_effort_inherited,
            );
            let ref_effort_radios = build_effort_radios(
                "default_referee_effort",
                active_cfg.default_referee_effort,
                ref_effort_inherited,
            );

            // Theme radio group + custom multi-hue hex palette
            let cur_theme = normalize_theme(active_cfg.theme.as_deref());
            let ws_theme = normalize_theme(ws.config.theme.as_deref())
                .unwrap_or_else(|| "default".to_string());
            let inherit_theme_lbl = match scope {
                SettingsScope::Repo => {
                    format!("Inherit ({})", fmt_theme(&inherited_for_repo.theme))
                }
                SettingsScope::Global => format!("Workspace default ({})", fmt_theme(&ws_theme)),
            };
            let theme_radios = format!(
                "{}{}{}{}",
                radio_opt("theme", "inherit", &inherit_theme_lbl, cur_theme.is_none()),
                radio_opt(
                    "theme",
                    "default",
                    "Default",
                    cur_theme.as_deref() == Some("default")
                ),
                radio_opt(
                    "theme",
                    "balmer",
                    "Hydrogen Balmer",
                    cur_theme.as_deref() == Some("balmer")
                ),
                radio_opt(
                    "theme",
                    "custom",
                    "Custom (Hex)",
                    cur_theme.as_deref() == Some("custom")
                ),
            );
            let active_custom_dark = active_cfg.effective_custom_dark();
            let active_custom_light = active_cfg.effective_custom_light();
            let resolved_dark = active_custom_dark
                .merged_over(&inherited_for_repo.custom_theme.dark.clone().into_colors())
                .resolved_with_defaults(crate::settings::ResolvedCustomTheme::default_dark());
            let resolved_light = active_custom_light
                .merged_over(&inherited_for_repo.custom_theme.light.clone().into_colors())
                .resolved_with_defaults(crate::settings::ResolvedCustomTheme::default_light());
            let custom_panel_style =
                if cur_theme.as_deref() == Some("custom") || active_cfg.has_any_custom_theme() {
                    ""
                } else {
                    r#" style="display:none""#
                };
            let mut initial_low_contrast = 0usize;
            let mut hex_row = |palette_lbl: &str,
                               bg_hex: &str,
                               field: &str,
                               label: &str,
                               saved: Option<&str>,
                               fallback: &str|
             -> String {
                let val_txt = saved.unwrap_or("");
                let picker_val = saved.unwrap_or(fallback);
                let ratio = crate::settings::wcag_contrast_ratio(picker_val, bg_hex);
                let (warn_hidden, warn_text, warn_title) = match ratio {
                    Some(r) if r < crate::settings::WCAG_AA_TEXT_MIN_RATIO => {
                        initial_low_contrast += 1;
                        (
                            "",
                            format!("{r:.1}:1 low"),
                            format!(
                                "Contrast {r:.2}:1 against {palette_lbl} surface ({bg_hex}) is below WCAG AA 4.5:1"
                            ),
                        )
                    }
                    _ => (" hidden", String::new(), String::new()),
                };
                format!(
                    r#"<div class="settings-hex-item">
  <div class="settings-hex-lbl-row">
    <span class="settings-hex-lbl">{label}</span>
    <span class="settings-hex-warn" data-hex-warn="{field}" title="{wt}"{wh}>{wtxt}</span>
  </div>
  <div class="settings-hex-pair">
    <input type="color" class="settings-hex-swatch" value="{pv}" data-hex-swatch="{field}" data-hex-bg="{bg_hex}" data-hex-palette="{palette_lbl}" aria-label="{palette_lbl} {label} color picker" />
    <input type="text" name="{field}" value="{vt}" placeholder="{fb}" maxlength="7" class="settings-hex-input" data-hex-input="{field}" data-hex-bg="{bg_hex}" data-hex-palette="{palette_lbl}" aria-label="{palette_lbl} {label} hex value" spellcheck="false" />
  </div>
</div>"#,
                    pv = escape_html(picker_val),
                    vt = escape_html(val_txt),
                    fb = escape_html(fallback),
                    wh = warn_hidden,
                    wtxt = escape_html(&warn_text),
                    wt = escape_html(&warn_title),
                )
            };
            let dark_rows = format!(
                "{}{}{}{}{}",
                hex_row(
                    "dark",
                    crate::settings::CUSTOM_THEME_DARK_REF_BG,
                    "custom_dark_live",
                    "Live / Accent",
                    active_custom_dark.live.as_deref(),
                    &resolved_dark.live
                ),
                hex_row(
                    "dark",
                    crate::settings::CUSTOM_THEME_DARK_REF_BG,
                    "custom_dark_success",
                    "Clean / Verified",
                    active_custom_dark.success.as_deref(),
                    &resolved_dark.success
                ),
                hex_row(
                    "dark",
                    crate::settings::CUSTOM_THEME_DARK_REF_BG,
                    "custom_dark_warning",
                    "Attention / Stale",
                    active_custom_dark.warning.as_deref(),
                    &resolved_dark.warning
                ),
                hex_row(
                    "dark",
                    crate::settings::CUSTOM_THEME_DARK_REF_BG,
                    "custom_dark_error",
                    "Error / Suspect",
                    active_custom_dark.error.as_deref(),
                    &resolved_dark.error
                ),
                hex_row(
                    "dark",
                    crate::settings::CUSTOM_THEME_DARK_REF_BG,
                    "custom_dark_brand",
                    "Brand mark",
                    active_custom_dark.brand.as_deref(),
                    &resolved_dark.brand
                ),
            );
            let light_rows = format!(
                "{}{}{}{}{}",
                hex_row(
                    "light",
                    crate::settings::CUSTOM_THEME_LIGHT_REF_BG,
                    "custom_light_live",
                    "Live / Accent",
                    active_custom_light.live.as_deref(),
                    &resolved_light.live
                ),
                hex_row(
                    "light",
                    crate::settings::CUSTOM_THEME_LIGHT_REF_BG,
                    "custom_light_success",
                    "Clean / Verified",
                    active_custom_light.success.as_deref(),
                    &resolved_light.success
                ),
                hex_row(
                    "light",
                    crate::settings::CUSTOM_THEME_LIGHT_REF_BG,
                    "custom_light_warning",
                    "Attention / Stale",
                    active_custom_light.warning.as_deref(),
                    &resolved_light.warning
                ),
                hex_row(
                    "light",
                    crate::settings::CUSTOM_THEME_LIGHT_REF_BG,
                    "custom_light_error",
                    "Error / Suspect",
                    active_custom_light.error.as_deref(),
                    &resolved_light.error
                ),
                hex_row(
                    "light",
                    crate::settings::CUSTOM_THEME_LIGHT_REF_BG,
                    "custom_light_brand",
                    "Brand mark",
                    active_custom_light.brand.as_deref(),
                    &resolved_light.brand
                ),
            );
            let (summary_hidden, summary_txt) = if initial_low_contrast > 0 {
                (
                    "",
                    format!(
                        "{initial_low_contrast} color(s) below 4.5:1 WCAG AA contrast (still savable, may be harder to read)."
                    ),
                )
            } else {
                (" hidden", String::new())
            };
            let custom_theme_panel = format!(
                r#"<div id="settings-custom-theme" class="settings-custom-theme"{custom_panel_style}>
  <div class="settings-custom-head">
    <span class="small muted">Stored as <code>#rrggbb</code> hex in <code>[custom_theme_dark]</code> and <code>[custom_theme_light]</code>. Leave blank to inherit the scheme default.</span>
  </div>
  <div class="settings-custom-section">
    <div class="settings-custom-subhead">
      <span class="small"><strong>Dark palette</strong> <span class="muted">(checked on <code>#181b21</code>)</span></span>
      <div class="settings-custom-presets">
        <button type="button" class="ctrl-sm" onclick="applyCustomThemePreset('dark','default')">Default dark</button>
        <button type="button" class="ctrl-sm" onclick="applyCustomThemePreset('dark','balmer')">Balmer dark</button>
      </div>
    </div>
    <div class="settings-hex-grid">{dark_rows}</div>
  </div>
  <div class="settings-custom-section">
    <div class="settings-custom-subhead">
      <span class="small"><strong>Light palette</strong> <span class="muted">(checked on <code>#f7f8fa</code>)</span></span>
      <div class="settings-custom-presets">
        <button type="button" class="ctrl-sm" onclick="applyCustomThemePreset('light','default')">Default light</button>
        <button type="button" class="ctrl-sm" onclick="applyCustomThemePreset('light','balmer')">Balmer light</button>
      </div>
    </div>
    <div class="settings-hex-grid">{light_rows}</div>
  </div>
  <div id="settings-contrast-summary" class="settings-contrast-summary small t-warn" role="status"{summary_hidden}>{summary_txt}</div>
</div>"#,
                summary_txt = escape_html(&summary_txt),
            );

            // Color scheme radio group (System / Dark / Light)
            let cur_scheme = active_cfg.color_scheme;
            let mut scheme_radios = String::new();
            if scope == SettingsScope::Repo {
                scheme_radios.push_str(&radio_opt(
                    "color_scheme",
                    "inherit",
                    &format!("Inherit ({})", fmt_scheme(inherited_for_repo.color_scheme)),
                    cur_scheme.is_none(),
                ));
            }
            for cs in [ColorScheme::System, ColorScheme::Dark, ColorScheme::Light] {
                let checked = match scope {
                    SettingsScope::Global => cur_scheme.unwrap_or(ColorScheme::System) == cs,
                    SettingsScope::Repo => cur_scheme == Some(cs),
                };
                scheme_radios.push_str(&radio_opt(
                    "color_scheme",
                    cs.as_str(),
                    fmt_scheme(cs),
                    checked,
                ));
            }

            // Default editor layout radio group
            let cur_ed = active_cfg.editor_default;
            let mut ed_radios = String::new();
            if scope == SettingsScope::Repo {
                ed_radios.push_str(&radio_opt(
                    "editor_default",
                    "inherit",
                    &format!(
                        "Inherit ({})",
                        fmt_editor(inherited_for_repo.editor_default)
                    ),
                    cur_ed.is_none(),
                ));
            }
            for ed in [
                EditorDefault::Auto,
                EditorDefault::Preview,
                EditorDefault::Split,
            ] {
                let checked = match scope {
                    SettingsScope::Global => cur_ed.unwrap_or(EditorDefault::Auto) == ed,
                    SettingsScope::Repo => cur_ed == Some(ed),
                };
                ed_radios.push_str(&radio_opt(
                    "editor_default",
                    ed.as_str(),
                    fmt_editor(ed),
                    checked,
                ));
            }

            // Preview text width radio group
            let cur_pw = active_cfg.preview_width;
            let mut pw_radios = String::new();
            if scope == SettingsScope::Repo {
                pw_radios.push_str(&radio_opt(
                    "preview_width",
                    "inherit",
                    &format!(
                        "Inherit ({})",
                        fmt_preview_width(inherited_for_repo.preview_width)
                    ),
                    cur_pw.is_none(),
                ));
            }
            for pw in [
                PreviewWidth::Standard,
                PreviewWidth::Wide,
                PreviewWidth::Full,
            ] {
                let checked = match scope {
                    SettingsScope::Global => cur_pw.unwrap_or(PreviewWidth::Wide) == pw,
                    SettingsScope::Repo => cur_pw == Some(pw),
                };
                pw_radios.push_str(&radio_opt(
                    "preview_width",
                    pw.as_str(),
                    fmt_preview_width(pw),
                    checked,
                ));
            }

            // Runner model labels radio group (short names by default)
            let cur_slugs = active_cfg.show_full_model_slugs;
            let mut slug_radios = String::new();
            if scope == SettingsScope::Repo {
                let inh_lbl = if inherited_for_repo.show_full_model_slugs {
                    "Inherit (Full slugs)"
                } else {
                    "Inherit (Short names)"
                };
                slug_radios.push_str(&radio_opt(
                    "show_full_model_slugs",
                    "inherit",
                    inh_lbl,
                    cur_slugs.is_none(),
                ));
            }
            slug_radios.push_str(&radio_opt(
                "show_full_model_slugs",
                "0",
                "Short names (Default)",
                match scope {
                    SettingsScope::Global => !cur_slugs.unwrap_or(false),
                    SettingsScope::Repo => cur_slugs == Some(false),
                },
            ));
            slug_radios.push_str(&radio_opt(
                "show_full_model_slugs",
                "1",
                "Full model slugs",
                match scope {
                    SettingsScope::Global => cur_slugs.unwrap_or(false),
                    SettingsScope::Repo => cur_slugs == Some(true),
                },
            ));

            // Board Layer -1 source grouping radio group (collapsible stacks by default)
            let cur_grp = active_cfg.board_group_sources;
            let mut grp_radios = String::new();
            if scope == SettingsScope::Repo {
                let inh_lbl = if inherited_for_repo.board_group_sources {
                    "Inherit (Collapsible stacks)"
                } else {
                    "Inherit (Always expanded)"
                };
                grp_radios.push_str(&radio_opt(
                    "board_group_sources",
                    "inherit",
                    inh_lbl,
                    cur_grp.is_none(),
                ));
            }
            grp_radios.push_str(&radio_opt(
                "board_group_sources",
                "1",
                "Collapsible stacks (Default)",
                match scope {
                    SettingsScope::Global => cur_grp.unwrap_or(true),
                    SettingsScope::Repo => cur_grp == Some(true),
                },
            ));
            grp_radios.push_str(&radio_opt(
                "board_group_sources",
                "0",
                "Always expanded",
                match scope {
                    SettingsScope::Global => !cur_grp.unwrap_or(true),
                    SettingsScope::Repo => cur_grp == Some(false),
                },
            ));

            // Board inline preview drawer default state (open by default)
            let cur_prev_open = active_cfg.board_preview_default_open;
            let mut prev_open_radios = String::new();
            if scope == SettingsScope::Repo {
                let inh_lbl = if inherited_for_repo.board_preview_default_open {
                    "Inherit (Open by default)"
                } else {
                    "Inherit (Collapsed)"
                };
                prev_open_radios.push_str(&radio_opt(
                    "board_preview_default_open",
                    "inherit",
                    inh_lbl,
                    cur_prev_open.is_none(),
                ));
            }
            prev_open_radios.push_str(&radio_opt(
                "board_preview_default_open",
                "1",
                "Open by default (Default)",
                match scope {
                    SettingsScope::Global => cur_prev_open.unwrap_or(true),
                    SettingsScope::Repo => cur_prev_open == Some(true),
                },
            ));
            prev_open_radios.push_str(&radio_opt(
                "board_preview_default_open",
                "0",
                "Collapsed",
                match scope {
                    SettingsScope::Global => !cur_prev_open.unwrap_or(true),
                    SettingsScope::Repo => cur_prev_open == Some(false),
                },
            ));

            // Unattended Dev worker tool permissions (opt-in, never stored in project.toml)
            let cur_unattended = active_cfg.allow_unattended_workers;
            let mut unattended_radios = String::new();
            if scope == SettingsScope::Repo {
                let inh_lbl = if inherited_for_repo.allow_unattended_workers {
                    "Inherit (Allowed globally)"
                } else {
                    "Inherit (Ask first time)"
                };
                unattended_radios.push_str(&radio_opt(
                    "allow_unattended_workers",
                    "inherit",
                    inh_lbl,
                    cur_unattended.is_none(),
                ));
            }
            unattended_radios.push_str(&radio_opt(
                "allow_unattended_workers",
                "0",
                match scope {
                    SettingsScope::Global => "Ask first time (Default)",
                    SettingsScope::Repo => "Require opt-in",
                },
                match scope {
                    SettingsScope::Global => !cur_unattended.unwrap_or(false),
                    SettingsScope::Repo => cur_unattended == Some(false),
                },
            ));
            unattended_radios.push_str(&radio_opt(
                "allow_unattended_workers",
                "1",
                match scope {
                    SettingsScope::Global => "Allow automatically",
                    SettingsScope::Repo => "Allowed for this repo",
                },
                match scope {
                    SettingsScope::Global => cur_unattended.unwrap_or(false),
                    SettingsScope::Repo => cur_unattended == Some(true),
                },
            ));

            let clear_repo_btn = if scope == SettingsScope::Repo && !repo_cfg.is_empty() {
                format!(
                    r#"<form method="post" action="/settings/local" class="rr-inline-form">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="thread" value="{slug}" />
  <input type="hidden" name="scope" value="repo" />
  <input type="hidden" name="reset" value="1" />
  <button type="submit">Clear repo overrides</button>
</form>"#
                )
            } else {
                String::new()
            };

            let save_lbl = match scope {
                SettingsScope::Global => "Save global preferences",
                SettingsScope::Repo => "Save repo overrides",
            };

            // Configured drivers table
            let expected_scope_lbl = match scope {
                SettingsScope::Global => "global",
                SettingsScope::Repo => "this repo",
            };
            let driver_rows: String = drivers
                .iter()
                .map(|d| {
                    let rm_btn = if d.source_scope == expected_scope_lbl {
                        format!(
                            r#"<form method="post" action="/settings/driver" class="rr-inline-form">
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
                        format!(r#"<span class="small muted">{}</span>"#, d.source_scope)
                    };
                    let fam_note = d
                        .model_family
                        .as_deref()
                        .map(|f| format!(r#" <span class="small muted">({f})</span>"#, f = escape_html(f)))
                        .unwrap_or_default();
                    format!(
                        r#"<div class="settings-list-row">
  <code>{n}</code>
  <span class="muted"><code>{k}</code>{fam_note}</span>
  <span class="muted" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap" title="{tgt}"><code>{tgt}</code></span>
  <span class="rr-status-inline {tone}"><span class="rr-dot {tone}"></span>{st}</span>
  <span>{rm_btn}</span>
</div>"#,
                        n = escape_html(&d.name),
                        k = d.kind_label,
                        fam_note = fam_note,
                        tgt = escape_html(&d.target_summary),
                        tone = d.status_tone,
                        st = escape_html(&d.status_label),
                    )
                })
                .collect();

            let slug_ex_a = format_model_label("claude-opus-4-6-20260401", false);
            let slug_ex_b = format_model_label("gpt-5.4-high-reasoning-2026", false);
            let drv_target_file = match scope {
                SettingsScope::Global => "~/.config/autocrank/drivers.toml",
                SettingsScope::Repo => "drivers.toml (gitignored)",
            };

            format!(
                r##"<div class="settings-head">
  <div>
    <h1>This machine</h1>
    <p>{scope_desc}</p>
  </div>
  <div class="settings-scope-bar" aria-label="Settings scope">
    <a href="/settings?t={slug}&amp;section=local&amp;scope=global" class="{global_cls}">Global (~/.config)</a>
    <a href="/settings?t={slug}&amp;section=local&amp;scope=repo" class="{repo_cls}">This repo (.autocrank)</a>
  </div>
</div>

<form method="post" action="/settings/local" data-save-form="1">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="thread" value="{slug}" />
  <input type="hidden" name="scope" value="{scope_str}" />

  <div class="settings-row">
    <div class="settings-row-label">
      <h2>Sync upstream checks</h2>
      <p>Runs a non-blocking <code>git fetch --prune</code> when opening <code>/sync</code> if the last check is older than this interval.</p>
    </div>
    <div class="settings-row-ctrl">
      <div class="settings-radio-group">{sync_radios}</div>
    </div>
  </div>

  <div class="settings-row">
    <div class="settings-row-label">
      <h2>Driver defaults</h2>
      <p>Pick your preferred dev and blind-referee drivers without editing shared <code>project.toml</code>.</p>
    </div>
    <div class="settings-row-ctrl">
      <div class="settings-grid-2">
        <label class="settings-field">
          <span>Default dev / cook driver</span>
          <select name="default_dev_driver">{dev_opts}</select>
        </label>
        <label class="settings-field">
          <span>Default blind referee driver</span>
          <select name="default_referee_driver">{ref_opts}</select>
        </label>
      </div>
      <div class="settings-field">
        <span>Default dev / cook effort</span>
        <div class="settings-radio-group">{dev_effort_radios}</div>
      </div>
      <div class="settings-field">
        <span>Default blind referee effort</span>
        <div class="settings-radio-group">{ref_effort_radios}</div>
      </div>
      <div class="settings-field">
        <span>Unattended Cook worker permissions</span>
        <div class="settings-radio-group">{unattended_radios}</div>
        <span class="small muted">Allows headless Dev workers in isolated git worktrees to pass non-interactive permission flags (<code>claude</code>/<code>agy --dangerously-skip-permissions</code> &middot; <code>codex --sandbox workspace-write</code> &middot; <code>gemini --approval-mode yolo</code>). Stored locally only &mdash; never committed to <code>project.toml</code>.</span>
      </div>
    </div>
  </div>

  <div class="settings-row">
    <div class="settings-row-label">
      <h2>Appearance &amp; editor</h2>
      <p>Controls theme, explicit light/dark color scheme, and default Workbench layout.</p>
    </div>
    <div class="settings-row-ctrl">
      <div class="settings-field">
        <span>Theme</span>
        <div class="settings-radio-group">{theme_radios}</div>
        {custom_theme_panel}
      </div>
      <div class="settings-field">
        <span>Color scheme</span>
        <div class="settings-radio-group">{scheme_radios}</div>
      </div>
      <div class="settings-field">
        <span>Default card view</span>
        <div class="settings-radio-group">{ed_radios}</div>
      </div>
      <div class="settings-field">
        <span>Preview text width</span>
        <div class="settings-radio-group">{pw_radios}</div>
      </div>
      <div class="settings-field">
        <span>Runner model labels</span>
        <div class="settings-radio-group">{slug_radios}</div>
        <span class="small muted">Compact names (<code>{slug_ex_a}</code>, <code>{slug_ex_b}</code>) on cards/runners by default; full dated slugs stay in hover tooltips and <code>/stats</code>.</span>
      </div>
      <div class="settings-field">
        <span>Board Layer &minus;1 source grouping</span>
        <div class="settings-radio-group">{grp_radios}</div>
        <span class="small muted">Groups 2+ excerpts from the same paper into a collapsible stack on the Crank Board; suspect excerpts always stay visible.</span>
      </div>
      <div class="settings-field">
        <span>Board inline KaTeX preview</span>
        <div class="settings-radio-group">{prev_open_radios}</div>
        <span class="small muted">Keep the bottom preview drawer open by default on the Crank Board (toggle anytime with <code>Space</code> or the footer chevron).</span>
      </div>
    </div>
  </div>

  <div class="settings-actions">
    <span class="small muted">Changes apply immediately on reload.</span>
    <button type="submit" class="primary">{save_lbl}</button>
  </div>
</form>

<div style="margin-top:8px">{clear_repo_btn}</div>

<div class="settings-block">
  <div class="settings-block-head">
    <h2>Configured drivers</h2>
    <p>Saving a custom driver writes to <code>{drv_target_file}</code>. Store only environment variable names (<code>OPENAI_API_KEY</code>, etc.)—never raw API keys.</p>
  </div>
  <div class="settings-list">{driver_rows}</div>
  <details class="rr-subform" style="margin-top:8px;border-top:0;padding-top:4px">
    <summary class="small"><a>+ Add or override a driver in {drv_target_file}</a></summary>
    <form method="post" action="/settings/driver" class="form-stack" style="margin-top:10px">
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
          <select name="kind" id="drv-kind-sel" onchange="syncDriverKindFields()">
            <option value="openai_compat">openai_compat (Ollama / vLLM / OpenAI / Gemini)</option>
            <option value="cli">cli (local binary)</option>
            <option value="anthropic">anthropic (Messages API)</option>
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
      <div><button type="submit">Save driver</button></div>
    </form>
  </details>
</div>
<script>
  function syncDriverKindFields() {{
    var sel = document.getElementById("drv-kind-sel");
    if (!sel) return;
    var k = sel.value;
    document.querySelectorAll("[data-drv-for]").forEach(function (el) {{
      var f = el.getAttribute("data-drv-for");
      var show = (f === "cli" && k === "cli")
        || (f === "openai_compat" && k === "openai_compat")
        || (f === "api" && (k === "openai_compat" || k === "anthropic"));
      el.style.display = show ? "" : "none";
    }});
  }}
  function parseHexNorm(raw) {{
    var s = String(raw || "").trim();
    if (!s) return null;
    if (s.charAt(0) === "#") s = s.slice(1);
    if (/^[0-9a-fA-F]{{3}}$/.test(s)) {{
      s = s[0] + s[0] + s[1] + s[1] + s[2] + s[2];
    }}
    if (!/^[0-9a-fA-F]{{6}}$/.test(s)) return null;
    return "#" + s.toLowerCase();
  }}
  function hexRelLum(hex) {{
    var n = parseHexNorm(hex);
    if (!n) return null;
    var ch = [parseInt(n.slice(1, 3), 16) / 255, parseInt(n.slice(3, 5), 16) / 255, parseInt(n.slice(5, 7), 16) / 255];
    for (var i = 0; i < 3; i++) {{
      ch[i] = ch[i] <= 0.04045 ? (ch[i] / 12.92) : Math.pow((ch[i] + 0.055) / 1.055, 2.4);
    }}
    return 0.2126 * ch[0] + 0.7152 * ch[1] + 0.0722 * ch[2];
  }}
  function contrastRatio(fgHex, bgHex) {{
    var l1 = hexRelLum(fgHex), l2 = hexRelLum(bgHex);
    if (l1 === null || l2 === null) return null;
    var hi = Math.max(l1, l2), lo = Math.min(l1, l2);
    return (hi + 0.05) / (lo + 0.05);
  }}
  function refreshCustomContrastWarnings() {{
    var lowCount = 0;
    document.querySelectorAll("[data-hex-input]").forEach(function (inp) {{
      var key = inp.getAttribute("data-hex-input");
      var bg = inp.getAttribute("data-hex-bg") || "#181b21";
      var pal = inp.getAttribute("data-hex-palette") || "";
      var warn = document.querySelector('[data-hex-warn="' + key + '"]');
      var val = parseHexNorm(inp.value) || parseHexNorm(inp.placeholder);
      var ratio = val ? contrastRatio(val, bg) : null;
      if (warn) {{
        if (ratio !== null && ratio < 4.5) {{
          lowCount++;
          warn.hidden = false;
          warn.textContent = ratio.toFixed(1) + ":1 low";
          warn.setAttribute("title", "Contrast " + ratio.toFixed(2) + ":1 against " + pal + " surface (" + bg + ") is below WCAG AA 4.5:1");
        }} else {{
          warn.hidden = true;
          warn.textContent = "";
          warn.removeAttribute("title");
        }}
      }}
    }});
    var sum = document.getElementById("settings-contrast-summary");
    if (sum) {{
      if (lowCount > 0) {{
        sum.hidden = false;
        sum.textContent = lowCount + " color(s) below 4.5:1 WCAG AA contrast (still savable, may be harder to read).";
      }} else {{
        sum.hidden = true;
        sum.textContent = "";
      }}
    }}
  }}
  function applyCustomThemePreset(palette, kind) {{
    var presets = {{
      dark: {{
        default: {{ custom_dark_live: "#60a5fa", custom_dark_success: "#4ade80", custom_dark_warning: "#fbbf24", custom_dark_error: "#f87171", custom_dark_brand: "#e85d26" }},
        balmer:  {{ custom_dark_live: "#00efff", custom_dark_success: "#00efff", custom_dark_warning: "#c88cff", custom_dark_error: "#ff5c5c", custom_dark_brand: "#00efff" }}
      }},
      light: {{
        default: {{ custom_light_live: "#2563eb", custom_light_success: "#15803d", custom_light_warning: "#a16207", custom_light_error: "#b91c1c", custom_light_brand: "#c2410c" }},
        balmer:  {{ custom_light_live: "#2800ff", custom_light_success: "#007585", custom_light_warning: "#6b00bd", custom_light_error: "#cc0000", custom_light_brand: "#007585" }}
      }}
    }};
    var p = presets[palette] && presets[palette][kind];
    if (!p) return;
    Object.keys(p).forEach(function (k) {{
      var inp = document.querySelector('[data-hex-input="' + k + '"]');
      var sw = document.querySelector('[data-hex-swatch="' + k + '"]');
      if (inp) inp.value = p[k];
      if (sw) sw.value = p[k];
    }});
    refreshCustomContrastWarnings();
  }}
  (function () {{
    var panel = document.getElementById("settings-custom-theme");
    if (panel) {{
      document.querySelectorAll('input[name="theme"]').forEach(function (r) {{
        r.addEventListener("change", function () {{
          panel.style.display = (r.value === "custom" && r.checked) ? "" : "none";
        }});
      }});
      document.querySelectorAll("[data-hex-swatch]").forEach(function (sw) {{
        var key = sw.getAttribute("data-hex-swatch");
        var inp = document.querySelector('[data-hex-input="' + key + '"]');
        sw.addEventListener("input", function () {{
          if (inp) inp.value = sw.value;
          refreshCustomContrastWarnings();
        }});
        if (inp) {{
          inp.addEventListener("input", function () {{
            var norm = parseHexNorm(inp.value);
            if (norm) sw.value = norm;
            refreshCustomContrastWarnings();
          }});
        }}
      }});
      refreshCustomContrastWarnings();
    }}
  }})();
</script>"##
            )
        }
        "workspace" => {
            let ws_theme = normalize_theme(ws.config.theme.as_deref())
                .unwrap_or_else(|| "default".to_string());
            let ws_theme_radios = format!(
                "{}{}",
                radio_opt("theme", "balmer", "Hydrogen Balmer", ws_theme == "balmer"),
                radio_opt("theme", "default", "Default", ws_theme != "balmer"),
            );
            let build_ws_drv_opts = |sel_name: Option<&str>| -> String {
                let mut out = format!(
                    r#"<option value=""{}>None</option>"#,
                    if sel_name.is_none() { " selected" } else { "" }
                );
                for d in &drivers {
                    let sel = if sel_name == Some(d.name.as_str()) {
                        " selected"
                    } else {
                        ""
                    };
                    out.push_str(&format!(
                        r#"<option value="{n}"{sel}>{n} ({st})</option>"#,
                        n = escape_html(&d.name),
                        st = escape_html(&d.status_label)
                    ));
                }
                out
            };
            let ws_dev_opts = build_ws_drv_opts(ws.config.default_dev_driver.as_deref());
            let ws_ref_opts = build_ws_drv_opts(ws.config.default_referee_driver.as_deref());
            let build_ws_effort_radios = |field: &str, cur: Option<EffortLevel>| -> String {
                let eff_cur = cur.unwrap_or(EffortLevel::High);
                [
                    EffortLevel::Low,
                    EffortLevel::Medium,
                    EffortLevel::High,
                    EffortLevel::Max,
                ]
                .into_iter()
                .map(|ef| radio_opt(field, ef.as_str(), fmt_effort(ef), eff_cur == ef))
                .collect()
            };
            let ws_dev_effort_radios =
                build_ws_effort_radios("default_dev_effort", ws.config.default_dev_effort);
            let ws_ref_effort_radios =
                build_ws_effort_radios("default_referee_effort", ws.config.default_referee_effort);
            let pdf_cmd = ws
                .config
                .pdf_compiler
                .as_deref()
                .map(format_command_vec)
                .unwrap_or_default();

            let runner_rows: String = ws
                .config
                .runners
                .iter()
                .map(|(ext, cmd)| {
                    format!(
                        r#"<div class="settings-runner-row">
  <code class="settings-runner-ext">.{ext}</code>
  <code class="settings-runner-cmd">{cmd}</code>
  <form method="post" action="/settings/runner" class="rr-inline-form">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="hidden" name="thread" value="{slug}" />
    <input type="hidden" name="op" value="remove" />
    <input type="hidden" name="ext" value="{ext}" />
    <button type="submit" class="rr-link-btn warn">Remove</button>
  </form>
</div>"#,
                        ext = escape_html(ext),
                        cmd = escape_html(&format_command_vec(cmd)),
                    )
                })
                .collect();

            format!(
                r#"<div class="settings-head">
  <div>
    <h1>Workspace</h1>
    <p>Writes to Git-tracked <code>project.toml</code>. Changes sync across all collaborators.</p>
  </div>
</div>

<form method="post" action="/settings/workspace" data-save-form="1">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="thread" value="{slug}" />

  <div class="settings-row">
    <div class="settings-row-label">
      <h2>Identity</h2>
      <p>Workspace name and summary shown in exports, digests, and CLI status.</p>
    </div>
    <div class="settings-row-ctrl">
      <label class="settings-field">
        <span>Project name</span>
        <input type="text" name="name" value="{pname}" required />
      </label>
      <label class="settings-field">
        <span>Description</span>
        <textarea name="description" rows="2">{pdesc}</textarea>
      </label>
    </div>
  </div>

  <div class="settings-row">
    <div class="settings-row-label">
      <h2>Shared defaults</h2>
      <p>Fallback theme and drivers used for static exports and collaborators without local overrides.</p>
    </div>
    <div class="settings-row-ctrl">
      <div class="settings-field">
        <span>Default workspace theme</span>
        <div class="settings-radio-group">{ws_theme_radios}</div>
      </div>
      <div class="settings-grid-2">
        <label class="settings-field">
          <span>Fallback dev driver</span>
          <select name="default_dev_driver">{ws_dev_opts}</select>
        </label>
        <label class="settings-field">
          <span>Fallback referee driver</span>
          <select name="default_referee_driver">{ws_ref_opts}</select>
        </label>
      </div>
      <div class="settings-field">
        <span>Fallback dev effort</span>
        <div class="settings-radio-group">{ws_dev_effort_radios}</div>
      </div>
      <div class="settings-field">
        <span>Fallback referee effort</span>
        <div class="settings-radio-group">{ws_ref_effort_radios}</div>
      </div>
    </div>
  </div>

  <div class="settings-row">
    <div class="settings-row-label">
      <h2>PDF compiler</h2>
      <p>Command executed by Compile PDF on <code>.tex</code> or <code>.typ</code> drafts (leave blank to disable).</p>
    </div>
    <div class="settings-row-ctrl">
      <input type="text" name="pdf_compiler" value="{pdf_cmd}" placeholder="pdflatex -no-shell-escape -interaction=nonstopmode -halt-on-error" />
    </div>
  </div>

  <div class="settings-actions">
    <span class="small muted">Updates <code>project.toml</code> on disk.</span>
    <button type="submit" class="primary">Save project.toml</button>
  </div>
</form>

<div class="settings-row" style="margin-top:18px;border-top:1px solid var(--border)">
  <div class="settings-row-label">
    <h2>Check runners</h2>
    <p>Maps script extensions in card frontmatter to commands invoked by <code>autocrank run-check</code>.</p>
  </div>
  <div class="settings-row-ctrl">
    <div class="settings-list">{runner_rows}</div>
    <form method="post" action="/settings/runner" class="settings-inline-add">
      <input type="hidden" name="csrf" value="{csrf}" />
      <input type="hidden" name="thread" value="{slug}" />
      <input type="hidden" name="op" value="upsert" />
      <input type="text" name="ext" placeholder="jl" style="width:72px" required />
      <input type="text" name="cmd" placeholder="julia --project=." style="flex:1;min-width:180px" required />
      <button type="submit">Add / update runner</button>
    </form>
  </div>
</div>"#,
                pname = escape_html(&ws.config.name),
                pdesc = escape_html(&ws.config.description),
                pdf_cmd = escape_html(&pdf_cmd),
            )
        }
        "thread" => {
            let modes = [
                (
                    VerificationMode::Informal,
                    "informal",
                    "Computational falsification checks + blind refereeing.",
                ),
                (
                    VerificationMode::Hybrid,
                    "hybrid",
                    "Computational checks plus optional Lean 4 formal targets on key lemmas.",
                ),
                (
                    VerificationMode::Formal,
                    "formal",
                    "Lean 4 formal proof check required on every active claim card.",
                ),
            ];
            let mode_radios: String = modes
                .iter()
                .map(|(m, val, desc)| {
                    let chk = if td.config.mode == *m { " checked" } else { "" };
                    format!(
                        r#"<label class="settings-mode-item">
  <input type="radio" name="mode" value="{val}"{chk} />
  <div>
    <div><code><strong>{val}</strong></code></div>
    <div class="small muted">{desc}</div>
  </div>
</label>"#
                    )
                })
                .collect();

            format!(
                r#"<div class="settings-head">
  <div>
    <h1>Active thread &middot; <code>{slug}</code></h1>
    <p>Writes to Git-tracked <code>threads/{slug}/thread.toml</code>. Switch threads in the topbar to edit another thread.</p>
  </div>
</div>

<form method="post" action="/settings/thread" data-save-form="1">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="thread" value="{slug}" />

  <div class="settings-row">
    <div class="settings-row-label">
      <h2>Thread metadata</h2>
      <p>Title and core mathematical question injected into agent context and referee prompts.</p>
    </div>
    <div class="settings-row-ctrl">
      <label class="settings-field">
        <span>Title</span>
        <input type="text" name="title" value="{ttitle}" required />
      </label>
      <label class="settings-field">
        <span>Research question</span>
        <textarea name="question" rows="3">{tq}</textarea>
      </label>
    </div>
  </div>

  <div class="settings-row">
    <div class="settings-row-label">
      <h2>Verification mode</h2>
      <p>Controls pre-check rules and Lean 4 requirements for claims in this thread.</p>
    </div>
    <div class="settings-row-ctrl">
      <div class="settings-mode-list">{mode_radios}</div>
    </div>
  </div>

  <div class="settings-actions">
    <span class="small muted">Updates <code>threads/{slug}/thread.toml</code>.</span>
    <button type="submit" class="primary">Save thread.toml</button>
  </div>
</form>"#,
                ttitle = escape_html(&td.config.title),
                tq = escape_html(&td.config.question),
            )
        }
        _ => {
            let tools = inspect_env_tools();
            let tool_items: String = tools
                .iter()
                .map(|t| {
                    let (tone, st_lbl) = if t.installed {
                        ("success", "available")
                    } else {
                        ("muted", "not found")
                    };
                    format!(
                        r#"<div class="settings-tool-item">
  <div style="min-width:0">
    <code><strong>{n}</strong></code>
    <div class="settings-tool-path" title="{d}">{d}</div>
  </div>
  <span class="rr-status-inline {tone}"><span class="rr-dot {tone}"></span>{st_lbl}</span>
</div>"#,
                        n = t.name,
                        d = escape_html(&t.detail),
                    )
                })
                .collect();

            let flake = inspect_flake_nix(&ws.root);
            let flake_block = if flake.present {
                let tools_summary = if flake.tools.is_empty() {
                    "custom flake (no standard `tools = [...]` list detected)".to_string()
                } else {
                    format!(
                        "Active <code>mkResearchShell</code> tools: <code>{}</code>",
                        escape_html(&flake.tools.join(", "))
                    )
                };
                format!(
                    r#"<div class="rr-actions-meta">
  <span class="muted">{tools_summary}</span>
  <button type="button" class="btn-link" onclick="copyFlakePreview(this)">Copy flake.nix</button>
</div>
<pre id="flake-preview" class="settings-flake-pre">{raw}</pre>"#,
                    raw = escape_html(flake.raw_preview.trim()),
                )
            } else {
                r#"<div class="small muted">No <code>flake.nix</code> in this workspace. Run <code>autocrank init</code> or add a Nix devShell to pin Python, Sage, PARI/GP, Lean 4, LaTeX, or Typst across machines.</div>
<pre id="flake-preview" class="settings-flake-pre">devShells.x86_64-linux.default = autocrank.lib.mkResearchShell {
  system = "x86_64-linux";
  tools = [ "python" "mpmath" "sympy" "lean4" ];
};</pre>"#
                    .to_string()
            };

            format!(
                r#"<div class="settings-head">
  <div>
    <h1>Environment &amp; Nix</h1>
    <p>Read-only diagnostics for the running <code>autocrank serve</code> process (mirrors <code>autocrank doctor</code>).</p>
  </div>
</div>

<div class="settings-row">
  <div class="settings-row-label">
    <h2>Tools on <code>PATH</code></h2>
    <p>Runners and helpers visible to <code>run-check</code>, PDF ingest, and Sync.</p>
  </div>
  <div class="settings-row-ctrl">
    <div class="settings-tool-grid">{tool_items}</div>
  </div>
</div>

<div class="settings-row">
  <div class="settings-row-label">
    <h2><code>flake.nix</code> shell</h2>
    <p>Shown read-only so hand-edited Nix overlays stay untouched. Edit <code>flake.nix</code> directly, then run <code>direnv reload</code> or restart <code>nix develop</code>.</p>
  </div>
  <div class="settings-row-ctrl">
    {flake_block}
  </div>
</div>
<script>
  function copyFlakePreview(btn) {{
    var el = document.getElementById("flake-preview");
    if (!el) return;
    if (typeof window.autocrankCopyText === "function") {{
      window.autocrankCopyText(btn, el.textContent || "", "Copied", 1500);
    }}
  }}
</script>"#
            )
        }
    };

    let body_inner = format!(
        r#"<div class="settings-shell">
  <aside class="settings-nav">
    <div class="settings-nav-title">Settings</div>
    <nav aria-label="Settings sections">{nav_html}</nav>
  </aside>
  <main class="settings-main">
    <div class="settings-inner">
      {flash_html}
      {pane_html}
    </div>
  </main>
</div>"#
    );

    page_shell(ws, td, "settings", "Settings", chrome, &body_inner)
}
