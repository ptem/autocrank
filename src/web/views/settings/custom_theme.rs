use crate::markdown::escape_html;
use crate::settings::{
    CUSTOM_THEME_DARK_REF_BG, CUSTOM_THEME_LIGHT_REF_BG, ColorScheme, EffectiveSettings,
    LocalSettingsFile, ResolvedCustomTheme, SettingsScope, WCAG_AA_TEXT_MIN_RATIO,
    wcag_contrast_ratio,
};

fn render_hex_item(
    palette_lbl: &str,
    bg_hex: &str,
    field: &str,
    label: &str,
    saved: Option<&str>,
    fallback: &str,
    low_counter: &mut usize,
) -> String {
    let val_txt = saved.unwrap_or("");
    let picker_val = saved.unwrap_or(fallback);
    let ratio = wcag_contrast_ratio(picker_val, bg_hex);
    let (warn_hidden, warn_text, warn_title) = match ratio {
        Some(r) if r < WCAG_AA_TEXT_MIN_RATIO => {
            *low_counter += 1;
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
    <input type="text" name="{field}" form="settings-local-form" value="{vt}" placeholder="{fb}" maxlength="7" class="settings-hex-input" data-hex-input="{field}" data-hex-bg="{bg_hex}" data-hex-palette="{palette_lbl}" aria-label="{palette_lbl} {label} hex value" spellcheck="false" />
  </div>
</div>"#,
        pv = escape_html(picker_val),
        vt = escape_html(val_txt),
        fb = escape_html(fallback),
        wh = warn_hidden,
        wtxt = escape_html(&warn_text),
        wt = escape_html(&warn_title),
    )
}

pub(super) fn render_custom_theme_panel(
    active_cfg: &LocalSettingsFile,
    inherited_for_repo: &EffectiveSettings,
    effective: &EffectiveSettings,
    cur_theme: Option<&str>,
    scope: SettingsScope,
) -> String {
    let active_dark = active_cfg.effective_custom_dark();
    let active_light = active_cfg.effective_custom_light();
    let res_dark = active_dark
        .merged_over(&inherited_for_repo.custom_theme.dark.clone().into_colors())
        .resolved_with_defaults(ResolvedCustomTheme::default_dark());
    let res_light = active_light
        .merged_over(&inherited_for_repo.custom_theme.light.clone().into_colors())
        .resolved_with_defaults(ResolvedCustomTheme::default_light());
    let show_panel = cur_theme == Some("custom")
        || (scope == SettingsScope::Repo
            && cur_theme.is_none()
            && inherited_for_repo.theme == "custom"
            && active_cfg.has_any_custom_theme());
    let custom_panel_style = if show_panel {
        ""
    } else {
        r#" style="display:none""#
    };

    let active_pal = if effective.color_scheme == ColorScheme::Light {
        "light"
    } else {
        "dark"
    };
    let mut dark_low = 0usize;
    let mut light_low = 0usize;
    let dark_rows = [
        (
            "custom_dark_live",
            "Live / Accent",
            active_dark.live.as_deref(),
            res_dark.live.as_str(),
        ),
        (
            "custom_dark_success",
            "Clean / Verified",
            active_dark.success.as_deref(),
            res_dark.success.as_str(),
        ),
        (
            "custom_dark_warning",
            "Attention / Stale",
            active_dark.warning.as_deref(),
            res_dark.warning.as_str(),
        ),
        (
            "custom_dark_error",
            "Error / Suspect",
            active_dark.error.as_deref(),
            res_dark.error.as_str(),
        ),
        (
            "custom_dark_brand",
            "Brand mark",
            active_dark.brand.as_deref(),
            res_dark.brand.as_str(),
        ),
    ]
    .into_iter()
    .map(|(f, lbl, saved, fb)| {
        render_hex_item(
            "dark",
            CUSTOM_THEME_DARK_REF_BG,
            f,
            lbl,
            saved,
            fb,
            &mut dark_low,
        )
    })
    .collect::<String>();

    let light_rows = [
        (
            "custom_light_live",
            "Live / Accent",
            active_light.live.as_deref(),
            res_light.live.as_str(),
        ),
        (
            "custom_light_success",
            "Clean / Verified",
            active_light.success.as_deref(),
            res_light.success.as_str(),
        ),
        (
            "custom_light_warning",
            "Attention / Stale",
            active_light.warning.as_deref(),
            res_light.warning.as_str(),
        ),
        (
            "custom_light_error",
            "Error / Suspect",
            active_light.error.as_deref(),
            res_light.error.as_str(),
        ),
        (
            "custom_light_brand",
            "Brand mark",
            active_light.brand.as_deref(),
            res_light.brand.as_str(),
        ),
    ]
    .into_iter()
    .map(|(f, lbl, saved, fb)| {
        render_hex_item(
            "light",
            CUSTOM_THEME_LIGHT_REF_BG,
            f,
            lbl,
            saved,
            fb,
            &mut light_low,
        )
    })
    .collect::<String>();

    let initial_low = dark_low + light_low;
    let (summary_hidden, summary_txt) = if initial_low > 0 {
        (
            "",
            format!(
                "{initial_low} color(s) below 4.5:1 WCAG AA contrast (still savable, may be harder to read)."
            ),
        )
    } else {
        (" hidden", String::new())
    };
    let dark_cls = if active_pal == "dark" {
        r#" class="active""#
    } else {
        ""
    };
    let light_cls = if active_pal == "light" {
        r#" class="active""#
    } else {
        ""
    };
    let dark_hidden = if active_pal == "dark" { "" } else { " hidden" };
    let light_hidden = if active_pal == "light" { "" } else { " hidden" };
    let tab_warn = |pal: &str, count: usize| {
        if count > 0 {
            format!(
                r#" <span class="settings-hex-tab-warn" data-hex-tab-warn="{pal}">({count})</span>"#
            )
        } else {
            format!(
                r#" <span class="settings-hex-tab-warn" data-hex-tab-warn="{pal}" hidden></span>"#
            )
        }
    };
    let dark_warn_dot = tab_warn("dark", dark_low);
    let light_warn_dot = tab_warn("light", light_low);

    format!(
        r#"<div id="settings-custom-theme" class="settings-custom-theme" data-active-palette="{active_pal}"{custom_panel_style}>
  <div class="settings-custom-bar">
    <div class="seg seg-sm" role="tablist" aria-label="Custom hex palette">
      <button type="button"{dark_cls} data-hex-tab="dark">Dark palette (#181b21){dark_warn_dot}</button>
      <button type="button"{light_cls} data-hex-tab="light">Light palette (#f7f8fa){light_warn_dot}</button>
    </div>
    <div class="settings-custom-presets">
      <button type="button" class="ctrl-sm" data-hex-preset="default">Reset Default</button>
      <button type="button" class="ctrl-sm" data-hex-preset="balmer">Load Balmer</button>
      <button type="button" class="ctrl-sm" data-hex-clear="1">Clear palette</button>
    </div>
  </div>
  <div class="settings-hex-pane" data-hex-pane="dark"{dark_hidden}>
    <div class="settings-hex-grid">{dark_rows}</div>
  </div>
  <div class="settings-hex-pane" data-hex-pane="light"{light_hidden}>
    <div class="settings-hex-grid">{light_rows}</div>
  </div>
  <div id="settings-contrast-summary" class="settings-contrast-summary small t-warn" role="status"{summary_hidden}>{summary_txt}</div>
</div>"#,
        summary_txt = escape_html(&summary_txt),
    )
}
