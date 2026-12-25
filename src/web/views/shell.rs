use crate::markdown::escape_html;
use crate::workspace::{ThreadData, Workspace};
use std::collections::BTreeMap;

pub use crate::web::types::{AccessMode, PageChrome};

pub(super) fn thread_katex_macros(ws: &Workspace, thread_slug: &str) -> BTreeMap<String, String> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for (key, (cv, _, _)) in ws.effective_conventions(thread_slug) {
        if let Some((k, v)) = cv.effective_tex_macro(&key) {
            map.insert(k, v);
        }
    }
    map
}

fn katex_macros_map(ws: &Workspace, td: &ThreadData, active_tab: &str) -> BTreeMap<String, String> {
    if active_tab == "manuscript" {
        return crate::manuscript::workspace_katex_macros_map(ws, None);
    }
    thread_katex_macros(ws, &td.slug)
}

fn build_symbol_origin_entry(
    ws: &Workspace,
    thread_slug: &str,
    key: &str,
    cv: &crate::model::Convention,
    is_shared: bool,
) -> Option<(String, serde_json::Value)> {
    let (cmd, tex) = cv.effective_tex_macro(key)?;
    let origin = cv.origin.as_deref().unwrap_or("").trim();
    let expanded_tex = cv.normalized_expanded_tex().unwrap_or("");
    let def_trim = cv.definition.trim();
    if origin.is_empty() && def_trim.is_empty() && expanded_tex.is_empty() {
        return None;
    }
    let def_html = if def_trim.is_empty() {
        String::new()
    } else {
        crate::markdown::render_markdown_in_workspace(def_trim, ws, thread_slug)
    };
    Some((
        cmd,
        serde_json::json!({
            "key": key,
            "tex": tex,
            "expanded_tex": expanded_tex,
            "definition": def_trim,
            "definition_html": def_html,
            "origin": origin,
            "scope": if is_shared { "shared" } else { "thread" },
            "thread": thread_slug,
        }),
    ))
}

pub(super) fn thread_symbol_origins_map(
    ws: &Workspace,
    thread_slug: &str,
) -> BTreeMap<String, serde_json::Value> {
    let mut map = BTreeMap::new();
    for (key, (cv, is_shared, _)) in ws.effective_conventions(thread_slug) {
        if let Some((cmd, val)) = build_symbol_origin_entry(ws, thread_slug, &key, cv, is_shared) {
            map.insert(cmd, val);
        }
    }
    map
}

fn symbol_origins_map(
    ws: &Workspace,
    td: &ThreadData,
    active_tab: &str,
) -> BTreeMap<String, serde_json::Value> {
    if active_tab == "manuscript" {
        let mut map = BTreeMap::new();
        let mut shared_cmds = std::collections::BTreeSet::new();
        for (key, cv) in &ws.conventions.symbols {
            if let Some((cmd, _)) = cv.effective_tex_macro(key) {
                shared_cmds.insert(cmd);
            }
            if let Some((cmd, val)) = build_symbol_origin_entry(ws, &td.slug, key, cv, true) {
                map.insert(cmd, val);
            }
        }
        for (th, otd) in &ws.threads {
            for (key, cv) in &otd.conventions.symbols {
                if let Some((cmd, val)) = build_symbol_origin_entry(ws, th, key, cv, false)
                    && !shared_cmds.contains(&cmd)
                {
                    map.entry(cmd).or_insert(val);
                }
            }
        }
        return map;
    }
    thread_symbol_origins_map(ws, &td.slug)
}

fn build_ac_convention_entry(
    key: &str,
    cv: &crate::model::Convention,
    is_shared: bool,
) -> Option<serde_json::Value> {
    let tex_pair = cv.effective_tex_macro(key);
    let typst_pair = cv.effective_typst_macro(key);
    if tex_pair.is_none() && typst_pair.is_none() {
        return None;
    }
    let (tex_cmd, tex_exp) = tex_pair.unwrap_or_default();
    let (typst_name, typst_exp) = typst_pair.unwrap_or_default();
    let arity = if tex_exp.is_empty() {
        0
    } else {
        crate::tex_scan::detect_tex_macro_arity(&tex_exp)
    };
    Some(serde_json::json!({
        "key": key,
        "tex_cmd": tex_cmd,
        "tex": tex_exp,
        "typst_name": typst_name,
        "typst": typst_exp,
        "expanded_tex": cv.normalized_expanded_tex().unwrap_or(""),
        "expanded_typst": cv.expanded_typst.as_deref().map(str::trim).unwrap_or(""),
        "definition": cv.definition.trim(),
        "arity": arity,
        "scope": if is_shared { "shared" } else { "thread" },
    }))
}

pub(super) fn thread_ac_conventions(ws: &Workspace, thread_slug: &str) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    for (key, (cv, is_shared, _)) in ws.effective_conventions(thread_slug) {
        if let Some(entry) = build_ac_convention_entry(&key, cv, is_shared) {
            out.push(entry);
        }
    }
    out
}

fn ac_conventions_list(
    ws: &Workspace,
    td: &ThreadData,
    active_tab: &str,
) -> Vec<serde_json::Value> {
    if active_tab == "manuscript" {
        let mut by_key: BTreeMap<String, serde_json::Value> = BTreeMap::new();
        for (key, cv) in &ws.conventions.symbols {
            if let Some(val) = build_ac_convention_entry(key, cv, true) {
                by_key.insert(key.clone(), val);
            }
        }
        for otd in ws.threads.values() {
            for (key, cv) in &otd.conventions.symbols {
                if !by_key.contains_key(key)
                    && let Some(val) = build_ac_convention_entry(key, cv, false)
                {
                    by_key.insert(key.clone(), val);
                }
            }
        }
        return by_key.into_values().collect();
    }
    thread_ac_conventions(ws, &td.slug)
}

pub(super) fn inline_wordmark_svg() -> String {
    let raw = crate::web::assets::WORDMARK_SVG_STR;
    let without_defs = if let (Some(a), Some(b)) = (raw.find("<defs>"), raw.find("</defs>")) {
        format!("{}{}", &raw[..a], &raw[b + "</defs>".len()..])
    } else {
        raw.to_string()
    };
    without_defs
        .replacen(r#" role="img" aria-label="autocrank""#, "", 1)
        .replacen("<svg ", r#"<svg class="brand-logo" aria-hidden="true" "#, 1)
}

fn render_cooking_pan_svg(extra_cls: &str, clip_id: &str) -> String {
    let cls = if extra_cls.is_empty() {
        "swarm-icon cook-pan-svg".to_string()
    } else {
        format!("swarm-icon cook-pan-svg {extra_cls}")
    };
    format!(
        r##"<svg class="{cls}" data-cook-pan="1" viewBox="0 0 100 92" aria-hidden="true"><defs><clipPath id="{clip_id}" clipPathUnits="userSpaceOnUse"><path d="M-80 -120 L180 -120 L180 67 L65 67 A27.5 5.4 0 0 1 10 67 L-80 67 Z"/></clipPath></defs><line class="pan-burner" data-pan-burner="1" x1="23.7" y1="86.4" x2="51.3" y2="86.4" stroke-width="3.0" stroke-linecap="round" opacity="0.52"/><g data-pan-rig="1"><g class="pan-back"><path class="pan-body" fill-rule="evenodd" d="M62.5 67.6 C66 67.2 69 65.8 73 64.2 L92.2 56.8 C95.2 55.6 97.4 57.5 96.7 60.1 C96.1 62.3 93.9 63.1 91.5 63.8 L72.5 69.8 C68.5 71 65.5 72.4 62.0 73.2 Z M93.35 59.8 A1.65 1.65 0 1 0 90.05 59.8 A1.65 1.65 0 1 0 93.35 59.8 Z"/><ellipse class="pan-cavity" cx="37.5" cy="67" rx="27.5" ry="5.4"/><path class="pan-back-rim" d="M10.6 67 A26.9 5.2 0 0 1 64.4 67" fill="none" stroke-width="1.2"/></g><g clip-path="url(#{clip_id})"><g data-pan-local="1"><g data-pan-slot="0" transform="translate(23.4,64.4) scale(0.96) rotate(-7)"><path class="glyph-accent glyph-thin" d="M-5.6 -7.4 L-5.6 7.4 M-2.2 -7.4 L-2.2 7.4 M-5.6 -7.4 L1.4 -7.4 C4.8 -7.4 6.4 -5.5 6.4 -3.1 C6.4 -0.7 4.8 1.2 1.4 1.2 L-2.2 1.2 M-5.6 7.4 L-2.2 7.4" fill="none" stroke-linecap="round" stroke-linejoin="round"/></g><g data-pan-slot="1" transform="translate(37.5,65.2) scale(0.96) rotate(4)"><path class="glyph-ink" d="M-3.4 -6.4 C-1.0 -8.0 4.6 -7.6 5.2 -1.8 C5.6 3.4 3.2 7.4 -0.8 7.4 C-4.2 7.4 -5.8 5.0 -5.4 2.0 C-5.0 -0.8 -2.0 -2.2 1.0 -1.8 C3.4 -1.4 4.8 0.2 5.0 1.8" fill="none" stroke-linecap="round" stroke-linejoin="round"/></g><g data-pan-slot="2" transform="translate(51.6,64.4) scale(0.96) rotate(7)"><path class="glyph-accent" d="M-6.6 -4.6 C-5.2 -7.4 -2.8 -7.2 -1.4 -3.6 L1.4 3.6 C2.8 7.2 5.2 7.4 6.6 4.6 M5.2 -7.0 L-5.2 7.0" fill="none" stroke-linecap="round" stroke-linejoin="round"/></g></g><g data-pan-world="1"></g></g><g class="pan-front"><path class="pan-body" d="M10 67 C11.4 76.4 16.1 81.8 22.2 81.8 L52.8 81.8 C58.9 81.8 63.6 76.4 65 67 A27.5 5.4 0 0 1 10 67 Z"/><path class="pan-front-lip" d="M10.6 67 A26.9 5.2 0 0 0 64.4 67" fill="none" stroke-width="1.35" stroke-linecap="round"/></g></g></svg>"##,
    )
}

pub(super) fn render_fallback_head_and_body(
    eff: &crate::settings::EffectiveSettings,
    body_inner: &str,
) -> (String, String) {
    let custom = (eff.theme == "custom").then(|| eff.custom_theme.to_inline_css());
    let head = render_head_theme_and_css(
        eff.color_scheme.as_str(),
        custom.as_deref().unwrap_or(""),
        AccessMode::LocalEdit,
    );
    let body = crate::web::assets::stamp_versioned_app_js_tags(body_inner, AccessMode::LocalEdit);
    (head, body)
}

pub(super) fn render_head_theme_and_css(
    color_scheme: &str,
    custom_theme_style: &str,
    mode: AccessMode,
) -> String {
    let meta_cs = match color_scheme {
        "dark" => "dark",
        "light" => "light",
        _ => "light dark",
    };
    let css_url = crate::web::assets::app_css_url(mode);
    if custom_theme_style.is_empty() {
        format!(
            "<meta name=\"color-scheme\" content=\"{meta_cs}\" />\n  <link rel=\"stylesheet\" href=\"{css_url}\" />"
        )
    } else {
        format!(
            "<meta name=\"color-scheme\" content=\"{meta_cs}\" />\n  <link rel=\"stylesheet\" href=\"{css_url}\" />\n  {custom_theme_style}"
        )
    }
}

fn render_swarm_strip(
    mode: AccessMode,
    active_tab: &str,
    slug_esc: &str,
    summary: Option<&crate::web::types::SwarmStripSummary>,
) -> String {
    if mode.is_read_only() {
        return String::new();
    }
    let pan_svg = render_cooking_pan_svg("swarm-strip-icon", "cook-pan-clip-strip");
    let Some(info) = summary else {
        return format!(
            r##"<div id="swarm-strip" class="swarm-strip" role="status" aria-live="polite" hidden><div class="swarm-strip-left">{pan_svg}<span id="swarm-strip-title" class="swarm-strip-title"></span><span id="swarm-strip-meta" class="swarm-strip-meta tabular"></span></div><div class="swarm-strip-actions"><a id="swarm-strip-open" class="btn swarm-strip-btn" href="/t/{slug_esc}/graph" hidden>Open board</a><button type="button" id="swarm-strip-logs" class="btn swarm-strip-btn" aria-expanded="false" hidden>Open logs</button><button type="button" id="swarm-strip-cancel" class="btn-danger swarm-strip-btn" hidden>Cancel</button><button type="button" id="swarm-strip-refresh" class="btn swarm-strip-btn" hidden>Refresh board</button><button type="button" id="swarm-strip-dismiss" class="btn swarm-strip-btn" hidden>Dismiss</button></div></div>"##,
        );
    };
    let on_board = active_tab == "graph";
    let churn_cls = if info.churning { " is-churning" } else { "" };
    let open_hid = if on_board { " hidden" } else { "" };
    let logs_hid = if on_board { "" } else { " hidden" };
    let cancel_hid = if info.churning { "" } else { " hidden" };
    let refresh_hid = if info.churning || !on_board || info.tone == "muted" {
        " hidden"
    } else {
        ""
    };
    let dismiss_hid = if info.churning { " hidden" } else { "" };
    format!(
        r##"<div id="swarm-strip" class="swarm-strip tone-{tone}{churn_cls}" role="status" aria-live="polite"><div class="swarm-strip-left">{pan_svg}<span id="swarm-strip-title" class="swarm-strip-title">{title}</span><span id="swarm-strip-meta" class="swarm-strip-meta tabular">{meta}</span></div><div class="swarm-strip-actions"><a id="swarm-strip-open" class="btn swarm-strip-btn" href="/t/{slug_esc}/graph"{open_hid}>Open board</a><button type="button" id="swarm-strip-logs" class="btn swarm-strip-btn" aria-expanded="false"{logs_hid}>Open logs</button><button type="button" id="swarm-strip-cancel" class="btn-danger swarm-strip-btn"{cancel_hid}>Cancel</button><button type="button" id="swarm-strip-refresh" class="btn swarm-strip-btn"{refresh_hid}>Refresh board</button><button type="button" id="swarm-strip-dismiss" class="btn swarm-strip-btn"{dismiss_hid}>Dismiss</button></div></div>"##,
        tone = info.tone,
        title = escape_html(&info.title),
        meta = escape_html(&info.meta),
    )
}

pub fn render_empty_workspace_page(ws: &Workspace, csrf_token: &str, mode: AccessMode) -> String {
    let eff = crate::settings::load_effective_settings(ws);
    let eff_theme = escape_html(&eff.theme);
    let eff_scheme = eff.color_scheme.as_str();
    let proj = escape_html(&ws.config.name);
    let wordmark_svg = inline_wordmark_svg();
    let create_form = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<form method="post" action="/threads/new" class="form-stack" data-no-dirty="1" style="margin-top:16px;max-width:440px">
      <input type="hidden" name="csrf" value="{csrf}" />
      <label>First thread title
        <input type="text" name="title" placeholder="e.g. Main proof" required />
      </label>
      <div style="display:flex;gap:8px;align-items:flex-end">
        <label style="flex:1">Verification mode
          <select name="mode">
            <option value="informal" selected>informal</option>
            <option value="hybrid">hybrid</option>
            <option value="formal">formal</option>
          </select>
        </label>
        <button type="submit" class="primary">Create thread</button>
      </div>
    </form>"#,
            csrf = escape_html(csrf_token)
        )
    };
    let body_inner = format!(
        r#"<main class="center-pane" style="padding:36px 28px">
  <div class="prose" style="margin:0 auto;max-width:64ch">
    <h1 style="margin:0 0 8px">{proj}</h1>
    <p class="muted">No threads exist in this workspace yet. Create your first thread below or run <code>autocrank new-thread "&lt;title&gt;" --slug &lt;slug&gt;</code> from your terminal.</p>
    {create_form}
  </div>
</main>"#
    );
    let sync_link = if mode.is_read_only() {
        ""
    } else {
        r#"<a href="/sync" class="sync-nav-link">Sync</a>"#
    };
    let (head_css, stamped_body) = render_fallback_head_and_body(&eff, &body_inner);
    format!(
        r#"<!DOCTYPE html>
<html lang="en" data-theme="{eff_theme}" data-color-scheme="{eff_scheme}">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>{proj} &middot; autocrank</title>
  <link rel="icon" type="image/svg+xml" href="/favicon.svg" />
  {head_css}
</head>
<body>
  <div class="app-frame">
    <header class="topbar">
      <div class="topbar-left">
        <a href="/" class="brand" aria-label="autocrank">{wordmark_svg}</a>
        <span class="vsep"></span>
        <span class="small muted">{proj}</span>
      </div>
      <div class="topbar-right small muted tabular">
        {sync_link}
      </div>
    </header>
    {stamped_body}
  </div>
</body>
</html>"#
    )
}

pub fn page_shell(
    ws: &Workspace,
    active_thread: &ThreadData,
    active_tab: &str,
    title: &str,
    chrome: PageChrome<'_>,
    body_inner: &str,
) -> String {
    let mode = chrome.mode;
    let csrf_token = chrome.csrf_token;
    let thread_opts = super::thread_nav::render_grouped_thread_options(ws, &active_thread.slug);

    let slug_esc = escape_html(&active_thread.slug);
    let new_thread_pop = super::thread_nav::render_new_thread_popover(ws, mode, csrf_token);
    let sync_nav = if mode.is_read_only() {
        String::new()
    } else {
        let sync_dot = match chrome.sync_indicator {
            crate::sync::SyncNavIndicator::Conflict => {
                r#"<span class="sync-nav-dot err" title="Sync paused with conflict" aria-label="Sync conflict"></span>"#
                    .to_string()
            }
            crate::sync::SyncNavIndicator::Behind(n) => format!(
                r#"<span class="sync-nav-dot warn" title="{n} incoming commit(s) from origin" aria-label="{n} incoming commits"></span>"#
            ),
            crate::sync::SyncNavIndicator::Clean => String::new(),
        };
        format!(
            r#"<a href="/sync?t={slug_esc}" class="{scls} sync-nav-link"{scur}>Sync{sync_dot}</a>"#,
            scls = if active_tab == "sync" { "active" } else { "" },
            scur = if active_tab == "sync" {
                r#" aria-current="page""#
            } else {
                ""
            },
        )
    };
    let board_href = escape_html(&crate::web::urls::thread_board_url(&active_thread.slug));
    let ledger_href = escape_html(&crate::web::urls::thread_ledger_url(
        &active_thread.slug,
        None,
    ));
    let lib_href = if mode.is_static_export() {
        "/library".to_string()
    } else {
        format!("/library?t={slug_esc}")
    };
    let ms_href = escape_html(&crate::web::urls::manuscript_url(
        None,
        (!mode.is_static_export()).then_some(active_thread.slug.as_str()),
    ));

    let ro_strip = match mode {
        AccessMode::StaticExport { .. } => {
            r#"<div class="ro-strip">Static offline bundle exported from autocrank.</div>"#
        }
        AccessMode::ReadOnly => {
            r#"<div class="ro-strip">Read-only view. Editing and automated runs are disabled.</div>"#
        }
        AccessMode::LocalEdit => "",
    };

    let live_sync_enabled =
        !mode.is_static_export() && active_tab != "sync" && active_tab != "settings";
    let settings_js_url =
        (!mode.is_read_only()).then(|| crate::web::assets::app_js_url("settings.js", mode));
    let sym_origins = symbol_origins_map(ws, active_thread, active_tab);
    let has_expandable = !matches!(active_tab, "stats" | "settings")
        && sym_origins.values().any(|v| {
            v.get("expanded_tex")
                .and_then(|s| s.as_str())
                .is_some_and(|s| !s.is_empty())
        });
    let notation_toggle_html = if has_expandable {
        r#"<button type="button" id="ac-notation-toggle" class="btn-topbar-notation" data-ac-notation-toggle="1" aria-pressed="false" title="Toggle compact or expanded math notation (Shift+E)"><span class="notation-glyph" aria-hidden="true">&harr;</span><span class="notation-prefix">Notation: </span><span class="notation-label">Compact</span></button><span class="vsep"></span>"#
    } else {
        ""
    };
    let shell_cfg_json = crate::web::types::json_for_script(&serde_json::json!({
        "macros": katex_macros_map(ws, active_thread, active_tab),
        "symbolOrigins": sym_origins,
        "acConventions": ac_conventions_list(ws, active_thread, active_tab),
        "activeThread": active_thread.slug,
        "csrf": csrf_token,
        "liveSync": live_sync_enabled,
        "swarmPoll": !mode.is_read_only(),
        "settingsJsUrl": settings_js_url,
    }));
    let (katex_css_tag, vendor_tags, cook_pan_tag) =
        crate::web::assets::shell_head_assets(mode, active_tab);
    let (initial_theme, custom_theme_style, color_scheme, editor_default, preview_width) =
        if mode.is_read_only() {
            let th = crate::settings::normalize_theme(ws.config.theme.as_deref())
                .unwrap_or_else(|| "default".to_string());
            (th, String::new(), "system", "auto", "wide")
        } else {
            let eff = crate::settings::load_effective_settings(ws);
            let style = if eff.theme == "custom" {
                eff.custom_theme.to_inline_css()
            } else {
                String::new()
            };
            (
                eff.theme,
                style,
                eff.color_scheme.as_str(),
                eff.editor_default.as_str(),
                eff.preview_width.as_str(),
            )
        };
    let wordmark_svg = inline_wordmark_svg();
    let stats_nav = if mode.is_read_only() {
        String::new()
    } else {
        let st_cls = if active_tab == "stats" { "active" } else { "" };
        let st_cur = if active_tab == "stats" {
            r#" aria-current="page""#
        } else {
            ""
        };
        format!(
            r#"<a href="/stats?t={slug_esc}" class="settings-nav-link {st_cls}"{st_cur} title="Stats" aria-label="Stats"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><line x1="18" y1="20" x2="18" y2="10"></line><line x1="12" y1="20" x2="12" y2="4"></line><line x1="6" y1="20" x2="6" y2="14"></line></svg><span class="settings-nav-label">Stats</span></a>"#
        )
    };
    let settings_nav = if mode.is_read_only() {
        String::new()
    } else {
        let set_cls = if active_tab == "settings" {
            "active"
        } else {
            ""
        };
        let set_cur = if active_tab == "settings" {
            r#" aria-current="page""#
        } else {
            ""
        };
        let set_trigger = if active_tab == "settings" {
            ""
        } else {
            r#" data-settings-trigger="1""#
        };
        format!(
            r#"<a href="/settings?t={slug_esc}" class="settings-nav-link {set_cls}"{set_cur}{set_trigger} title="Settings" aria-label="Settings"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="3"></circle><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"></path></svg><span class="settings-nav-label">Settings</span></a>"#
        )
    };
    let head_color_css = render_head_theme_and_css(color_scheme, &custom_theme_style, mode);
    let boot_js_url = crate::web::assets::app_js_url("boot.js", mode);
    let appearance_js_url = crate::web::assets::app_js_url("appearance.js", mode);
    let dom_js_url = crate::web::assets::app_js_url("dom.js", mode);
    let comm_diagram_js_url = crate::web::assets::app_js_url("comm-diagram.js", mode);
    let core_js_url = crate::web::assets::app_js_url("core.js", mode);
    let nav_js_url = crate::web::assets::app_js_url("nav.js", mode);
    let stamped_body = crate::web::assets::stamp_versioned_app_js_tags(body_inner, mode);

    format!(
        r#"<!DOCTYPE html>
<html lang="en" data-theme="{initial_theme}" data-color-scheme="{color_scheme}" data-editor-default="{editor_default}" data-preview-width="{preview_width}">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>{title} &middot; autocrank</title>
  <link rel="icon" type="image/svg+xml" href="/favicon.svg" />
  <link rel="icon" type="image/png" sizes="32x32" href="/assets/favicon-32.png" />
  <link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png" />{katex_css_tag}
  {head_color_css}
  <script src="{boot_js_url}"></script>
  <script type="application/json" id="autocrank-shell-config">{shell_cfg_json}</script>{vendor_tags}
  <script src="{appearance_js_url}" defer></script>
  <script src="{dom_js_url}" defer></script>
  <script src="{comm_diagram_js_url}" defer></script>
  <script src="{core_js_url}" defer></script>
  <script src="{nav_js_url}" defer></script>{cook_pan_tag}
</head>
<body{static_attr}>
  <div class="app-frame">
    <header class="topbar">
      <div class="topbar-left">
        <a href="/t/{slug_esc}/graph" class="brand" aria-label="autocrank">{wordmark_svg}</a>
        <span class="vsep"></span>
        <select aria-label="Select thread" data-active-tab="{active_tab_esc}" data-static-prefix="" data-switch-thread="1">
          {thread_opts}
        </select>
        {new_thread_pop}
        <nav class="nav" aria-label="Main navigation">
          {lab_nav}
          <a href="{board_href}" data-nav="board" class="{gr_cls}"{gr_cur}{board_tip}>Board{board_dot}</a>
          <a href="{ledger_href}" class="{led_cls}"{led_cur}>Conventions</a>
          <a href="{lib_href}" class="{lib_cls}"{lib_cur}>Library</a>
          <a href="{ms_href}" class="{ms_cls}"{ms_cur}>Manuscript</a>
          {sync_nav}
        </nav>
      </div>
      <div class="topbar-right small muted tabular">
        {notation_toggle_html}
        <span class="topbar-meta"><span>{tmode}</span><span>&middot;</span><span>{mode_label}</span></span>
        {stats_nav}
        {settings_nav}
      </div>
    </header>
    {ro_strip}
    {swarm_strip}
    {sync_banner}
    {stamped_body}
  </div>
  {global_dialogs}
</body>
</html>"#,
        title = escape_html(title),
        shell_cfg_json = shell_cfg_json,
        cook_pan_tag = cook_pan_tag,
        static_attr = if mode.is_static_export() {
            r#" data-static-export="1""#
        } else {
            ""
        },
        slug_esc = slug_esc,
        active_tab_esc = escape_html(active_tab),
        thread_opts = thread_opts,
        lab_nav = if mode.static_omits_notes() {
            String::new()
        } else {
            let lab_cls = if active_tab == "lab" { "active" } else { "" };
            let lab_cur = if active_tab == "lab" {
                r#" aria-current="page""#
            } else {
                ""
            };
            format!(r#"<a href="/t/{slug_esc}/notes" class="{lab_cls}"{lab_cur}>Lab</a>"#)
        },
        gr_cls = if active_tab == "graph" { "active" } else { "" },
        board_tip = chrome
            .board_attention
            .as_deref()
            .map(|s| format!(r#" title="{}""#, escape_html(s)))
            .unwrap_or_default(),
        board_dot = if chrome.board_attention.is_some() {
            r#"<span class="nav-dot warn" aria-hidden="true"></span>"#
        } else {
            ""
        },
        gr_cur = if active_tab == "graph" {
            r#" aria-current="page""#
        } else {
            ""
        },
        led_cls = if active_tab == "ledger" { "active" } else { "" },
        led_cur = if active_tab == "ledger" {
            r#" aria-current="page""#
        } else {
            ""
        },
        lib_cls = if active_tab == "library" {
            "active"
        } else {
            ""
        },
        lib_cur = if active_tab == "library" {
            r#" aria-current="page""#
        } else {
            ""
        },
        ms_href = ms_href,
        ms_cls = if active_tab == "manuscript" {
            "active"
        } else {
            ""
        },
        ms_cur = if active_tab == "manuscript" {
            r#" aria-current="page""#
        } else {
            ""
        },
        sync_nav = sync_nav,
        new_thread_pop = new_thread_pop,
        tmode = active_thread.config.mode,
        swarm_strip = render_swarm_strip(mode, active_tab, &slug_esc, chrome.swarm_strip.as_ref()),
        sync_banner = if mode.is_static_export() || active_tab == "sync" || active_tab == "settings"
        {
            ""
        } else {
            r#"<div id="sync-banner" class="sync-banner">
      <span>Workspace changed on disk while editing.</span>
      <button type="button" data-reload-page="1">Reload</button>
    </div>"#
        },
        mode_label = match mode {
            AccessMode::StaticExport { .. } => "static bundle",
            AccessMode::ReadOnly => "read-only",
            AccessMode::LocalEdit => "local",
        },
        ro_strip = ro_strip,
        stamped_body = stamped_body,
        global_dialogs = match mode {
            AccessMode::StaticExport { .. } => "",
            AccessMode::ReadOnly => {
                r#"<dialog id="card-modal" class="card-modal" data-no-dirty="1" aria-labelledby="card-modal-title"><div class="cm-mount"></div><div id="cm-toast" class="cm-toast" role="status" aria-live="polite"></div></dialog>"#
            }
            AccessMode::LocalEdit => {
                r#"<dialog id="settings-dialog" class="settings-dialog" data-no-dirty="1" aria-label="Settings"></dialog>
  <dialog id="card-modal" class="card-modal" data-no-dirty="1" aria-labelledby="card-modal-title"><div class="cm-mount"></div><div id="cm-chip-picker" class="cm-chip-picker" hidden><input type="text" id="cm-chip-picker-inp" class="cm-chip-picker-inp" placeholder="Filter or type slug..." /><div id="cm-chip-picker-list" class="cm-chip-picker-list"></div></div><div id="cm-toast" class="cm-toast" role="status" aria-live="polite"></div></dialog>"#
            }
        },
    )
}
