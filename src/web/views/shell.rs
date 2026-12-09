use crate::markdown::escape_html;
use crate::merkle::{WorkspaceEvaluation, compute_next_frontier};
use crate::model::*;
use crate::workspace::{ThreadData, Workspace};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessMode {
    LocalEdit,
    ReadOnly,
    StaticExport { include_pdfs: bool },
}

impl AccessMode {
    pub fn is_read_only(self) -> bool {
        matches!(self, AccessMode::ReadOnly | AccessMode::StaticExport { .. })
    }

    pub fn is_static_export(self) -> bool {
        matches!(self, AccessMode::StaticExport { .. })
    }

    pub fn static_omits_library_pdfs(self) -> bool {
        matches!(
            self,
            AccessMode::StaticExport {
                include_pdfs: false
            }
        )
    }
}

pub fn badge_class(tone: BadgeTone) -> &'static str {
    match tone {
        BadgeTone::Success => "success",
        BadgeTone::Primary => "primary",
        BadgeTone::Warning => "warning",
        BadgeTone::Error => "error",
        BadgeTone::Muted => "muted",
    }
}

fn katex_macros_json(ws: &Workspace, td: &ThreadData) -> String {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for (cv, _, _) in ws.effective_conventions(&td.slug).values() {
        if let Some((ref k, ref v)) = cv.katex_macro {
            map.insert(k.clone(), v.clone());
        }
    }
    serde_json::to_string(&map)
        .unwrap_or_else(|_| "{}".into())
        .replace("</", "<\\/")
}

pub(super) fn inline_wordmark_svg() -> String {
    let raw = crate::web::assets::WORDMARK_SVG_STR;
    let without_defs = if let (Some(a), Some(b)) = (raw.find("<defs>"), raw.find("</defs>")) {
        format!("{}{}", &raw[..a], &raw[b + "</defs>".len()..])
    } else {
        raw.to_string()
    };
    without_defs.replacen("<svg ", r#"<svg class="brand-logo" "#, 1)
}

pub fn page_shell(
    ws: &Workspace,
    active_thread: &ThreadData,
    active_tab: &str,
    title: &str,
    mode: AccessMode,
    csrf_token: &str,
    body_inner: &str,
) -> String {
    let thread_opts: String = ws
        .threads
        .iter()
        .map(|(slug, td)| {
            let sel = if slug == &active_thread.slug {
                " selected"
            } else {
                ""
            };
            format!(
                r#"<option value="{s}"{sel}>{s} ({m})</option>"#,
                s = escape_html(slug),
                m = td.config.mode
            )
        })
        .collect();

    let slug_esc = escape_html(&active_thread.slug);
    let new_thread_pop = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<details class="pop-wrap">
  <summary class="btn" title="Create new thread">+</summary>
  <div class="pop-menu">
    <form method="post" action="/threads/new" class="form-stack">
      <input type="hidden" name="csrf" value="{csrf}" />
      <label>Thread title
        <input type="text" name="title" placeholder="e.g. Sphere packing bounds" required />
      </label>
      <label>Verification mode
        <select name="mode">
          <option value="hybrid">hybrid (Python/Sage + optional Lean 4)</option>
          <option value="informal">informal (computational + referee)</option>
          <option value="formal">formal (Lean 4 required)</option>
        </select>
      </label>
      <label>Research question (optional)
        <input type="text" name="question" placeholder="Main question for this thread" />
      </label>
      <button type="submit" class="primary">Create thread</button>
    </form>
  </div>
</details>"#,
            csrf = escape_html(csrf_token)
        )
    };
    let cook_nav = if mode.is_read_only() {
        String::new()
    } else {
        let sync_dot = match crate::sync::quick_sync_indicator(&ws.root) {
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
            r#"<a href="/t/{slug_esc}/runs" class="{rcls}">Cook</a><a href="/sync?t={slug_esc}" class="{scls} sync-nav-link">Sync{sync_dot}</a>"#,
            rcls = if active_tab == "runs" { "active" } else { "" },
            scls = if active_tab == "sync" { "active" } else { "" },
        )
    };

    let ro_strip = match mode {
        AccessMode::StaticExport { .. } => {
            r#"<div class="ro-strip">Static offline bundle exported from autocrank.</div>"#
        }
        AccessMode::ReadOnly => {
            r#"<div class="ro-strip">Read-only mode active. Mutating routes and cook controls are disabled at the server router.</div>"#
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

    let macros_json = katex_macros_json(ws, active_thread);
    let (initial_theme, color_scheme, editor_default, preview_width) = if mode.is_read_only() {
        let th = crate::settings::normalize_theme(ws.config.theme.as_deref())
            .unwrap_or_else(|| "default".to_string());
        (th, "system", "auto", "wide")
    } else {
        let eff = crate::settings::load_effective_settings(ws);
        (
            eff.theme,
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
        format!(
            r#"<a href="/stats?t={slug_esc}" class="settings-nav-link {st_cls}" title="Stats" aria-label="Stats"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><line x1="18" y1="20" x2="18" y2="10"></line><line x1="12" y1="20" x2="12" y2="4"></line><line x1="6" y1="20" x2="6" y2="14"></line></svg><span class="settings-nav-label">Stats</span></a>"#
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
        format!(
            r#"<a href="/settings?t={slug_esc}" class="settings-nav-link {set_cls}" title="Settings" aria-label="Settings"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="3"></circle><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"></path></svg><span class="settings-nav-label">Settings</span></a>"#
        )
    };

    format!(
        r#"<!DOCTYPE html>
<html lang="en" data-theme="{initial_theme}" data-color-scheme="{color_scheme}" data-editor-default="{editor_default}" data-preview-width="{preview_width}">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>{title} — autocrank</title>
  <link rel="icon" type="image/svg+xml" href="/favicon.svg" />
  <link rel="icon" type="image/png" sizes="32x32" href="/assets/favicon-32.png" />
  <link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png" />
  <link rel="stylesheet" href="/assets/katex.min.css" />
  <link rel="stylesheet" href="/assets/app.css" />
  <script src="/assets/htmx.min.js" defer></script>
  <script src="/assets/katex.min.js" defer></script>
  <script src="/assets/auto-render.min.js" defer></script>
  <script>
    window.AUTOCRANK_MACROS = {macros_json};
    function renderAutocrankMath(root) {{
      if (typeof window.renderMathInElement !== "function") return;
      try {{
        window.renderMathInElement(root || document.body, {{
          delimiters: [
            {{ left: "$$", right: "$$", display: true }},
            {{ left: "\\[", right: "\\]", display: true }},
            {{ left: "$", right: "$", display: false }},
            {{ left: "\\(", right: "\\)", display: false }}
          ],
          macros: window.AUTOCRANK_MACROS || {{}},
          throwOnError: false,
          errorColor: "var(--muted)"
        }});
      }} catch (_) {{}}
    }}
    window.AUTOCRANK_MANUAL_MODE = false;
    function setViewMode(mode, persist) {{
      var el = document.getElementById("split-ws");
      if (!el) return;
      el.setAttribute("data-view-mode", mode);
      document.querySelectorAll("[data-mode-btn]").forEach(function (b) {{
        b.classList.toggle("active", b.getAttribute("data-mode-btn") === mode);
      }});
      if (persist !== false) {{
        window.AUTOCRANK_MANUAL_MODE = true;
      }}
    }}
    function applyResponsiveViewMode() {{
      var ws = document.getElementById("split-ws");
      if (!ws || ws.hasAttribute("data-readonly") || window.AUTOCRANK_MANUAL_MODE) return;
      var pref = document.documentElement.getAttribute("data-editor-default") || "auto";
      if (pref === "preview" || pref === "split") {{
        setViewMode(pref, false);
        return;
      }}
      setViewMode(window.innerWidth >= 1720 ? "split" : "preview", false);
    }}
    function applyRailState(side, hidden, persist) {{
      var shell = document.querySelector(".shell-3col");
      if (!shell) return;
      var attr = side === "left" ? "data-hide-left" : "data-hide-right";
      if (hidden) shell.setAttribute(attr, "1");
      else shell.removeAttribute(attr);
      document.querySelectorAll("[data-rail-btn='" + side + "']").forEach(function (b) {{
        b.setAttribute("aria-expanded", hidden ? "false" : "true");
      }});
      if (persist) {{
        try {{ localStorage.setItem("autocrank_hide_" + side, hidden ? "1" : "0"); }} catch (_) {{}}
      }}
    }}
    function setRightRailTab(tab, persist) {{
      var bar = document.querySelector(".rr-tabs");
      if (!bar) return;
      var target = document.querySelector(".rr-panel[data-rr-panel='" + tab + "']");
      if (!target) return;
      document.querySelectorAll(".rr-tab[data-rr-tab]").forEach(function (b) {{
        var active = b.getAttribute("data-rr-tab") === tab;
        b.classList.toggle("active", active);
        b.setAttribute("aria-selected", active ? "true" : "false");
      }});
      document.querySelectorAll(".rr-panel[data-rr-panel]").forEach(function (p) {{
        p.classList.toggle("active", p.getAttribute("data-rr-panel") === tab);
      }});
      if (persist !== false) {{
        try {{ sessionStorage.setItem("autocrank_rr_tab", tab); }} catch (_) {{}}
      }}
    }}
    function jumpToRefereeReport() {{
      setRightRailTab("audit", true);
      var sec = document.getElementById("rr-referee-section");
      if (sec) sec.scrollIntoView({{ behavior: "smooth", block: "start" }});
    }}
    function initRightRailTabs() {{
      var bar = document.querySelector(".rr-tabs");
      if (!bar) return;
      var defTab = bar.getAttribute("data-default-tab") || "audit";
      var cardKind = bar.getAttribute("data-card-kind") || "claim";
      var chosen = defTab;
      try {{
        var saved = sessionStorage.getItem("autocrank_rr_tab");
        if (saved && document.querySelector(".rr-panel[data-rr-panel='" + saved + "']")) {{
          if (!((cardKind === "definition" || cardKind === "reference") && saved === "audit" && defTab !== "audit")) {{
            chosen = saved;
          }}
        }}
      }} catch (_) {{}}
      setRightRailTab(chosen, false);
    }}
    function toggleRail(side) {{
      var shell = document.querySelector(".shell-3col");
      if (!shell) return;
      var attr = side === "left" ? "data-hide-left" : "data-hide-right";
      var nextHidden = !shell.hasAttribute(attr);
      applyRailState(side, nextHidden, window.innerWidth > 1200);
    }}
    function copyAutocrankRef(el, text) {{
      if (!navigator.clipboard || !navigator.clipboard.writeText) return;
      var orig = el.textContent;
      navigator.clipboard.writeText(text).then(function () {{
        el.textContent = "copied";
        setTimeout(function () {{ el.textContent = orig; }}, 1100);
      }}).catch(function () {{}});
    }}
    function copyRefereePrompt(btn, url) {{
      if (!btn || typeof fetch !== "function") return;
      var orig = btn.textContent;
      btn.textContent = "Loading...";
      fetch(url, {{ cache: "no-store" }})
        .then(function (r) {{ if (!r.ok) throw new Error("fetch failed"); return r.text(); }})
        .then(function (txt) {{
          if (navigator.clipboard && navigator.clipboard.writeText) {{
            return navigator.clipboard.writeText(txt);
          }}
          var ta = document.createElement("textarea");
          ta.value = txt;
          ta.style.position = "fixed";
          ta.style.opacity = "0";
          document.body.appendChild(ta);
          ta.select();
          document.execCommand("copy");
          document.body.removeChild(ta);
        }})
        .then(function () {{
          btn.textContent = "Copied blind prompt";
          setTimeout(function () {{ btn.textContent = orig; }}, 1600);
        }})
        .catch(function () {{
          btn.textContent = "Copy failed";
          setTimeout(function () {{ btn.textContent = orig; }}, 1600);
        }});
    }}
    function reloadPreservingScroll() {{
      try {{
        var p = document.querySelector(".ws-preview-col");
        var r = document.querySelector(".rr-body") || document.querySelector(".right-rail");
        sessionStorage.setItem("autocrank_scroll", JSON.stringify({{
          path: location.pathname + location.search,
          preview: p ? p.scrollTop : 0,
          right: r ? r.scrollTop : 0,
          win: window.scrollY || 0
        }}));
      }} catch (_) {{}}
      location.reload();
    }}
    window.AUTOCRANK_DIRTY = false;
    var pendingUnlinkForm = null;
    document.addEventListener("input", function (e) {{
      if (e.target && e.target.closest && e.target.closest("form[method='post']")) {{
        window.AUTOCRANK_DIRTY = true;
      }}
    }});
    document.addEventListener("submit", function (e) {{
      var form = e.target;
      if (form && form.classList && form.classList.contains("unlink-form") && form.dataset.confirmed !== "1") {{
        var dlg = document.getElementById("unlink-dialog");
        if (dlg && typeof dlg.showModal === "function") {{
          e.preventDefault();
          pendingUnlinkForm = form;
          var kind = form.getAttribute("data-unlink-kind") || "item";
          var label = form.getAttribute("data-unlink-label") || "";
          var titleEl = document.getElementById("unlink-dialog-title");
          var bodyEl = document.getElementById("unlink-dialog-body");
          if (titleEl) titleEl.textContent = "Unlink " + kind + "?";
          if (bodyEl) {{
            bodyEl.textContent = "Remove \"" + label + "\" from this card? This edits the card frontmatter and updates its Merkle hash.";
          }}
          dlg.showModal();
          return;
        }}
      }}
      window.AUTOCRANK_DIRTY = false;
    }});
    document.addEventListener("keydown", function (e) {{
      if ((e.ctrlKey || e.metaKey) && e.key && e.key.toLowerCase() === "s") {{
        var active = document.activeElement;
        var form = (active && active.closest && active.closest("form[method='post']"))
          || document.querySelector("form#split-ws[method='post']")
          || document.querySelector("form.ws-editor-col[method='post']");
        if (form) {{
          e.preventDefault();
          window.AUTOCRANK_DIRTY = false;
          if (typeof form.requestSubmit === "function") form.requestSubmit();
          else form.submit();
        }}
        return;
      }}
      if (!e.ctrlKey && !e.metaKey && !e.altKey && (e.key === "[" || e.key === "]")) {{
        var t = e.target;
        var tag = t && t.tagName ? t.tagName.toUpperCase() : "";
        var dlg = document.getElementById("unlink-dialog");
        if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || (t && t.isContentEditable) || (dlg && dlg.open)) {{
          return;
        }}
        if (document.querySelector(".shell-3col")) {{
          e.preventDefault();
          toggleRail(e.key === "[" ? "left" : "right");
        }}
      }}
    }});
    document.addEventListener("DOMContentLoaded", function () {{
      renderAutocrankMath(document.body);
      initRightRailTabs();
      var isHalfScreen = window.innerWidth <= 1200 && window.innerWidth > 820;
      var shell = document.querySelector(".shell-3col");
      if (shell) {{
        if (isHalfScreen) {{
          applyRailState("left", true, false);
          applyRailState("right", false, false);
        }} else {{
          try {{
            applyRailState("left", localStorage.getItem("autocrank_hide_left") === "1", false);
            applyRailState("right", localStorage.getItem("autocrank_hide_right") === "1", false);
          }} catch (_) {{
            applyRailState("left", false, false);
            applyRailState("right", false, false);
          }}
        }}
      }}
      applyResponsiveViewMode();
      window.addEventListener("resize", function () {{ applyResponsiveViewMode(); }});
      var dlg = document.getElementById("unlink-dialog");
      if (dlg) {{
        var cancelBtn = document.getElementById("unlink-cancel");
        var confirmBtn = document.getElementById("unlink-confirm");
        if (cancelBtn) cancelBtn.addEventListener("click", function () {{ pendingUnlinkForm = null; dlg.close(); }});
        if (confirmBtn) confirmBtn.addEventListener("click", function () {{
          var f = pendingUnlinkForm;
          pendingUnlinkForm = null;
          dlg.close();
          if (f) {{
            f.dataset.confirmed = "1";
            if (typeof f.requestSubmit === "function") f.requestSubmit();
            else f.submit();
          }}
        }});
        dlg.addEventListener("click", function (ev) {{
          if (ev.target === dlg) {{ pendingUnlinkForm = null; dlg.close(); }}
        }});
      }}
      try {{
        var rawSc = sessionStorage.getItem("autocrank_scroll");
        if (rawSc) {{
          sessionStorage.removeItem("autocrank_scroll");
          var sc = JSON.parse(rawSc);
          if (sc && sc.path === location.pathname + location.search) {{
            var p = document.querySelector(".ws-preview-col");
            var r = document.querySelector(".rr-body") || document.querySelector(".right-rail");
            if (p && sc.preview) p.scrollTop = sc.preview;
            if (r && sc.right) r.scrollTop = sc.right;
            if (sc.win) window.scrollTo(0, sc.win);
          }}
        }}
      }} catch (_) {{}}
      if ({live_sync_enabled} && typeof fetch === "function" && location.protocol !== "file:" && !location.search.includes("job=")) {{
        var lastFp = null;
        var pollTimer = null;
        function checkWorkspaceVersion() {{
          if (document.visibilityState === "hidden") return;
          fetch("/api/version", {{ cache: "no-store" }})
            .then(function (r) {{ return r.ok ? r.text() : null; }})
            .then(function (fp) {{
              if (!fp) return;
              if (lastFp === null) {{ lastFp = fp; return; }}
              if (fp !== lastFp) {{
                lastFp = fp;
                var typing = document.activeElement && document.activeElement.tagName === "TEXTAREA";
                var openPop = document.querySelector("details.pop-wrap[open]");
                if (window.AUTOCRANK_DIRTY || typing || openPop) {{
                  var b = document.getElementById("sync-banner");
                  if (b) b.classList.add("visible");
                }} else {{
                  if (pollTimer) clearInterval(pollTimer);
                  reloadPreservingScroll();
                }}
              }}
            }})
            .catch(function () {{}});
        }}
        checkWorkspaceVersion();
        pollTimer = setInterval(checkWorkspaceVersion, 2000);
        document.addEventListener("visibilitychange", function () {{
          if (document.visibilityState === "visible") checkWorkspaceVersion();
        }});
      }}
    }});
    document.addEventListener("htmx:afterSwap", function (e) {{ renderAutocrankMath(e.detail && e.detail.target); }});
  </script>
</head>
<body{hx_headers}>
  <div class="app-frame">
    <header class="topbar">
      <div class="topbar-left">
        <a href="/t/{slug_esc}" class="brand" aria-label="autocrank">{wordmark_svg}</a>
        <span class="vsep"></span>
        <select aria-label="Select thread" onchange="window.location='/t/' + encodeURIComponent(this.value)">
          {thread_opts}
        </select>
        {new_thread_pop}
        <nav class="nav" aria-label="Main navigation">
          <a href="/t/{slug_esc}" class="{wb_cls}">Workbench</a>
          <a href="/t/{slug_esc}/graph" class="{gr_cls}">Board</a>
          <a href="/t/{slug_esc}/routes" class="{rt_cls}">Routes</a>
          <a href="/t/{slug_esc}/ledger" class="{led_cls}">Conventions</a>
          <a href="/library" class="{lib_cls}">Library</a>
          {cook_nav}
        </nav>
      </div>
      <div class="topbar-right small muted tabular">
        <span class="topbar-meta"><span>{tmode}</span><span>&middot;</span><span>{mode_label}</span></span>
        {stats_nav}
        {settings_nav}
      </div>
    </header>
    {ro_strip}
    {body_inner}
  </div>
  {unlink_dialog}
</body>
</html>"#,
        title = escape_html(title),
        macros_json = macros_json,
        hx_headers = hx_headers,
        slug_esc = slug_esc,
        thread_opts = thread_opts,
        wb_cls = if active_tab == "workbench" {
            "active"
        } else {
            ""
        },
        gr_cls = if active_tab == "graph" { "active" } else { "" },
        rt_cls = if active_tab == "routes" { "active" } else { "" },
        led_cls = if active_tab == "ledger" { "active" } else { "" },
        lib_cls = if active_tab == "library" {
            "active"
        } else {
            ""
        },
        cook_nav = cook_nav,
        new_thread_pop = new_thread_pop,
        tmode = active_thread.config.mode,
        live_sync_enabled =
            if mode.is_static_export() || active_tab == "sync" || active_tab == "settings" {
                "false"
            } else {
                "true"
            },
        mode_label = match mode {
            AccessMode::StaticExport { .. } => "static bundle",
            AccessMode::ReadOnly => "read-only",
            AccessMode::LocalEdit => "local",
        },
        ro_strip = ro_strip,
        body_inner = body_inner,
        unlink_dialog = if mode.is_read_only() {
            ""
        } else {
            r#"<dialog id="unlink-dialog" class="confirm-dialog" aria-labelledby="unlink-dialog-title">
    <h2 id="unlink-dialog-title">Unlink item?</h2>
    <p id="unlink-dialog-body"></p>
    <div class="confirm-dialog-actions">
      <button type="button" id="unlink-cancel">Cancel</button>
      <button type="button" id="unlink-confirm" class="btn-danger">Remove</button>
    </div>
  </dialog>"#
        },
    )
}

/// Shared left rail: filterable claims list + notes/scratch list, always visible in 16:9 Workbench.
#[allow(clippy::too_many_arguments)]
pub(super) fn render_left_rail(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    active_claim: Option<&str>,
    active_note: Option<&str>,
    filter: &str,
    show_inactive: bool,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let eval = &ws_eval.threads[&td.slug];
    let slug = escape_html(&td.slug);
    let inact_q = if show_inactive { "&inactive=1" } else { "" };
    let frontier_items = compute_next_frontier(ws, ws_eval, Some(&td.slug));

    let ordered_ids: Vec<(String, Option<usize>)> = if filter == "frontier" {
        frontier_items
            .iter()
            .enumerate()
            .filter_map(|(idx, item)| {
                let doc = td.claims.get(&item.card)?;
                if !show_inactive && doc.frontmatter.lifecycle != Lifecycle::Active {
                    return None;
                }
                Some((item.card.clone(), Some(idx + 1)))
            })
            .collect()
    } else {
        td.claims
            .iter()
            .filter_map(|(id, doc)| {
                if !show_inactive && doc.frontmatter.lifecycle != Lifecycle::Active {
                    return None;
                }
                let st = &eval.states[id];
                let keep = match filter {
                    "attention" => matches!(
                        st.state,
                        EpistemicState::Untested
                            | EpistemicState::NeedsReferee
                            | EpistemicState::RefereeGap
                            | EpistemicState::Stale
                            | EpistemicState::Falsified
                    ),
                    "verified" => st.is_clean_green,
                    "stale" => st.state == EpistemicState::Stale || !st.taints.is_empty(),
                    _ => true,
                };
                keep.then(|| (id.clone(), None))
            })
            .collect()
    };

    let mut claim_items = String::new();
    for (id, frontier_rank) in &ordered_ids {
        let Some(doc) = td.claims.get(id) else {
            continue;
        };
        let st = &eval.states[id];
        let is_act = active_claim == Some(id.as_str());
        let act_cls = if is_act { " active" } else { "" };
        let ref_cls = "";
        let claim_href = if mode.is_static_export() {
            format!("/t/{slug}/c/{cid}", cid = escape_html(id))
        } else {
            format!(
                "/t/{slug}/c/{cid}?filter={f}{inact_q}",
                cid = escape_html(id),
                f = escape_html(filter)
            )
        };
        let rank_tag = frontier_rank
            .map(|r| format!(r#"<span class="rail-frontier-rank">#{r}</span>"#))
            .unwrap_or_default();
        let kind_tag = doc
            .frontmatter
            .kind
            .short_badge()
            .map(|b| format!(r#"<span class="kind-pill">{b}</span>"#))
            .unwrap_or_default();
        let lock_tag = if st.statement_lock_broken {
            r#"<span class="lock-pill broken" title="Statement lock broken">LOCK!</span>"#
        } else if st.statement_locked {
            r#"<span class="lock-pill" title="Statement locked">LOCK</span>"#
        } else {
            ""
        };
        claim_items.push_str(&format!(
            r#"<a href="{claim_href}" class="rail-item{act_cls}{ref_cls}">
  <div class="rail-item-title">{rank_tag}{kind_tag}{title}</div>
  <div class="rail-item-meta">
    <span class="badge {bcls}">{label}</span>
    <span class="muted tabular">{lock_tag}<code>{hash}</code></span>
  </div>
</a>"#,
            title = escape_html(&doc.frontmatter.title),
            bcls = badge_class(st.tone),
            label = escape_html(&st.label),
            hash = escape_html(&st.short_hash),
        ));
    }
    if claim_items.is_empty() {
        claim_items.push_str(
            r#"<div class="small muted" style="padding:6px 4px">No matching cards.</div>"#,
        );
    }

    let new_claim_form = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<form method="post" action="/t/{slug}/cards/new" class="quick-add">
  <input type="hidden" name="csrf" value="{csrf}" />
  <select name="kind" class="kind-sel" aria-label="Card kind" title="Card kind">
    <option value="claim">claim</option>
    <option value="definition">def</option>
    <option value="example">ex</option>
  </select>
  <input type="text" name="title" placeholder="New card title..." required />
  <button type="submit">+</button>
</form>"#,
            csrf = escape_html(csrf_token)
        )
    };

    let mut note_items = String::new();
    for n in &td.notes {
        let is_act = active_note == Some(n.slug.as_str());
        let act_cls = if is_act { " active" } else { "" };
        note_items.push_str(&format!(
            r#"<a href="/t/{slug}/notes?file={f}" class="rail-item{act_cls}">
  <div class="rail-item-title">{f}</div>
</a>"#,
            f = escape_html(&n.slug),
        ));
    }
    if note_items.is_empty() {
        note_items.push_str(r#"<div class="small muted" style="padding:4px">No notes yet.</div>"#);
    }

    let new_note_form = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<form method="post" action="/t/{slug}/notes/new" class="quick-add">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="text" name="name" placeholder="New note (.md or .tex)..." required />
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

    let rail_head_right = if mode.is_static_export() {
        String::new()
    } else {
        format!(
            r#"<a class="small muted" href="/t/{slug}?filter={f_cur}{toggle_inact}">{inact_txt}</a>"#,
            f_cur = escape_html(filter)
        )
    };
    let rail_filters = if mode.is_static_export() {
        String::new()
    } else {
        format!(
            r#"<div class="rail-filters">
      <a href="/t/{slug}?filter=all{inact_q}" class="{f_all}">All</a>
      <a href="/t/{slug}?filter=frontier{inact_q}" class="{f_fr}" title="Unblocked next-step frontier ({fr_n})">Frontier</a>
      <a href="/t/{slug}?filter=attention{inact_q}" class="{f_att}">Todo</a>
      <a href="/t/{slug}?filter=verified{inact_q}" class="{f_ver}">Clean</a>
      <a href="/t/{slug}?filter=stale{inact_q}" class="{f_st}">Taint</a>
    </div>"#,
            f_all = if filter == "all" { "active" } else { "" },
            f_fr = if filter == "frontier" { "active" } else { "" },
            fr_n = frontier_items.len(),
            f_att = if filter == "attention" { "active" } else { "" },
            f_ver = if filter == "verified" { "active" } else { "" },
            f_st = if filter == "stale" { "active" } else { "" },
        )
    };

    format!(
        r#"<aside class="left-rail">
  <div class="rail-section">
    <div class="rail-head">
      <span>Cards</span>
      {rail_head_right}
    </div>
    {rail_filters}
    <div class="rail-list">{claim_items}</div>
    {new_claim_form}
  </div>
  <div class="rail-section" style="border-bottom:0">
    <div class="rail-head"><span>Notes &amp; scratch</span></div>
    <div class="rail-list">{note_items}</div>
    {new_note_form}
  </div>
</aside>"#
    )
}
