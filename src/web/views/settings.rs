use super::shell::{AccessMode, page_shell};
use crate::markdown::escape_html;
use crate::model::{EffortLevel, VerificationMode};
use crate::settings::{
    ColorScheme, DEFAULT_SYNC_AUTO_CHECK_SECS, EditorDefault, LocalSettingsFile, PreviewWidth,
    SettingsScope, format_command_vec, inspect_drivers, inspect_env_tools, inspect_flake_nix,
    load_global_settings, load_repo_settings, normalize_theme, repo_settings_path,
    resolve_effective_settings, user_settings_path,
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
    if t == "balmer" {
        "Hydrogen Balmer"
    } else {
        "Default"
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

#[allow(clippy::too_many_arguments)]
pub fn render_settings_page(
    ws: &Workspace,
    td: &ThreadData,
    section: &str,
    scope: SettingsScope,
    flash: Option<&str>,
    err: Option<&str>,
    csrf_token: &str,
) -> String {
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

            // Theme radio group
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
                "{}{}{}",
                radio_opt("theme", "inherit", &inherit_theme_lbl, cur_theme.is_none()),
                radio_opt(
                    "theme",
                    "balmer",
                    "Hydrogen Balmer",
                    cur_theme.as_deref() == Some("balmer")
                ),
                radio_opt(
                    "theme",
                    "default",
                    "Default",
                    cur_theme.as_deref() == Some("default")
                ),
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
                    format!(
                        r#"<div class="settings-list-row">
  <code>{n}</code>
  <span class="muted"><code>{k}</code></span>
  <span class="muted" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap" title="{tgt}"><code>{tgt}</code></span>
  <span class="rr-status-inline {tone}"><span class="rr-dot {tone}"></span>{st}</span>
  <span>{rm_btn}</span>
</div>"#,
                        n = escape_html(&d.name),
                        k = d.kind_label,
                        tgt = escape_html(&d.target_summary),
                        tone = d.status_tone,
                        st = escape_html(&d.status_label),
                    )
                })
                .collect();

            let drv_target_file = match scope {
                SettingsScope::Global => "~/.config/autocrank/drivers.toml",
                SettingsScope::Repo => "drivers.toml (gitignored)",
            };

            format!(
                r#"<div class="settings-head">
  <div>
    <h1>This machine</h1>
    <p>{scope_desc}</p>
  </div>
  <div class="settings-scope-bar" aria-label="Settings scope">
    <a href="/settings?t={slug}&amp;section=local&amp;scope=global" class="{global_cls}">Global (~/.config)</a>
    <a href="/settings?t={slug}&amp;section=local&amp;scope=repo" class="{repo_cls}">This repo (.autocrank)</a>
  </div>
</div>

<form method="post" action="/settings/local">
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
</script>"#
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

<form method="post" action="/settings/workspace">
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

<form method="post" action="/settings/thread">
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
    if (!el || !navigator.clipboard) return;
    var orig = btn.textContent;
    navigator.clipboard.writeText(el.textContent || "").then(function () {{
      btn.textContent = "Copied";
      setTimeout(function () {{ btn.textContent = orig; }}, 1500);
    }}).catch(function () {{}});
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

    page_shell(
        ws,
        td,
        "settings",
        "Settings",
        AccessMode::LocalEdit,
        csrf_token,
        &body_inner,
    )
}
