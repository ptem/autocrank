use super::ui::{card_kind_code, render_priority_badge, render_status_chip};
use crate::frontier::{FrontierItem, compute_next_frontier};
use crate::markdown::escape_html;
use crate::merkle::{CardKey, WorkspaceEvaluation};
use crate::model::*;
use crate::workspace::{ThreadData, Workspace};
use std::cell::RefCell;
use std::collections::BTreeMap;

pub use crate::web::types::{AccessMode, PageChrome};

pub(crate) type StaticRailRow = (String, String, String);

/// Shared left-rail render cache reused across multi-card renders (e.g. `autocrank export`)
/// so direct-use counts, per-thread frontiers, and static left-rail rows are built once.
pub(crate) struct LeftRailRenderCache {
    pub(crate) direct_uses: BTreeMap<CardKey, usize>,
    frontier_by_thread: RefCell<BTreeMap<String, Vec<FrontierItem>>>,
    /// Pre-rendered static-export left-rail card HTML split around the `" active"` class insertion point.
    pub(crate) static_rail_rows: RefCell<BTreeMap<String, Vec<StaticRailRow>>>,
}

impl LeftRailRenderCache {
    pub(crate) fn new(ws: &Workspace) -> Self {
        Self {
            direct_uses: crate::graph::precompute_direct_uses(ws),
            frontier_by_thread: RefCell::new(BTreeMap::new()),
            static_rail_rows: RefCell::new(BTreeMap::new()),
        }
    }

    pub(crate) fn frontier_for(
        &self,
        ws: &Workspace,
        ws_eval: &WorkspaceEvaluation,
        thread_slug: &str,
    ) -> Vec<FrontierItem> {
        let mut map = self.frontier_by_thread.borrow_mut();
        map.entry(thread_slug.to_string())
            .or_insert_with(|| compute_next_frontier(ws, ws_eval, Some(thread_slug)))
            .clone()
    }
}

pub(super) fn thread_katex_macros(ws: &Workspace, thread_slug: &str) -> BTreeMap<String, String> {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for (cv, _, _) in ws.effective_conventions(thread_slug).values() {
        if let Some((ref k, ref v)) = cv.katex_macro {
            map.insert(k.clone(), v.clone());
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
    <p class="muted">No threads exist in this workspace yet. Create your first thread below or run <code>autocrank new-thread &lt;slug&gt;</code> from your terminal.</p>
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
  <title>{proj} — autocrank</title>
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
            r#"<div class="ro-strip">Read-only mode active. Mutating routes and automated worker controls are disabled at the server router.</div>"#
        }
        AccessMode::LocalEdit => "",
    };

    let hx_headers = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#" hx-headers='{{"X-Autocrank-Csrf":"{}"}}'"#,
            escape_html(csrf_token)
        )
    };

    let live_sync_enabled =
        !mode.is_static_export() && active_tab != "sync" && active_tab != "settings";
    let settings_js_url =
        (!mode.is_read_only()).then(|| crate::web::assets::app_js_url("settings.js", mode));
    let shell_cfg_json = crate::web::types::json_for_script(&serde_json::json!({
        "macros": katex_macros_map(ws, active_thread, active_tab),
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
    let core_js_url = crate::web::assets::app_js_url("core.js", mode);
    let nav_js_url = crate::web::assets::app_js_url("nav.js", mode);
    let stamped_body = crate::web::assets::stamp_versioned_app_js_tags(body_inner, mode);

    format!(
        r#"<!DOCTYPE html>
<html lang="en" data-theme="{initial_theme}" data-color-scheme="{color_scheme}" data-editor-default="{editor_default}" data-preview-width="{preview_width}">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>{title} — autocrank</title>
  <link rel="icon" type="image/svg+xml" href="/favicon.svg" />
  <link rel="icon" type="image/png" sizes="32x32" href="/assets/favicon-32.png" />
  <link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png" />{katex_css_tag}
  {head_color_css}
  <script src="{boot_js_url}"></script>
  <script type="application/json" id="autocrank-shell-config">{shell_cfg_json}</script>{vendor_tags}
  <script src="{appearance_js_url}" defer></script>
  <script src="{dom_js_url}" defer></script>
  <script src="{core_js_url}" defer></script>
  <script src="{nav_js_url}" defer></script>{cook_pan_tag}
</head>
<body{hx_headers}{static_attr}>
  <div class="app-frame">
    <header class="topbar">
      <div class="topbar-left">
        <a href="/t/{slug_esc}" class="brand" aria-label="autocrank">{wordmark_svg}</a>
        <span class="vsep"></span>
        <select aria-label="Select thread" data-active-tab="{active_tab_esc}" data-static-prefix="" onchange="window.Autocrank.switchThread(this)">
          {thread_opts}
        </select>
        {new_thread_pop}
        <nav class="nav" aria-label="Main navigation">
          {lab_nav}
          <a href="{board_href}" data-nav="board" class="{gr_cls}"{gr_cur}>Board</a>
          <a href="{ledger_href}" class="{led_cls}"{led_cur}>Conventions</a>
          <a href="{lib_href}" class="{lib_cls}"{lib_cur}>Library</a>
          <a href="{ms_href}" class="{ms_cls}"{ms_cur}>Manuscript</a>
          {sync_nav}
        </nav>
      </div>
      <div class="topbar-right small muted tabular">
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
  {unlink_dialog}
</body>
</html>"#,
        title = escape_html(title),
        shell_cfg_json = shell_cfg_json,
        cook_pan_tag = cook_pan_tag,
        hx_headers = hx_headers,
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
        gr_cls = if matches!(active_tab, "graph" | "workbench") {
            "active"
        } else {
            ""
        },
        gr_cur = if matches!(active_tab, "graph" | "workbench") {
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
      <button type="button" onclick="reloadPreservingScroll()">Reload</button>
    </div>"#
        },
        mode_label = match mode {
            AccessMode::StaticExport { .. } => "static bundle",
            AccessMode::ReadOnly => "read-only",
            AccessMode::LocalEdit => "local",
        },
        ro_strip = ro_strip,
        stamped_body = stamped_body,
        unlink_dialog = match mode {
            AccessMode::StaticExport { .. } => "",
            AccessMode::ReadOnly => {
                r#"<dialog id="card-modal" class="card-modal" data-no-dirty="1" aria-labelledby="card-modal-title"></dialog>"#
            }
            AccessMode::LocalEdit => {
                r#"<dialog id="unlink-dialog" class="confirm-dialog" aria-labelledby="unlink-dialog-title">
    <h2 id="unlink-dialog-title">Unlink item?</h2>
    <p id="unlink-dialog-body"></p>
    <div class="confirm-dialog-actions">
      <button type="button" id="unlink-cancel">Cancel</button>
      <button type="button" id="unlink-confirm" class="btn-danger">Remove</button>
    </div>
  </dialog>
  <dialog id="settings-dialog" class="settings-dialog" data-no-dirty="1" aria-label="Settings"></dialog>
  <dialog id="card-modal" class="card-modal" data-no-dirty="1" aria-labelledby="card-modal-title"></dialog>"#
            }
        },
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal left-rail card row split renderer"
)]
fn render_left_rail_claim_rows(
    td: &ThreadData,
    eval: &crate::merkle::ThreadEvaluation,
    ordered_ids: &[(String, Option<usize>)],
    frontier_rank_map: &BTreeMap<String, usize>,
    frontier_prio_map: &BTreeMap<String, CardPriority>,
    direct_uses_map: &BTreeMap<crate::merkle::CardKey, usize>,
    slug: &str,
    filter: &str,
    inact_q: &str,
    mode: AccessMode,
) -> Vec<(String, String, String)> {
    ordered_ids
        .iter()
        .filter_map(|(id, explicit_rank)| {
            let doc = td.claims.get(id)?;
            let st = &eval.states[id];
            let claim_href = if mode.is_static_export() {
                format!("/t/{slug}/c/{cid}", cid = escape_html(id))
            } else {
                format!(
                    "/t/{slug}/c/{cid}?filter={f}{inact_q}",
                    cid = escape_html(id),
                    f = escape_html(filter)
                )
            };
            let rank_tag = explicit_rank
                .or_else(|| frontier_rank_map.get(id).copied())
                .map(|r| format!(r#"<span class="rail-frontier-rank">#{r}</span>"#))
                .unwrap_or_default();
            let kind_lbl = card_kind_code(doc.frontmatter.kind);
            let eff_prio = frontier_prio_map
                .get(id)
                .copied()
                .unwrap_or(doc.frontmatter.priority);
            let prio_tag =
                render_priority_badge(doc.frontmatter.priority, eff_prio, "Low frontier priority");
            let lock_tag = if st.statement_lock_broken {
                r#"<span class="c-lock is-err" title="Statement lock broken" aria-label="Statement lock broken">&#x1F513;</span>"#
            } else if st.statement_locked {
                r#"<span class="c-lock" title="Statement locked" aria-label="Statement locked">&#x1F512;</span>"#
            } else {
                ""
            };
            let glyph = crate::graph::card_status_glyph(st);
            let blocker_ct = crate::graph::card_blockers_bounded(st, td.evidence.get(id), 0).1;
            let direct_uses = direct_uses_map
                .get(&crate::merkle::CardKey::new(&td.slug, id))
                .copied()
                .unwrap_or(0);
            let (foot_left, foot_right, foot_left_err, foot_right_tone) =
                crate::graph::card_slot_telemetry(
                    td,
                    doc,
                    st,
                    td.evidence.get(id),
                    direct_uses,
                    blocker_ct,
                );
            let status_html =
                render_status_chip(glyph.tone, glyph.quiet_code, glyph.human_verified);
            let card_key_esc = escape_html(&format!("{}/{id}", td.slug));
            let fl_cls = if foot_left_err { "t-err" } else { "t-sub" };
            let fl_err_flag = if foot_left_err { "1" } else { "0" };
            let prefix = format!(
                r#"<a href="{claim_href}" class="scard ws-card st-{st_tone}"#,
                st_tone = glyph.tone
            );
            let suffix = format!(
                r#"" data-card-key="{card_key_esc}" data-static-tone="st-{st_tone}" data-foot-left="{fl_esc}" data-foot-left-err="{fl_err_flag}" data-foot-right="{fr_esc}" data-foot-right-tone="{fr_tone}" title="{title_esc} — {state_lbl}">
  <div class="top-sweep" aria-hidden="true"></div>
  <div class="slot-top">
    <span class="slot-top-left"><span class="c-kind">{kind_lbl}</span>{rank_tag}{prio_tag}{lock_tag}</span>
    <span class="slot-status-wrap">{status_html}</span>
  </div>
  <div class="slot-title-2">{title_esc}</div>
  <div class="slot-foot">
    <span class="slot-foot-left mono {fl_cls}">{fl_esc}</span>
    <span class="slot-foot-right mono {fr_tone}">{fr_esc}</span>
  </div>
</a>"#,
                st_tone = glyph.tone,
                fl_esc = escape_html(&foot_left),
                fr_esc = escape_html(&foot_right),
                fr_tone = foot_right_tone,
                title_esc = escape_html(&doc.frontmatter.title),
                state_lbl = escape_html(&st.label),
            );
            Some((id.clone(), prefix, suffix))
        })
        .collect()
}

fn assemble_left_rail_claim_rows(
    rows: &[(String, String, String)],
    active_claim: Option<&str>,
) -> String {
    if rows.is_empty() {
        return r#"<div class="small muted" style="padding:6px 4px">No matching cards.</div>"#
            .into();
    }
    let cap: usize = rows.iter().map(|(_, p, s)| p.len() + s.len() + 8).sum();
    let mut buf = String::with_capacity(cap);
    for (id, prefix, suffix) in rows {
        buf.push_str(prefix);
        if active_claim == Some(id.as_str()) {
            buf.push_str(" active");
        }
        buf.push_str(suffix);
    }
    buf
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal left-rail dead-end collapsible section renderer"
)]
fn render_left_rail_dead_section(
    td: &ThreadData,
    eval: &crate::merkle::ThreadEvaluation,
    dead_ids: &[&String],
    active_claim: Option<&str>,
    slug: &str,
    filter: &str,
    inact_q: &str,
    mode: AccessMode,
) -> String {
    if dead_ids.is_empty() {
        return String::new();
    }
    let active_is_dead = active_claim.is_some_and(|ac| dead_ids.iter().any(|id| id.as_str() == ac));
    let open_attr = if active_is_dead { " open" } else { "" };
    let mut dead_items = String::new();
    for id in dead_ids {
        let Some(doc) = td.claims.get(*id) else {
            continue;
        };
        let st = &eval.states[*id];
        let is_act = active_claim == Some(id.as_str());
        let act_cls = if is_act { " active" } else { "" };
        let dead_href = if mode.is_static_export() {
            format!("/t/{slug}/c/{cid}", cid = escape_html(id))
        } else {
            format!(
                "/t/{slug}/c/{cid}?filter={f}{inact_q}",
                cid = escape_html(id),
                f = escape_html(filter)
            )
        };
        let card_key_esc = escape_html(&format!("{}/{id}", td.slug));
        let glyph = crate::graph::card_status_glyph(st);
        let cx_chip = if !glyph.quiet_code.is_empty() {
            format!(
                r#"<span class="mono t-mute dead-cx-tag">{}</span>"#,
                escape_html(glyph.quiet_code)
            )
        } else {
            String::new()
        };
        let rel_hint = if !doc.frontmatter.targets.is_empty() {
            let first = &doc.frontmatter.targets[0];
            if doc.frontmatter.targets.len() > 1 {
                format!("× {first} +{}", doc.frontmatter.targets.len() - 1)
            } else {
                format!("× {first}")
            }
        } else if !doc.frontmatter.deps.is_empty() {
            let first = &doc.frontmatter.deps[0];
            if doc.frontmatter.deps.len() > 1 {
                format!("↘ {first} +{}", doc.frontmatter.deps.len() - 1)
            } else {
                format!("↘ {first}")
            }
        } else {
            "thread-wide".to_string()
        };
        dead_items.push_str(&format!(
            r#"<a href="{dead_href}" class="scard scard-dead st-mute{act_cls}" data-card-key="{card_key_esc}" data-static-tone="st-mute" title="{title_esc} — {state_lbl}">
  <div class="slot-top">
    <span class="slot-top-left"><span class="c-kind is-dead">DEAD</span>{cx_chip}</span>
    <span class="mono t-sub dead-rel-hint">{rel_esc}</span>
  </div>
  <div class="slot-title-2">{title_esc}</div>
</a>"#,
            rel_esc = escape_html(&rel_hint),
            title_esc = escape_html(&doc.frontmatter.title),
            state_lbl = escape_html(&st.label),
        ));
    }
    format!(
        r#"<div class="rail-section wb-dead-section">
    <details class="wb-dead-details"{open_attr}>
      <summary class="rail-head wb-dead-summary">
        <span>Dead ends ({n})</span>
        <span class="wb-dead-chev" aria-hidden="true">&#x25B8;</span>
      </summary>
      <div class="rail-list wb-dead-list">{dead_items}</div>
    </details>
  </div>"#,
        n = dead_ids.len(),
    )
}

/// Shared left rail: filterable claims list + notes/scratch list, always visible in 16:9 Workbench.
pub(super) struct LeftRailReq<'a> {
    pub ws: &'a Workspace,
    pub td: &'a ThreadData,
    pub ws_eval: &'a WorkspaceEvaluation,
    pub active_claim: Option<&'a str>,
    pub active_note: Option<&'a str>,
    pub filter: &'a str,
    pub show_inactive: bool,
    pub mode: AccessMode,
    pub csrf_token: &'a str,
    pub render_cache: Option<&'a LeftRailRenderCache>,
}

pub(super) fn render_left_rail(req: LeftRailReq<'_>) -> String {
    let LeftRailReq {
        ws,
        td,
        ws_eval,
        active_claim,
        active_note,
        filter,
        show_inactive,
        mode,
        csrf_token,
        render_cache,
    } = req;
    let eval = &ws_eval.threads[&td.slug];
    let slug = escape_html(&td.slug);
    let inact_q = if show_inactive { "&inactive=1" } else { "" };
    let frontier_items = match render_cache {
        Some(rc) => rc.frontier_for(ws, ws_eval, &td.slug),
        None => compute_next_frontier(ws, ws_eval, Some(&td.slug)),
    };

    let ordered_ids: Vec<(String, Option<usize>)> = if filter == "frontier" {
        frontier_items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                let doc = td.claims.get(&item.card)?;
                if doc.frontmatter.kind == CardKind::DeadEnd
                    || (!show_inactive && doc.frontmatter.lifecycle != Lifecycle::Active)
                {
                    return None;
                }
                Some((item.card.clone(), Some(idx + 1)))
            })
            .collect()
    } else {
        td.claims
            .iter()
            .filter_map(|(id, doc)| {
                if doc.frontmatter.kind == CardKind::DeadEnd
                    || (!show_inactive && doc.frontmatter.lifecycle != Lifecycle::Active)
                {
                    return None;
                }
                let st = &eval.states[id];
                let keep = match filter {
                    "attention" => matches!(
                        st.state,
                        EpistemicState::Untested
                            | EpistemicState::NeedsReferee
                            | EpistemicState::RefereeGap
                            | EpistemicState::RefereeAbstain
                            | EpistemicState::Stale
                            | EpistemicState::Falsified
                    ),
                    "verified" => st.is_clean_green,
                    "signoff" | "stale" => {
                        st.direct_human_signoff_count() > 0
                            || st.has_direct_suspect_taint()
                            || st.state == EpistemicState::RefereeAbstain
                    }
                    _ => true,
                };
                keep.then(|| (id.clone(), None))
            })
            .collect()
    };

    let dead_ids: Vec<&String> = td
        .claims
        .iter()
        .filter_map(|(id, doc)| {
            if doc.frontmatter.kind != CardKind::DeadEnd {
                return None;
            }
            if !show_inactive && doc.frontmatter.lifecycle != Lifecycle::Active {
                return None;
            }
            Some(id)
        })
        .collect();

    // Precompute frontier rank and effective priority maps so All view matches Frontier steering
    let frontier_rank_map: BTreeMap<String, usize> = frontier_items
        .iter()
        .enumerate()
        .map(|(i, item)| (item.card.clone(), i + 1))
        .collect();
    let frontier_prio_map: BTreeMap<String, CardPriority> = frontier_items
        .iter()
        .map(|item| (item.card.clone(), item.priority))
        .collect();

    let local_direct_uses;
    let direct_uses_map = match render_cache {
        Some(rc) => &rc.direct_uses,
        None => {
            local_direct_uses = crate::graph::precompute_direct_uses(ws);
            &local_direct_uses
        }
    };
    let claim_items = if let Some(rc) = render_cache
        && mode.is_static_export()
        && filter == "all"
        && !show_inactive
    {
        let mut cache_map = rc.static_rail_rows.borrow_mut();
        let rows = cache_map.entry(td.slug.clone()).or_insert_with(|| {
            render_left_rail_claim_rows(
                td,
                eval,
                &ordered_ids,
                &frontier_rank_map,
                &frontier_prio_map,
                direct_uses_map,
                &slug,
                filter,
                inact_q,
                mode,
            )
        });
        assemble_left_rail_claim_rows(rows, active_claim)
    } else {
        let rows = render_left_rail_claim_rows(
            td,
            eval,
            &ordered_ids,
            &frontier_rank_map,
            &frontier_prio_map,
            direct_uses_map,
            &slug,
            filter,
            inact_q,
            mode,
        );
        assemble_left_rail_claim_rows(&rows, active_claim)
    };

    let new_claim_form = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<form method="post" action="/t/{slug}/cards/new" class="quick-add" data-no-dirty="1">
  <input type="hidden" name="csrf" value="{csrf}" />
  <select name="kind" class="kind-sel" aria-label="Card kind" title="Card kind">
    <option value="claim">claim</option>
    <option value="definition">def</option>
    <option value="example">ex</option>
    <option value="dead_end">dead</option>
  </select>
  <input type="text" name="title" placeholder="New card title..." required />
  <button type="submit">+</button>
</form>"#,
            csrf = escape_html(csrf_token)
        )
    };

    let dead_section_html = render_left_rail_dead_section(
        td,
        eval,
        &dead_ids,
        active_claim,
        &slug,
        filter,
        inact_q,
        mode,
    );

    let visible_notes: Vec<_> = td
        .notes
        .iter()
        .filter(|n| !mode.static_omits_notes() || n.is_manuscript())
        .collect();
    let mut note_items = String::new();
    for n in &visible_notes {
        let is_act = active_note == Some(n.slug.as_str());
        let act_cls = if is_act { " active" } else { "" };
        note_items.push_str(&format!(
            r#"<a href="/t/{slug}/notes?file={fq}" class="rail-item{act_cls}">
  <div class="rail-item-title">{f}</div>
</a>"#,
            fq = crate::web::types::percent_encode_query(&n.slug),
            f = escape_html(&n.slug),
        ));
    }
    if note_items.is_empty() && !mode.static_omits_notes() {
        note_items.push_str(r#"<div class="small muted" style="padding:4px">No notes yet.</div>"#);
    }

    let new_note_form = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<form method="post" action="/t/{slug}/notes/new" class="quick-add" data-no-dirty="1">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="text" name="name" placeholder="New note (.md, .tex, or .typ)..." required />
  <button type="submit">+</button>
</form>"#,
            csrf = escape_html(csrf_token)
        )
    };

    let toggle_inact = if show_inactive { "" } else { "&inactive=1" };
    let inact_txt = if show_inactive {
        "Hide archived"
    } else {
        "Show archived"
    };

    let filter_base = match active_claim {
        Some(cid) => format!("/t/{slug}/c/{}", escape_html(cid)),
        None => format!("/t/{slug}"),
    };
    let rail_head_right = if mode.is_static_export() {
        String::new()
    } else {
        format!(
            r#"<a class="small muted" data-wb-rail-filter="1" href="{filter_base}?filter={f_cur}{toggle_inact}">{inact_txt}</a>"#,
            f_cur = escape_html(filter)
        )
    };
    let rail_filters = if mode.is_static_export() {
        String::new()
    } else {
        format!(
            r#"<div class="rail-filters">
      <a data-wb-rail-filter="1" href="{filter_base}?filter=all{inact_q}" class="{f_all}">All</a>
      <a data-wb-rail-filter="1" href="{filter_base}?filter=frontier{inact_q}" class="{f_fr}" title="Unblocked next-step frontier ({fr_n})">Frontier</a>
      <a data-wb-rail-filter="1" href="{filter_base}?filter=attention{inact_q}" class="{f_att}">Todo</a>
      <a data-wb-rail-filter="1" href="{filter_base}?filter=verified{inact_q}" class="{f_ver}">Clean</a>
      <a data-wb-rail-filter="1" href="{filter_base}?filter=signoff{inact_q}" class="{f_sgn}" title="Direct root cards needing human source sign-off or suspect review">Sign-off</a>
    </div>"#,
            f_all = if filter == "all" { "active" } else { "" },
            f_fr = if filter == "frontier" { "active" } else { "" },
            fr_n = frontier_items.len(),
            f_att = if filter == "attention" { "active" } else { "" },
            f_ver = if filter == "verified" { "active" } else { "" },
            f_sgn = if filter == "signoff" || filter == "stale" {
                "active"
            } else {
                ""
            },
        )
    };

    let live_rail_attr = if mode.is_read_only() {
        ""
    } else {
        r#" data-live-rail="1""#
    };

    let notes_section_html = if mode.static_omits_notes() && visible_notes.is_empty() {
        String::new()
    } else {
        format!(
            r#"<div class="rail-section" style="border-bottom:0">
    <div class="rail-head"><span>Notes &amp; scratch</span></div>
    <div class="rail-list">{note_items}</div>
    {new_note_form}
  </div>"#
        )
    };

    format!(
        r#"<aside class="left-rail"{live_rail_attr}>
  <div class="rail-section">
    <div class="rail-head">
      <span>Cards ({card_cnt})</span>
      {rail_head_right}
    </div>
    {rail_filters}
    <div class="rail-list">{claim_items}</div>
    {new_claim_form}
  </div>
  {dead_section_html}
  {notes_section_html}
</aside>"#,
        card_cnt = ordered_ids.len(),
    )
}
