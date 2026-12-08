use crate::drivers::{DriverConfig, DriversFile, runnable_drivers};
use crate::graph::{GraphScope, build_dag_layout};
use crate::library::{SearchHit, TheoremSearchHit, parse_source_ref};
use crate::manuscript::{ManuscriptVerdict, load_manuscript_receipt, run_manuscript_prechecks};
use crate::markdown::{escape_html, render_markdown_with_math};
use crate::merkle::{
    CardKey, ThreadEvaluation, WorkspaceEvaluation, is_check_receipt_current, parse_card_ref,
    sha256_bytes, sha256_file,
};
use crate::model::*;
use crate::prechecks::run_referee_prechecks;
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
    let initial_theme = match ws
        .config
        .theme
        .as_deref()
        .map(|s| s.trim().to_ascii_lowercase())
    {
        Some(ref t) if t == "balmer" => "balmer",
        _ => "default",
    };

    format!(
        r#"<!DOCTYPE html>
<html lang="en" data-theme="{initial_theme}">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>{title} — autocrank</title>
  <link rel="icon" type="image/svg+xml" href="/favicon.svg" />
  <link rel="icon" type="image/png" sizes="32x32" href="/assets/favicon-32.png" />
  <link rel="apple-touch-icon" sizes="180x180" href="/apple-touch-icon.png" />
  <script>
    (function () {{
      try {{
        var saved = localStorage.getItem("autocrank_theme");
        if (saved === "balmer" || saved === "default") {{
          document.documentElement.setAttribute("data-theme", saved);
        }}
      }} catch (_) {{}}
    }})();
  </script>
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
    function syncThemeButton() {{
      var cur = document.documentElement.getAttribute("data-theme") || "default";
      var btn = document.getElementById("theme-toggle");
      if (!btn) return;
      var lbl = btn.querySelector(".theme-lbl");
      if (lbl) lbl.textContent = cur === "balmer" ? "Balmer" : "Default";
      btn.setAttribute("aria-pressed", cur === "balmer" ? "true" : "false");
    }}
    function toggleAutocrankTheme() {{
      var cur = document.documentElement.getAttribute("data-theme") || "default";
      var next = cur === "balmer" ? "default" : "balmer";
      document.documentElement.setAttribute("data-theme", next);
      try {{ localStorage.setItem("autocrank_theme", next); }} catch (_) {{}}
      syncThemeButton();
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
        var r = document.querySelector(".right-rail");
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
      syncThemeButton();
      renderAutocrankMath(document.body);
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
            var r = document.querySelector(".right-rail");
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
        <a href="/t/{slug_esc}" class="brand" aria-label="autocrank"><img src="/assets/wordmark.svg" alt="autocrank" class="brand-logo" /></a>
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
        <span>{tmode}</span>
        <span>&middot;</span>
        <span>{mode_label}</span>
        <button type="button" id="theme-toggle" class="theme-btn" onclick="toggleAutocrankTheme()" title="Switch between Default and Hydrogen Balmer spectrography theme"><span class="balmer-swatch" aria-hidden="true"><i></i><i></i><i></i><i></i></span><span class="theme-lbl">Theme</span></button>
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
        live_sync_enabled = if mode.is_static_export() || active_tab == "sync" {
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
fn render_left_rail(
    td: &ThreadData,
    eval: &ThreadEvaluation,
    active_claim: Option<&str>,
    active_note: Option<&str>,
    filter: &str,
    show_inactive: bool,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let slug = escape_html(&td.slug);
    let inact_q = if show_inactive { "&inactive=1" } else { "" };

    let mut claim_items = String::new();
    for (id, doc) in &td.claims {
        if !show_inactive && doc.frontmatter.lifecycle != Lifecycle::Active {
            continue;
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
        if !keep {
            continue;
        }
        let is_act = active_claim == Some(id.as_str());
        let act_cls = if is_act { " active" } else { "" };
        let claim_href = if mode.is_static_export() {
            format!("/t/{slug}/c/{cid}", cid = escape_html(id))
        } else {
            format!(
                "/t/{slug}/c/{cid}?filter={f}{inact_q}",
                cid = escape_html(id),
                f = escape_html(filter)
            )
        };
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
            r#"<a href="{claim_href}" class="rail-item{act_cls}">
  <div class="rail-item-title">{kind_tag}{title}</div>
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
      <a href="/t/{slug}?filter=attention{inact_q}" class="{f_att}">Todo</a>
      <a href="/t/{slug}?filter=verified{inact_q}" class="{f_ver}">Clean</a>
      <a href="/t/{slug}?filter=stale{inact_q}" class="{f_st}">Taint</a>
    </div>"#,
            f_all = if filter == "all" { "active" } else { "" },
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

/// Full 16:9 three-column card workbench (direct actions in right rail, workspace-wide Merkle DAG).
#[allow(clippy::too_many_arguments)]
pub fn render_claim_workbench(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    drivers: &DriversFile,
    claim_id: Option<&str>,
    filter: &str,
    show_inactive: bool,
    flash: Option<&str>,
    active_job_id: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let eval = &ws_eval.threads[&td.slug];
    let left_rail = render_left_rail(
        td,
        eval,
        claim_id,
        None,
        filter,
        show_inactive,
        mode,
        csrf_token,
    );

    let Some(cid_raw) = claim_id.filter(|id| td.claims.contains_key(*id)) else {
        let slug = escape_html(&td.slug);
        let empty_center = format!(
            r#"<section class="center-pane" style="padding:36px 28px">
  <div class="prose" style="margin:0 auto">
    <h1 style="margin:0 0 8px">{title}</h1>
    <p class="muted">{q}</p>
    <p>No active cards in this thread yet. Add a card from the left rail or run <code>autocrank new-card {slug} "Your card title"</code>.</p>
  </div>
</section>
<aside class="right-rail">
  <div class="rail-block">
    <h2>Thread info</h2>
    <div class="small muted">Mode: <code>{m}</code></div>
    <div class="small muted" style="margin-top:4px">Tools: {tools}</div>
  </div>
</aside>"#,
            title = escape_html(&td.config.title),
            q = escape_html(&td.config.question),
            m = td.config.mode,
            tools = if td.config.tools.is_empty() {
                "none".into()
            } else {
                escape_html(&td.config.tools.join(", "))
            },
        );
        let body_inner = format!(r#"<div class="shell-3col">{left_rail}{empty_center}</div>"#);
        return page_shell(ws, td, "workbench", &td.slug, mode, csrf_token, &body_inner);
    };

    let doc = &td.claims[cid_raw];
    let st = &eval.states[cid_raw];
    let ev = td.evidence.get(cid_raw);
    let slug = escape_html(&td.slug);
    let cid = escape_html(cid_raw);
    let raw_sha = sha256_bytes(doc.raw_text.as_bytes());
    let rendered_body = render_markdown_with_math(&doc.body);

    let mut diags_html = String::new();
    if !eval.diagnostics.is_empty() {
        diags_html
            .push_str(r#"<div class="alert warning"><strong>Workspace diagnostics:</strong> "#);
        diags_html.push_str(&escape_html(&eval.diagnostics.join(" | ")));
        diags_html.push_str("</div>");
    }

    let flash_html = flash
        .map(|m| format!(r#"<div class="alert success">{}</div>"#, escape_html(m)))
        .unwrap_or_default();

    let job_stream_html = if let Some(jid) = active_job_id {
        let jid_esc = escape_html(jid);
        format!(
            r#"<div style="border-bottom:1px solid var(--border);background:var(--surface)">
  <div class="col-bar">
    <span>Live job stream (<code>{jid_esc}</code>)</span>
    <span id="job-live-status">Running...</span>
  </div>
  <pre id="job-live-log" class="log-out" style="min-height:80px;max-height:220px"></pre>
</div>
<script>
  (function () {{
    var pre = document.getElementById("job-live-log");
    var st = document.getElementById("job-live-status");
    var es = new EventSource("/api/jobs/{jid_esc}/stream");
    es.onmessage = function (e) {{
      pre.textContent += e.data + "\n";
      pre.scrollTop = pre.scrollHeight;
      if (e.data.indexOf("[done]") === 0) {{
        st.textContent = "Finished — refreshing...";
        es.close();
        setTimeout(function () {{ window.location = "/t/{slug}/c/{cid}"; }}, 500);
      }} else if (e.data.indexOf("[error]") === 0) {{
        st.textContent = "Failed";
        es.close();
      }}
    }};
    es.onerror = function () {{ es.close(); }};
  }})();
</script>"#
        )
    } else {
        String::new()
    };

    // Opt-in PDF drawer (for explicit pdf_file or proof_file .tex/.typ)
    let pdf_rel: Option<String> = doc.frontmatter.pdf_file.clone().or_else(|| {
        doc.frontmatter.proof_file.as_ref().map(|pf| {
            std::path::Path::new(pf)
                .with_extension("pdf")
                .to_string_lossy()
                .to_string()
        })
    });
    let tex_source: Option<String> = doc
        .frontmatter
        .proof_file
        .clone()
        .filter(|pf| pf.ends_with(".tex") || pf.ends_with(".typ"));

    let pdf_drawer = if let Some(ref prel) = pdf_rel {
        let prel_esc = escape_html(prel);
        let compile_btn = if !mode.is_read_only() {
            if let Some(ref ts) = tex_source {
                format!(
                    r##"<button type="button" hx-post="/t/{slug}/compile-pdf" hx-vals='{{"source":"{ts}"}}' hx-target="#pdf-compile-msg">Compile TeX / Typst</button>"##,
                    ts = escape_html(ts)
                )
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        format!(
            r#"<details class="pdf-drawer">
  <summary class="col-bar" style="cursor:pointer">
    <span>PDF preview: <code>{prel_esc}</code></span>
    <span>Expand in browser</span>
  </summary>
  <div style="padding:8px 16px;display:flex;gap:8px;align-items:center;border-bottom:1px solid var(--border)">
    {compile_btn}
    <a class="btn" href="/t/{slug}/pdf/{prel_esc}" target="_blank">Open raw PDF</a>
    <span id="pdf-compile-msg" class="small muted"></span>
  </div>
  <iframe class="pdf-frame" src="/t/{slug}/pdf/{prel_esc}" title="PDF preview"></iframe>
</details>"#
        )
    } else {
        String::new()
    };

    let taint_badge = if st.taints.is_empty() {
        String::new()
    } else {
        format!(
            r#"<span class="badge warning">Tainted: {}</span>"#,
            st.taints.len()
        )
    };
    let head_kind_badge = doc
        .frontmatter
        .kind
        .short_badge()
        .map(|b| format!(r#"<span class="kind-pill">{b}</span>"#))
        .unwrap_or_default();
    let head_lock_badge = if st.statement_lock_broken {
        r#"<span class="badge error">Lock broken</span>"#
    } else if st.statement_locked {
        r#"<span class="badge muted">Statement locked</span>"#
    } else {
        ""
    };

    let view_toggle = if mode.is_static_export() {
        String::new()
    } else if mode.is_read_only() {
        format!(
            r##"<div class="head-controls">
  <div class="seg" aria-label="View mode">
    <button type="button" data-mode-btn="preview" class="active" onclick="setViewMode('preview', false)">Preview</button>
    <button type="button" data-mode-btn="diff" onclick="setViewMode('diff', false)" hx-get="/t/{slug}/c/{cid}/diff" hx-target="#claim-diff-body" hx-swap="innerHTML">Diff</button>
  </div>
</div>"##
        )
    } else {
        format!(
            r##"<div class="head-controls">
  <div class="seg" aria-label="Editor layout">
    <button type="button" data-mode-btn="split" class="active" onclick="setViewMode('split')">Split</button>
    <button type="button" data-mode-btn="preview" onclick="setViewMode('preview')">Preview</button>
    <button type="button" data-mode-btn="edit" onclick="setViewMode('edit')">Edit</button>
    <button type="button" data-mode-btn="diff" onclick="setViewMode('diff', false)" hx-get="/t/{slug}/c/{cid}/diff" hx-target="#claim-diff-body" hx-swap="innerHTML">Diff</button>
  </div>
</div>"##
        )
    };

    let split_area = if mode.is_read_only() {
        format!(
            r#"<div id="split-ws" class="split-workspace" data-view-mode="preview" data-readonly="1">
  <div class="ws-preview-col"><div class="prose">{rendered_body}</div></div>
  <div class="ws-diff-col"><div id="claim-diff-body" class="muted small">Click Diff to load changes...</div></div>
</div>"#
        )
    } else {
        format!(
            r##"<form method="post" action="/t/{slug}/c/{cid}/save" id="split-ws" class="split-workspace" data-view-mode="split">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="expected_sha256" value="{raw_sha}" />
  <div class="ws-editor-col">
    <div class="col-bar">
      <span><code>cards/{cid}.md</code> (Ctrl/Cmd+S to save)</span>
      <button type="submit" class="primary">Save</button>
    </div>
    <textarea name="raw_text" class="code-ed" spellcheck="false"
      hx-post="/t/{slug}/api/preview"
      hx-trigger="keyup changed delay:250ms"
      hx-target="#live-preview-wrap"
      hx-swap="innerHTML">{raw_esc}</textarea>
  </div>
  <div class="ws-preview-col">
    <div id="live-preview-wrap">
      <div class="prose">{rendered_body}</div>
    </div>
  </div>
  <div class="ws-diff-col">
    <div id="claim-diff-body" class="muted small">Click Diff to load git changes...</div>
  </div>
</form>"##,
            csrf = escape_html(csrf_token),
            raw_sha = raw_sha,
            raw_esc = escape_html(&doc.raw_text),
            rendered_body = rendered_body,
        )
    };

    let center_pane = format!(
        r#"<section class="center-pane">
  <button type="button" class="rail-edge rail-edge-left" data-rail-btn="left" onclick="toggleRail('left')" aria-label="Toggle cards sidebar" title="Toggle cards sidebar ([)"><span aria-hidden="true">&#8249;</span></button>
  <button type="button" class="rail-edge rail-edge-right" data-rail-btn="right" onclick="toggleRail('right')" aria-label="Toggle inspector sidebar" title="Toggle inspector sidebar (])"><span aria-hidden="true">&#8250;</span></button>
  <div class="center-head">
    <div style="min-width:0">
      <div style="display:flex;flex-wrap:wrap;align-items:center;gap:8px;margin-bottom:2px">
        {head_kind_badge}
        <span class="badge {bcls}">{label}</span>
        {head_lock_badge}
        {taint_badge}
        <span class="small muted tabular"><code class="copy-slug" title="Click to copy {slug}/{cid}" onclick="copyAutocrankRef(this, '{slug}/{cid}')">{slug}/{cid}</code> &middot; <code>{short_hash}</code> &middot; {lc}{pf_meta}</span>
      </div>
      <h1>{title}</h1>
    </div>
    {view_toggle}
  </div>
  <div id="sync-banner" class="sync-banner">
    <span>Workspace changed on disk while editing.</span>
    <button type="button" onclick="reloadPreservingScroll()">Reload</button>
  </div>
  {diags_html}
  {flash_html}
  {job_stream_html}
  {pdf_drawer}
  <div class="center-body">{split_area}</div>
</section>"#,
        bcls = badge_class(st.tone),
        label = escape_html(&st.label),
        short_hash = escape_html(&st.short_hash),
        lc = doc.frontmatter.lifecycle,
        pf_meta = doc
            .frontmatter
            .proof_file
            .as_ref()
            .map(|p| format!(" &middot; <code>{}</code>", escape_html(p)))
            .unwrap_or_default(),
        title = escape_html(&doc.frontmatter.title),
    );

    // ---------- Right Rail: Blockers (if any), Actions, Checks, Referee/Sign-off, Premises & Impact ----------
    let mut blocker_items: Vec<(bool, String)> = Vec::new();
    if st.statement_lock_broken {
        blocker_items.push((
            true,
            "Statement lock broken: statement was modified while locked. Revert or unlock below."
                .into(),
        ));
    }
    if st.state == EpistemicState::Falsified {
        blocker_items.push((
            true,
            "Card is falsified (failed check or FAIL referee verdict).".into(),
        ));
    } else if st.has_failed_check {
        blocker_items.push((true, "A bound check failed on the current revision.".into()));
    }
    if st.check_modified_since_referee {
        blocker_items.push((
            false,
            "Check script modified since last blind referee pass — re-audit check script.".into(),
        ));
    }
    if doc.frontmatter.kind == CardKind::Claim {
        if st.state == EpistemicState::Stale {
            blocker_items.push((
                false,
                "Edited since last verdict; rerun checks and referee.".into(),
            ));
        } else if st.state == EpistemicState::RefereeGap {
            blocker_items.push((
                false,
                "Referee flagged a gap on the current revision.".into(),
            ));
        } else if !st.referee_current && !st.human_current && st.state != EpistemicState::Falsified
        {
            blocker_items.push((false, "No referee pass on the current revision yet.".into()));
        }
    }
    for t in &st.taints {
        if t == "statement lock broken" {
            continue;
        }
        if let Some(rest) = t.strip_prefix("upstream ") {
            let dep_raw = rest.split_whitespace().next().unwrap_or("");
            let (dep_t, dep_c) = parse_card_ref(&td.slug, dep_raw);
            let dep_title = ws
                .threads
                .get(dep_t)
                .and_then(|ot| ot.claims.get(dep_c))
                .map_or(dep_raw, |c| c.frontmatter.title.as_str());
            let prefix = if dep_t != td.slug {
                format!("<code>{}/</code> ", escape_html(dep_t))
            } else {
                String::new()
            };
            blocker_items.push((
                false,
                format!(
                    r#"Upstream: {prefix}<a href="/t/{dt_slug}/c/{did}">{dt}</a> ({reason})"#,
                    dt_slug = escape_html(dep_t),
                    did = escape_html(dep_c),
                    dt = escape_html(dep_title),
                    reason = escape_html(
                        rest.trim_start_matches(dep_raw)
                            .trim()
                            .trim_matches(|c| c == '(' || c == ')')
                    )
                ),
            ));
        } else if let Some((prefix, ex_ref)) = t.split_once(" excerpt: ") {
            let (sid, ex_opt) = parse_source_ref(ex_ref);
            if prefix == "missing" {
                let href = if ws.library.index.sources.contains_key(sid) {
                    format!("/library/{}", escape_html(sid))
                } else {
                    "/library".to_string()
                };
                blocker_items.push((
                    true,
                    format!(
                        r#"Missing excerpt: <a href="{href}">{r}</a>"#,
                        r = escape_html(ex_ref)
                    ),
                ));
            } else if let Some(ex) = ex_opt {
                blocker_items.push((
                    false,
                    format!(
                        r#"{p} excerpt: <a href="/library/{s}/e/{e}">{r}</a> (verify against PDF)"#,
                        p = escape_html(prefix),
                        s = escape_html(sid),
                        e = escape_html(ex),
                        r = escape_html(ex_ref)
                    ),
                ));
            } else {
                blocker_items.push((false, escape_html(t)));
            }
        } else if let Some((prefix, sid)) = t.split_once(" source: ") {
            let href = if ws.library.index.sources.contains_key(sid) {
                format!("/library/{}", escape_html(sid))
            } else {
                format!("/t/{slug}/ledger")
            };
            blocker_items.push((
                false,
                format!(
                    r#"{p} source: <a href="{href}">{s}</a>"#,
                    p = escape_html(prefix),
                    s = escape_html(sid)
                ),
            ));
        } else {
            blocker_items.push((false, escape_html(t)));
        }
    }

    let blockers_block = if blocker_items.is_empty() {
        String::new()
    } else {
        let lis: String = blocker_items
            .iter()
            .map(|(is_err, html)| {
                format!(
                    r#"<li class="blocker-item{cls}">{html}</li>"#,
                    cls = if *is_err { " err" } else { "" }
                )
            })
            .collect();
        format!(
            r#"<div class="rail-block">
  <h2>Blockers</h2>
  <ul class="blocker-list">{lis}</ul>
</div>"#
        )
    };

    let mut actions_block = String::new();
    if !mode.is_read_only() {
        let lock_action_html = if st.statement_lock_broken {
            format!(
                r#"<div style="display:flex;gap:6px;margin-top:8px;padding-top:8px;border-top:1px solid var(--border)">
  <form method="post" action="/t/{slug}/c/{cid}/lock-statement" style="flex:1">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="hidden" name="op" value="lock" />
    <button type="submit" style="width:100%">Re-lock statement</button>
  </form>
  <form method="post" action="/t/{slug}/c/{cid}/lock-statement">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="hidden" name="op" value="unlock" />
    <button type="submit">Unlock</button>
  </form>
</div>"#,
                csrf = escape_html(csrf_token)
            )
        } else if st.statement_locked {
            format!(
                r#"<form method="post" action="/t/{slug}/c/{cid}/lock-statement" style="margin-top:8px;padding-top:8px;border-top:1px solid var(--border)">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="op" value="unlock" />
  <button type="submit" style="width:100%">Unlock statement</button>
</form>"#,
                csrf = escape_html(csrf_token)
            )
        } else {
            format!(
                r#"<form method="post" action="/t/{slug}/c/{cid}/lock-statement" style="margin-top:8px;padding-top:8px;border-top:1px solid var(--border)">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="op" value="lock" />
  <button type="submit" style="width:100%">Lock statement</button>
</form>"#,
                csrf = escape_html(csrf_token)
            )
        };
        let runnable = runnable_drivers(drivers);
        if !runnable.is_empty() {
            let mut ref_opts = String::new();
            let default_ref = ws.config.default_referee_driver.as_deref().unwrap_or("");
            for (name, cfg) in &runnable {
                let sel = if *name == default_ref {
                    " selected"
                } else {
                    ""
                };
                let kind_lbl = match cfg {
                    DriverConfig::Cli { .. } => "CLI",
                    DriverConfig::OpenAiCompat { .. } => "API/local",
                    DriverConfig::Anthropic { .. } => "API",
                };
                ref_opts.push_str(&format!(
                    r#"<option value="{n}"{sel}>{n} ({kind_lbl})</option>"#,
                    n = escape_html(name)
                ));
            }
            actions_block.push_str(&format!(
                r#"<div class="rail-block">
  <h2>Actions</h2>
  <form method="post" action="/t/{slug}/c/{cid}/run-referee" style="display:flex;gap:6px;margin-bottom:8px">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="driver" aria-label="Referee driver" style="flex:1;min-width:0">{ref_opts}</select>
    <button type="submit" class="primary">Run referee</button>
  </form>
  <div class="actions-sub">
    <button type="button" class="btn-link" onclick="copyRefereePrompt(this, '/t/{slug}/c/{cid}/referee-prompt')">Copy blind referee prompt</button>
  </div>
  <div class="small muted" style="margin-top:4px">Or run <code>/autocrank-referee</code> in Claude Code or Antigravity.</div>
  {lock_action_html}
</div>"#,
                csrf = escape_html(csrf_token)
            ));
        } else {
            actions_block.push_str(&format!(
                r#"<div class="rail-block">
  <h2>Actions</h2>
  <button type="button" class="primary" style="width:100%" onclick="copyRefereePrompt(this, '/t/{slug}/c/{cid}/referee-prompt')">Copy blind referee prompt</button>
  <div class="small muted" style="margin-top:6px">Or run <code>/autocrank-referee</code> in Claude Code or Antigravity.</div>
  {lock_action_html}
</div>"#
            ));
        }
    }

    // Bound Checks block
    let mut checks_html = String::new();
    for ch in &doc.frontmatter.checks {
        let rec = ev.and_then(|e| e.checks.get(&ch.id));
        let kind_label = match ch.kind {
            CheckKind::Falsification => "Falsification",
            CheckKind::Sanity => "Sanity (non-proving)",
            CheckKind::FormalProof => "Formal (Lean 4)",
        };
        let status_html = match rec {
            None => r#"<span class="badge muted">Unrun</span>"#.to_string(),
            Some(r) if !is_check_receipt_current(td, ch, r, &st.merkle_hash) => {
                format!(
                    r#"<span class="badge warning">Stale ({})</span>"#,
                    if r.passed { "pass" } else { "fail" }
                )
            }
            Some(r) if r.passed => r#"<span class="badge success">PASS</span>"#.to_string(),
            Some(_) => r#"<span class="badge error">FAIL</span>"#.to_string(),
        };
        let run_btn = if mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"<form method="post" action="/t/{slug}/c/{cid}/run-check" style="display:inline">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="check_id" value="{chid}" />
  <button type="submit">Run</button>
</form>"#,
                csrf = escape_html(csrf_token),
                chid = escape_html(&ch.id)
            )
        };
        let lean_block = rec
            .and_then(|r| {
                if r.lean_axioms.is_none() && r.lean_signature.is_none() {
                    return None;
                }
                let mut s = String::new();
                if let Some(ref ax) = r.lean_axioms {
                    s.push_str(&format!(
                        r#"<div class="small muted" style="margin-top:4px">Axioms: <code>{}</code></div>"#,
                        escape_html(&ax.join(", "))
                    ));
                }
                if let Some(ref sig) = r.lean_signature {
                    s.push_str(&format!(
                        r#"<pre class="log-out" style="margin-top:4px;border:1px solid var(--border);border-radius:4px;font-size:11px">{}</pre>"#,
                        escape_html(sig)
                    ));
                }
                Some(s)
            })
            .unwrap_or_default();
        let tail_block = rec
            .filter(|r| !r.stdout_tail.trim().is_empty() || !r.stderr_tail.trim().is_empty())
            .map(|r| {
                let txt = if r.stderr_tail.trim().is_empty() {
                    r.stdout_tail.trim().to_string()
                } else {
                    format!(
                        "{}\n--- stderr ---\n{}",
                        r.stdout_tail.trim(),
                        r.stderr_tail.trim()
                    )
                };
                format!(
                    r#"<details style="margin-top:4px"><summary class="small muted" style="cursor:pointer">Output (exit {}, {}ms)</summary><pre class="log-out" style="margin-top:4px;border:1px solid var(--border);border-radius:4px;font-size:11px;max-height:180px">{}</pre></details>"#,
                    r.exit_code,
                    r.duration_ms,
                    escape_html(&txt)
                )
            })
            .unwrap_or_default();

        checks_html.push_str(&format!(
            r#"<div class="check-row">
  <div style="display:flex;justify-content:space-between;align-items:center;gap:6px">
    <strong>{kind_label}</strong>
    <div style="display:flex;gap:6px;align-items:center">{status_html}{run_btn}</div>
  </div>
  <div class="muted" style="margin-top:2px;word-break:break-all"><code>{path}</code>{target}</div>
  {lean_block}
  {tail_block}
</div>"#,
            path = escape_html(&ch.path),
            target = ch
                .target
                .as_ref()
                .map(|t| format!(" :: <code>{}</code>", escape_html(t)))
                .unwrap_or_default(),
        ));
    }
    if checks_html.is_empty() {
        checks_html.push_str(r#"<div class="small muted">No checks bound in frontmatter.</div>"#);
    }

    // Referee & Sign-off block
    let mut ref_html = String::new();
    let precheck = run_referee_prechecks(ws, td, eval, cid_raw);
    if !precheck.blockers.is_empty() || !precheck.warnings.is_empty() {
        let mut items = String::new();
        for b in &precheck.blockers {
            items.push_str(&format!(
                r#"<li style="color:var(--error)"><strong>{}</strong>: {}</li>"#,
                escape_html(b.code),
                escape_html(&b.message)
            ));
        }
        for w in &precheck.warnings {
            items.push_str(&format!(
                r#"<li style="color:var(--warning)"><strong>{}</strong>: {}</li>"#,
                escape_html(w.code),
                escape_html(&w.message)
            ));
        }
        let alert_cls = if precheck.has_blockers() {
            "error"
        } else {
            "warning"
        };
        ref_html.push_str(&format!(
            r#"<details class="alert inline {alert_cls}" style="margin-bottom:8px"{open}>
  <summary style="cursor:pointer;font-weight:600">Pre-check: {nb} blocker(s), {nw} warning(s)</summary>
  <ul class="small" style="margin:6px 0 0 16px;padding:0">{items}</ul>
</details>"#,
            open = if precheck.has_blockers() { " open" } else { "" },
            nb = precheck.blockers.len(),
            nw = precheck.warnings.len(),
        ));
    }
    if let Some(r) = ev.and_then(|e| e.referee.as_ref()) {
        if st.referee_stale {
            ref_html.push_str(&format!(
                r#"<div class="alert inline warning">Outdated: bound to <code>{}</code>, current hash is <code>{}</code>.</div>"#,
                escape_html(&r.claim_hash[..7.min(r.claim_hash.len())]),
                escape_html(&st.short_hash)
            ));
        }
        ref_html.push_str(&format!(
            r#"<div style="display:flex;justify-content:space-between;gap:8px;margin-bottom:4px;font-size:12px">
  <strong>Verdict: {}</strong>
  <span class="muted">{}</span>
</div>
<div class="small" style="white-space:pre-wrap;margin-bottom:8px">{}</div>"#,
            r.verdict,
            escape_html(&r.reviewer),
            escape_html(&r.notes)
        ));
    } else {
        ref_html.push_str(
            r#"<div class="small muted" style="margin-bottom:8px">No referee record yet.</div>"#,
        );
    }

    if let Some(hs) = ev.and_then(|e| e.human_signoff.as_ref()) {
        let hs_label = if st.human_current {
            format!("Signed on <code>{}</code>", escape_html(&st.short_hash))
        } else {
            "Invalidated by edit".to_string()
        };
        ref_html.push_str(&format!(
            r#"<div class="small muted" style="padding-top:6px;border-top:1px solid var(--border)">Human sign-off: {hs_label}{}</div>"#,
            if hs.note.is_empty() {
                String::new()
            } else {
                format!(" ({})", escape_html(&hs.note))
            }
        ));
    }

    if !mode.is_read_only() {
        let mut override_warns = Vec::new();
        if !st.referee_current {
            override_warns.push("no current referee pass");
        }
        if st.has_failed_check {
            override_warns.push("a bound check failed");
        }
        if !st.taints.is_empty() {
            override_warns.push("upstream/source taint present");
        }
        let warn_box = if override_warns.is_empty() {
            String::new()
        } else {
            format!(
                r#"<div class="alert inline warning">Override: {}. Badge stays tainted until cleared.</div>"#,
                override_warns.join(", ")
            )
        };
        ref_html.push_str(&format!(
            r#"<details style="margin-top:8px;padding-top:8px;border-top:1px solid var(--border)">
  <summary class="small" style="cursor:pointer;font-weight:600">Verify (human sign-off)</summary>
  {warn_box}
  <form method="post" action="/t/{slug}/c/{cid}/verify" class="form-stack" style="margin-top:6px">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="text" name="note" placeholder="{ph}" {req_attr} />
    <button type="submit" class="primary">Stamp sign-off ({h})</button>
  </form>
</details>
<details style="margin-top:8px;padding-top:8px;border-top:1px solid var(--border)">
  <summary class="small muted" style="cursor:pointer">Record manual referee verdict</summary>
  <form method="post" action="/t/{slug}/c/{cid}/referee" class="form-stack" style="margin-top:6px">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="verdict">
      <option value="PASS">PASS</option>
      <option value="GAP">GAP</option>
      <option value="FAIL">FAIL</option>
      <option value="AUTO">Auto-parse pasted verdict</option>
    </select>
    <input type="text" name="reviewer" value="human" required />
    <textarea name="notes" rows="3" required placeholder="Findings..."></textarea>
    <button type="submit">Record verdict</button>
  </form>
</details>
<details style="margin-top:8px;padding-top:8px;border-top:1px solid var(--border)">
  <summary class="small muted" style="cursor:pointer">Lifecycle: <code>{lc}</code></summary>
  <form method="post" action="/t/{slug}/c/{cid}/lifecycle" style="display:flex;gap:6px;margin-top:6px">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="lifecycle" aria-label="Claim lifecycle" style="flex:1;min-width:0">
      <option value="active"{lc_act}>active</option>
      <option value="parked"{lc_prk}>parked</option>
      <option value="superseded"{lc_sup}>superseded</option>
      <option value="abandoned"{lc_abn}>abandoned</option>
    </select>
    <button type="submit">Update</button>
  </form>
</details>"#,
            csrf = escape_html(csrf_token),
            h = escape_html(&st.short_hash),
            lc = doc.frontmatter.lifecycle,
            lc_act = if doc.frontmatter.lifecycle == Lifecycle::Active { " selected" } else { "" },
            lc_prk = if doc.frontmatter.lifecycle == Lifecycle::Parked { " selected" } else { "" },
            lc_sup = if doc.frontmatter.lifecycle == Lifecycle::Superseded { " selected" } else { "" },
            lc_abn = if doc.frontmatter.lifecycle == Lifecycle::Abandoned { " selected" } else { "" },
            ph = if override_warns.is_empty() {
                "Optional sign-off note"
            } else {
                "Override reason (required)"
            },
            req_attr = if override_warns.is_empty() {
                ""
            } else {
                "required"
            },
        ));
    }

    // Premises & Impact block: readable titles, inline KaTeX excerpts, modal-confirmed Unlink (zero inline × buttons)
    let mut deps_html = String::new();
    let csrf_esc = escape_html(csrf_token);
    let make_unlink_form = |field: &str, val: &str, kind_lbl: &str, display_lbl: &str| -> String {
        if mode.is_read_only() {
            return String::new();
        }
        format!(
            r#"<form method="post" action="/t/{slug}/c/{cid}/links" class="unlink-form" data-unlink-kind="{kind}" data-unlink-label="{disp}" style="display:inline">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="hidden" name="field" value="{field}" />
  <input type="hidden" name="value" value="{v}" />
  <input type="hidden" name="op" value="remove" />
  <button type="submit" class="btn-unlink">Unlink</button>
</form>"#,
            kind = escape_html(kind_lbl),
            disp = escape_html(display_lbl),
            v = escape_html(val),
        )
    };

    // 1. Upstream cards (local and cross-thread, by human title + derived badge)
    if !doc.frontmatter.deps.is_empty() {
        deps_html
            .push_str(r#"<div class="small muted" style="margin-bottom:4px">Upstream cards</div>"#);
        for d in &doc.frontmatter.deps {
            let (dep_t, dep_c) = parse_card_ref(&td.slug, d);
            if let (Some(dc), Some(dst)) = (ws.card(dep_t, dep_c), ws_eval.card(dep_t, dep_c)) {
                let disp_title = if dep_t != td.slug {
                    format!("{dep_t}: {}", dc.frontmatter.title)
                } else {
                    dc.frontmatter.title.clone()
                };
                let unlink = make_unlink_form("deps", d, "upstream card", &disp_title);
                let foot = if unlink.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="premise-foot">{unlink}</div>"#)
                };
                let thread_prefix = if dep_t != td.slug {
                    format!(r#"<span class="scope-pill">{}/</span>"#, escape_html(dep_t))
                } else {
                    String::new()
                };
                let ktag = dc
                    .frontmatter
                    .kind
                    .short_badge()
                    .map(|b| format!(r#"<span class="kind-pill">{b}</span>"#))
                    .unwrap_or_default();
                deps_html.push_str(&format!(
                    r#"<div class="premise-item">
  <div class="link-row">
    <a href="/t/{dt}/c/{dc}" style="font-weight:500">{thread_prefix}{ktag}{title}</a>
    <span class="badge {bcls}">{lbl}</span>
  </div>
  {foot}
</div>"#,
                    dt = escape_html(dep_t),
                    dc = escape_html(dep_c),
                    title = escape_html(&dc.frontmatter.title),
                    bcls = badge_class(dst.tone),
                    lbl = escape_html(&dst.label),
                ));
            } else {
                let unlink = make_unlink_form("deps", d, "upstream card", d);
                let foot = if unlink.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="premise-foot">{unlink}</div>"#)
                };
                deps_html.push_str(&format!(
                    r#"<div class="premise-item"><div class="link-row"><span style="color:var(--error)"><code>{}</code> (missing)</span></div>{foot}</div>"#,
                    escape_html(d)
                ));
            }
        }
    }

    // 2. Cited sources & inline expandable excerpts
    if !doc.frontmatter.sources.is_empty() {
        deps_html.push_str(r#"<div class="small muted" style="margin:10px 0 4px">Cited sources &amp; excerpts</div>"#);
        for raw_ref in &doc.frontmatter.sources {
            let (sid, ex_opt) = parse_source_ref(raw_ref);

            if let Some(ex) = ex_opt {
                if let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) {
                    let bcls = if ex_doc.frontmatter.status == ExcerptStatus::Verified {
                        "success"
                    } else {
                        "warning"
                    };
                    let ex_rendered = render_markdown_with_math(&ex_doc.body);
                    let src_cit = ws
                        .library
                        .index
                        .sources
                        .get(sid)
                        .map_or(sid, |s| s.citation.as_str());
                    let unlink = make_unlink_form(
                        "sources",
                        raw_ref,
                        "cited excerpt",
                        &ex_doc.frontmatter.title,
                    );
                    deps_html.push_str(&format!(
                        r#"<div class="premise-item">
  <div class="link-row">
    <a href="/library/{s}/e/{e}" style="font-weight:500">{t}</a>
    <span class="badge {bcls}">{st}</span>
  </div>
  <div class="small muted">{cit}</div>
  <details style="margin-top:4px">
    <summary class="small" style="cursor:pointer;color:var(--link)">Read excerpt inline</summary>
    <div class="excerpt-inline">{ex_rendered}
      <div class="conv-foot">
        <a href="/library/{s}/e/{e}">Open side-by-side PDF verifier &rarr;</a>
        {unlink}
      </div>
    </div>
  </details>
</div>"#,
                        s = escape_html(sid),
                        e = escape_html(ex),
                        t = escape_html(&ex_doc.frontmatter.title),
                        st = ex_doc.frontmatter.status.label(),
                        cit = escape_html(src_cit),
                    ));
                } else {
                    let unlink = make_unlink_form("sources", raw_ref, "cited excerpt", raw_ref);
                    let foot = if unlink.is_empty() {
                        String::new()
                    } else {
                        format!(r#"<div class="premise-foot">{unlink}</div>"#)
                    };
                    deps_html.push_str(&format!(
                        r#"<div class="premise-item"><div class="link-row"><span style="color:var(--error)"><code>{}</code> (missing excerpt)</span></div>{foot}</div>"#,
                        escape_html(raw_ref)
                    ));
                }
            } else if let Some(ls) = ws.library.index.sources.get(sid) {
                let bcls = if ls.provenance.is_tainted() {
                    "warning"
                } else {
                    "muted"
                };
                let unlink = make_unlink_form("sources", raw_ref, "cited source", &ls.citation);
                let foot = if unlink.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="premise-foot">{unlink}</div>"#)
                };
                deps_html.push_str(&format!(
                    r#"<div class="premise-item">
  <div class="link-row">
    <a href="/library/{s}" style="font-weight:500">{cit}</a>
    <span class="badge {bcls}">{prov}</span>
  </div>
  {foot}
</div>"#,
                    s = escape_html(sid),
                    cit = escape_html(&ls.citation),
                    prov = ls.provenance.label(),
                ));
            } else if let Some(ts) = td.sources.sources.get(sid) {
                let bcls = if ts.provenance.is_tainted() {
                    "warning"
                } else {
                    "muted"
                };
                let unlink = make_unlink_form("sources", raw_ref, "cited source", &ts.citation);
                let foot = if unlink.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="premise-foot">{unlink}</div>"#)
                };
                deps_html.push_str(&format!(
                    r#"<div class="premise-item">
  <div class="link-row">
    <a href="/t/{slug}/ledger" style="font-weight:500">{cit}</a>
    <span class="badge {bcls}">{prov}</span>
  </div>
  {foot}
</div>"#,
                    cit = escape_html(&ts.citation),
                    prov = ts.provenance.label(),
                ));
            } else {
                let unlink = make_unlink_form("sources", raw_ref, "cited source", raw_ref);
                let foot = if unlink.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="premise-foot">{unlink}</div>"#)
                };
                deps_html.push_str(&format!(
                    r#"<div class="premise-item"><div class="link-row"><span style="color:var(--error)"><code>{}</code> (undefined)</span></div>{foot}</div>"#,
                    escape_html(raw_ref)
                ));
            }
        }
    }

    // 3. Conventions (thread-local + workspace shared; modal-confirmed Unlink inside expanded detail)
    if !doc.frontmatter.conventions.is_empty() {
        deps_html.push_str(
            r#"<div class="small muted" style="margin:12px 0 4px">Conventions</div><div class="conv-list">"#,
        );
        for k in &doc.frontmatter.conventions {
            let k_esc = escape_html(k);
            let unlink_form = make_unlink_form("conventions", k, "convention", k);
            if let Some((cv, is_shared)) = ws.resolve_convention(&td.slug, k) {
                let def_html = render_markdown_with_math(&cv.definition);
                let src_html = cv
                    .source_notation
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|sn| {
                        format!(
                            r#"<div class="conv-src">Source: {}</div>"#,
                            render_markdown_with_math(sn.trim())
                        )
                    })
                    .unwrap_or_default();
                let scope_tag = if is_shared {
                    r#" <span class="scope-pill">shared</span>"#
                } else {
                    ""
                };
                let anchor = if is_shared {
                    format!("shared-conv-{k_esc}")
                } else {
                    format!("conv-{k_esc}")
                };
                deps_html.push_str(&format!(
                    r#"<details class="conv-row">
  <summary class="conv-summary">
    <span class="conv-sym">{sym}</span>
    <span class="conv-key">{k_esc}{scope_tag}</span>
  </summary>
  <div class="conv-detail">
    <div class="conv-def">{def_html}</div>
    {src_html}
    <div class="conv-foot">
      <a href="/t/{slug}/ledger#{anchor}">View in ledger &rarr;</a>
      {unlink_form}
    </div>
  </div>
</details>"#,
                    sym = escape_html(&cv.symbol),
                ));
            } else {
                deps_html.push_str(&format!(
                    r#"<details class="conv-row">
  <summary class="conv-summary" style="color:var(--error)">
    <span class="conv-sym"><code>{k_esc}</code></span>
    <span class="conv-key">undefined</span>
  </summary>
  <div class="conv-detail">
    <div class="small muted">Not declared in <code>conventions.toml</code>.</div>
    <div class="conv-foot">
      <a href="/t/{slug}/ledger">Open ledger &rarr;</a>
      {unlink_form}
    </div>
  </div>
</details>"#,
                ));
            }
        }
        deps_html.push_str("</div>");
    }

    // 4. Downstream impact across ALL threads (only shown when other cards depend on this one)
    let mut downstream: Vec<(&str, &str, &ClaimDoc)> = Vec::new();
    for (ot_slug, otd) in &ws.threads {
        for (oid, other) in &otd.claims {
            if other
                .frontmatter
                .deps
                .iter()
                .any(|x| parse_card_ref(ot_slug, x) == (td.slug.as_str(), cid_raw))
            {
                downstream.push((ot_slug.as_str(), oid.as_str(), other));
            }
        }
    }
    if !downstream.is_empty() {
        deps_html.push_str(
            r#"<div class="small muted" style="margin:10px 0 4px">Used by (staled on edit)</div>"#,
        );
        for (ot_slug, oid, odoc) in downstream {
            let prefix = if ot_slug != td.slug {
                format!(
                    r#"<span class="scope-pill">{}/</span>"#,
                    escape_html(ot_slug)
                )
            } else {
                String::new()
            };
            deps_html.push_str(&format!(
                r#"<div class="small" style="margin:3px 0"><a href="/t/{ot}/c/{o}">{prefix}{t}</a></div>"#,
                ot = escape_html(ot_slug),
                o = escape_html(oid),
                t = escape_html(&odoc.frontmatter.title),
            ));
        }
    }

    if deps_html.is_empty() {
        deps_html.push_str(r#"<div class="small muted">No linked premises yet.</div>"#);
    }

    // Single quiet `+ Link premise` picker (local + cross-thread cards, excerpts/sources, shared + thread conventions)
    if !mode.is_read_only() {
        let mut optgroups = String::new();
        let existing_deps: std::collections::BTreeSet<CardKey> = doc
            .frontmatter
            .deps
            .iter()
            .map(|raw| {
                let (dt, dc) = parse_card_ref(&td.slug, raw);
                CardKey::new(dt, dc)
            })
            .collect();
        let dep_opts: String = td
            .claims
            .iter()
            .filter(|(k, _)| {
                k.as_str() != cid_raw
                    && !existing_deps.contains(&CardKey::new(&td.slug, k.as_str()))
            })
            .map(|(k, c)| {
                format!(
                    r#"<option value="deps:{k}">{t}</option>"#,
                    k = escape_html(k),
                    t = escape_html(&c.frontmatter.title)
                )
            })
            .collect();
        if !dep_opts.is_empty() {
            optgroups.push_str(&format!(
                r#"<optgroup label="Upstream cards (this thread)">{dep_opts}</optgroup>"#
            ));
        }

        let mut xdep_opts = String::new();
        for (ot_slug, otd) in &ws.threads {
            if ot_slug == &td.slug {
                continue;
            }
            for (ok, oc) in &otd.claims {
                if !existing_deps.contains(&CardKey::new(ot_slug.as_str(), ok.as_str())) {
                    xdep_opts.push_str(&format!(
                        r#"<option value="deps:{ot}/{ok}">{ot}: {t}</option>"#,
                        ot = escape_html(ot_slug),
                        ok = escape_html(ok),
                        t = escape_html(&oc.frontmatter.title)
                    ));
                }
            }
        }
        if !xdep_opts.is_empty() {
            optgroups.push_str(&format!(
                r#"<optgroup label="Upstream cards (other threads)">{xdep_opts}</optgroup>"#
            ));
        }

        let mut src_opts = String::new();
        for (sid, s) in &td.sources.sources {
            if !doc.frontmatter.sources.contains(sid) {
                src_opts.push_str(&format!(
                    r#"<option value="sources:{sid}">{sid} — {cit}</option>"#,
                    sid = escape_html(sid),
                    cit = escape_html(&s.citation)
                ));
            }
        }
        for (sid, ls) in &ws.library.index.sources {
            if let Some(ex_map) = ws.library.excerpts.get(sid) {
                for (ex, ex_doc) in ex_map {
                    let full = format!("{sid}#{ex}");
                    if !doc.frontmatter.sources.contains(&full) {
                        src_opts.push_str(&format!(
                            r#"<option value="sources:{full}">{full} — {t}</option>"#,
                            full = escape_html(&full),
                            t = escape_html(&ex_doc.frontmatter.title)
                        ));
                    }
                }
            }
            if !doc.frontmatter.sources.contains(sid) && !td.sources.sources.contains_key(sid) {
                src_opts.push_str(&format!(
                    r#"<option value="sources:{sid}">{sid} — {cit}</option>"#,
                    sid = escape_html(sid),
                    cit = escape_html(&ls.citation)
                ));
            }
        }
        if !src_opts.is_empty() {
            optgroups.push_str(&format!(
                r#"<optgroup label="Excerpts &amp; sources">{src_opts}</optgroup>"#
            ));
        }

        let conv_opts: String = ws
            .effective_conventions(&td.slug)
            .into_iter()
            .filter(|(k, _)| !doc.frontmatter.conventions.contains(k))
            .map(|(k, (_, is_shared, _))| {
                let lbl = if is_shared {
                    format!("{k} [shared]")
                } else {
                    k.clone()
                };
                format!(
                    r#"<option value="conventions:{k}">{lbl}</option>"#,
                    k = escape_html(&k),
                    lbl = escape_html(&lbl)
                )
            })
            .collect();
        if !conv_opts.is_empty() {
            optgroups.push_str(&format!(
                r#"<optgroup label="Conventions">{conv_opts}</optgroup>"#
            ));
        }

        if !optgroups.is_empty() {
            deps_html.push_str(&format!(
                r#"<details style="margin-top:10px">
  <summary class="small" style="cursor:pointer;color:var(--link)">+ Link premise</summary>
  <form method="post" action="/t/{slug}/c/{cid}/links" class="inline-picker">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    <input type="hidden" name="op" value="add" />
    <select name="packed" aria-label="Link premise">{optgroups}</select>
    <button type="submit">Add</button>
  </form>
</details>"#
            ));
        }
    }

    let right_rail = format!(
        r#"<aside class="right-rail">
  {blockers_block}
  {actions_block}
  <div class="rail-block">
    <h2>Bound checks</h2>
    {checks_html}
  </div>
  <div class="rail-block">
    <h2>Referee &amp; sign-off</h2>
    {ref_html}
  </div>
  <div class="rail-block">
    <h2>Premises &amp; impact</h2>
    {deps_html}
  </div>
</aside>"#
    );

    let body_inner =
        format!(r#"<div class="shell-3col">{left_rail}{center_pane}{right_rail}</div>"#);
    page_shell(
        ws,
        td,
        "workbench",
        &format!("{} — {}", doc.frontmatter.title, td.slug),
        mode,
        csrf_token,
        &body_inner,
    )
}

/// Note / Scratch editor inside the exact same 16:9 left-rail shell.
#[allow(clippy::too_many_arguments)]
pub fn render_notes_workbench(
    ws: &Workspace,
    td: &ThreadData,
    eval: &ThreadEvaluation,
    drivers: &DriversFile,
    selected_file: Option<&str>,
    flash: Option<&str>,
    active_job: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let active_note = selected_file
        .and_then(|f| td.notes.iter().find(|n| n.slug == f))
        .or_else(|| td.notes.first());
    let active_slug = active_note.map(|n| n.slug.as_str());
    let left_rail = render_left_rail(td, eval, None, active_slug, "all", false, mode, csrf_token);
    let slug = escape_html(&td.slug);

    let flash_html = flash
        .map(|m| format!(r#"<div class="alert success">{}</div>"#, escape_html(m)))
        .unwrap_or_default();

    let job_stream_html = active_job
        .map(|jid| {
            format!(
                r#"<div class="rail-block">
  <h2>Live job output</h2>
  <pre id="note-job-log" class="log-out" style="max-height:220px;border:1px solid var(--border);border-radius:4px">Streaming...</pre>
  <script>
    (function () {{
      var pre = document.getElementById("note-job-log");
      pre.textContent = "";
      var es = new EventSource("/api/jobs/{jid}/stream");
      es.onmessage = function (e) {{
        pre.textContent += e.data + "\n";
        pre.scrollTop = pre.scrollHeight;
        if (e.data.indexOf("[done]") === 0) {{ es.close(); }}
      }};
      es.onerror = function () {{ es.close(); }};
    }})();
  </script>
</div>"#,
                jid = escape_html(jid)
            )
        })
        .unwrap_or_default();

    let (title_str, center_main) = if let Some(note) = active_note {
        let f_esc = escape_html(&note.slug);
        if note.is_tex {
            let pdf_rel = format!(
                "notes/{}",
                std::path::Path::new(&note.slug)
                    .with_extension("pdf")
                    .to_string_lossy()
            );
            let pdf_esc = escape_html(&pdf_rel);
            let compile_btn = if mode.is_read_only() {
                String::new()
            } else {
                format!(
                    r##"<button type="button" hx-post="/t/{slug}/compile-pdf" hx-vals='{{"source":"notes/{f_esc}"}}' hx-target="#note-pdf-msg">Compile TeX</button>"##
                )
            };
            let editor_col = if mode.is_read_only() {
                format!(
                    r#"<div class="ws-editor-col"><pre class="log-out">{}</pre></div>"#,
                    escape_html(&note.raw_text)
                )
            } else {
                format!(
                    r#"<form method="post" action="/t/{slug}/notes/save" class="ws-editor-col">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="file" value="{f_esc}" />
  <div class="col-bar">
    <span><code>notes/{f_esc}</code></span>
    <div style="display:flex;gap:6px">{compile_btn}<button type="submit" class="primary">Save .tex</button></div>
  </div>
  <textarea name="raw_text" class="code-ed" spellcheck="false">{raw}</textarea>
</form>"#,
                    csrf = escape_html(csrf_token),
                    raw = escape_html(&note.raw_text)
                )
            };
            let pdf_exists = td.dir.join(&pdf_rel).is_file();
            let pdf_view = if pdf_exists {
                format!(
                    r#"<iframe class="pdf-frame" style="flex:1;height:100%" src="/t/{slug}/pdf/{pdf_esc}" title="LaTeX PDF preview"></iframe>"#
                )
            } else {
                format!(
                    r#"<div style="flex:1;display:flex;align-items:center;justify-content:center;padding:32px;background:var(--bg)">
  <div style="max-width:420px;text-align:center">
    <div style="font-weight:600;margin-bottom:6px">No compiled PDF yet</div>
    <div class="small muted">Click <strong>Compile TeX</strong> to build <code>{pdf_esc}</code> (requires <code>pdflatex</code> or <code>typst</code> in PATH, e.g. inside <code>nix develop</code>).</div>
  </div>
</div>"#
                )
            };
            (
                note.slug.clone(),
                format!(
                    r#"<div class="split-workspace">
  {editor_col}
  <div style="display:flex;flex-direction:column;min-width:0">
    <div class="col-bar"><span>PDF preview</span><span id="note-pdf-msg" class="small"></span></div>
    {pdf_view}
  </div>
</div>"#
                ),
            )
        } else {
            let rendered = render_markdown_with_math(&note.raw_text);
            let body = if mode.is_read_only() {
                format!(
                    r#"<div id="split-ws" class="split-workspace" data-view-mode="preview" data-readonly="1">
  <div class="ws-preview-col"><div class="prose">{rendered}</div></div>
</div>"#
                )
            } else {
                format!(
                    r##"<form method="post" action="/t/{slug}/notes/save" id="split-ws" class="split-workspace" data-view-mode="split">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="file" value="{f_esc}" />
  <div class="ws-editor-col">
    <div class="col-bar"><span><code>notes/{f_esc}</code></span><button type="submit" class="primary">Save</button></div>
    <textarea name="raw_text" class="code-ed" spellcheck="false"
      hx-post="/t/{slug}/api/preview-md"
      hx-trigger="keyup changed delay:250ms"
      hx-target="#note-preview-body"
      hx-swap="innerHTML">{raw}</textarea>
  </div>
  <div class="ws-preview-col"><div id="note-preview-body" class="prose">{rendered}</div></div>
</form>"##,
                    csrf = escape_html(csrf_token),
                    raw = escape_html(&note.raw_text),
                )
            };
            (note.slug.clone(), body)
        }
    } else {
        (
            "Notes".to_string(),
            r#"<div style="padding:28px" class="muted">No notes in this thread yet.</div>"#
                .to_string(),
        )
    };

    let manuscript_block = if let Some(note) =
        active_note.filter(|n| n.is_tex || n.slug.ends_with(".typ"))
    {
        let rel_path = format!("notes/{}", note.slug);
        let cur_hash = sha256_file(&td.dir.join(&rel_path)).unwrap_or_default();
        let pre = run_manuscript_prechecks(&note.raw_text);
        let mut status_html = String::new();
        if pre.has_blockers() {
            let blist: String = pre
                .blockers
                .iter()
                .map(|b| {
                    format!(
                        "<li><code>{}</code>: {}</li>",
                        escape_html(&b.code),
                        escape_html(&b.message)
                    )
                })
                .collect();
            status_html.push_str(&format!(
                r#"<div class="alert inline error" style="margin-bottom:8px"><strong>Pre-check blockers:</strong><ul style="margin:4px 0 0 16px;padding:0">{blist}</ul></div>"#
            ));
        } else if !pre.warnings.is_empty() {
            let wlist: String = pre
                .warnings
                .iter()
                .map(|w| format!("<li>{}</li>", escape_html(&w.message)))
                .collect();
            status_html.push_str(&format!(
                r#"<div class="alert inline warning" style="margin-bottom:8px"><strong>Pre-check warnings:</strong><ul style="margin:4px 0 0 16px;padding:0">{wlist}</ul></div>"#
            ));
        }

        if let Some(rec) = load_manuscript_receipt(&ws.root, &td.slug, &rel_path) {
            let fresh = rec.file_hash == cur_hash;
            let bcls = if !fresh {
                "warning"
            } else {
                match rec.verdict {
                    ManuscriptVerdict::Pass => "success",
                    ManuscriptVerdict::NeedsRevision => "warning",
                    ManuscriptVerdict::Fail => "error",
                }
            };
            let lbl = if fresh {
                rec.verdict.to_string()
            } else {
                format!("Stale ({})", rec.verdict)
            };
            status_html.push_str(&format!(
                r#"<div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:6px">
  <span class="badge {bcls}">{lbl}</span>
  <span class="small muted">{rev}</span>
</div>"#,
                rev = escape_html(&rec.reviewer)
            ));
            if !rec.must_fix.is_empty() {
                let items: String = rec
                    .must_fix
                    .iter()
                    .map(|m| format!("<li>{}</li>", escape_html(m)))
                    .collect();
                status_html.push_str(&format!(
                    r#"<div class="small" style="color:var(--error);margin-bottom:6px"><strong>Must fix ({})</strong><ul style="margin:3px 0 0 16px;padding:0">{items}</ul></div>"#,
                    rec.must_fix.len()
                ));
            }
            if !rec.ignorable.is_empty() {
                let items: String = rec
                    .ignorable
                    .iter()
                    .map(|m| format!("<li>{}</li>", escape_html(m)))
                    .collect();
                status_html.push_str(&format!(
                    r#"<details style="margin-bottom:6px"><summary class="small muted" style="cursor:pointer">Ignorable notes ({})</summary><ul class="small muted" style="margin:4px 0 0 16px;padding:0">{items}</ul></details>"#,
                    rec.ignorable.len()
                ));
            }
        } else {
            status_html.push_str(r#"<div class="small muted" style="margin-bottom:8px">No whole-manuscript seam audit yet.</div>"#);
        }

        let verify_form = if mode.is_read_only() {
            String::new()
        } else {
            let runnable = runnable_drivers(drivers);
            if runnable.is_empty() {
                format!(
                    r#"<div class="small muted" style="margin-top:8px">No runnable CLI or API driver detected. Run <code>autocrank manuscript verify {slug} notes/{f} --driver &lt;driver&gt;</code> or check <code>autocrank doctor</code>.</div>"#,
                    f = escape_html(&note.slug),
                )
            } else {
                let default_ref = ws.config.default_referee_driver.as_deref().unwrap_or("");
                let opts: String = runnable
                    .iter()
                    .map(|(name, _)| {
                        let sel = if *name == default_ref {
                            " selected"
                        } else {
                            ""
                        };
                        format!(
                            r#"<option value="{n}"{sel}>{n}</option>"#,
                            n = escape_html(name)
                        )
                    })
                    .collect();
                format!(
                    r#"<form method="post" action="/t/{slug}/manuscript/verify" style="display:flex;gap:6px;margin-top:8px">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="file" value="{f}" />
  <select name="driver" style="flex:1;min-width:0">{opts}</select>
  <button type="submit" class="primary">Verify seams</button>
</form>"#,
                    csrf = escape_html(csrf_token),
                    f = escape_html(&note.slug),
                )
            }
        };

        format!(
            r#"<div class="rail-block">
  <h2>Manuscript seam audit</h2>
  <div class="small muted" style="margin-bottom:8px">Standalone whole-document check (no claim-card side context).</div>
  {status_html}
  {verify_form}
</div>"#
        )
    } else {
        String::new()
    };

    let promote_block = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<div class="rail-block">
  <h2>Promote to card</h2>
  <form method="post" action="/t/{slug}/cards/new" class="form-stack">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="kind" aria-label="Card kind">
      <option value="claim">Claim (theorem / lemma)</option>
      <option value="definition">Definition (setup / construction)</option>
      <option value="example">Example (worked case / script)</option>
    </select>
    <input type="text" name="title" placeholder="Card title..." required />
    <button type="submit" class="primary">Create card</button>
  </form>
</div>"#,
            csrf = escape_html(csrf_token)
        )
    };

    let note_view_toggle = if active_note.is_some_and(|n| !n.is_tex) && !mode.is_read_only() {
        r#"<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
  <div class="seg" role="group" aria-label="Editor view mode">
    <button type="button" data-mode-btn="split" class="active" onclick="setViewMode('split')">Split</button>
    <button type="button" data-mode-btn="preview" onclick="setViewMode('preview')">Preview</button>
    <button type="button" data-mode-btn="edit" onclick="setViewMode('edit')">Edit</button>
  </div>
</div>"#
    } else {
        ""
    };

    let body_inner = format!(
        r#"<div class="shell-3col">
  {left_rail}
  <section class="center-pane">
    <button type="button" class="rail-edge rail-edge-left" data-rail-btn="left" onclick="toggleRail('left')" aria-label="Toggle cards sidebar" title="Toggle cards sidebar ([)"><span aria-hidden="true">&#8249;</span></button>
    <button type="button" class="rail-edge rail-edge-right" data-rail-btn="right" onclick="toggleRail('right')" aria-label="Toggle inspector sidebar" title="Toggle inspector sidebar (])"><span aria-hidden="true">&#8250;</span></button>
    <div class="center-head">
      <div>
        <div class="small muted">Outside Merkle state machine</div>
        <h1>{title_esc}</h1>
      </div>
      {note_view_toggle}
    </div>
    <div id="sync-banner" class="sync-banner">
      <span>Workspace changed on disk while editing.</span>
      <button type="button" onclick="reloadPreservingScroll()">Reload</button>
    </div>
    {flash_html}
    <div class="center-body">{center_main}</div>
  </section>
  <aside class="right-rail">
    {job_stream_html}
    {manuscript_block}
    {promote_block}
    <div class="rail-block">
      <h2>About notes</h2>
      <div class="small muted">Use <code>notes/*.md</code> for scratch thoughts and reading summaries, or <code>notes/*.tex</code> for full LaTeX proofs linked via <code>proof_file</code>.</div>
    </div>
  </aside>
</div>"#,
        title_esc = escape_html(&title_str)
    );

    page_shell(
        ws,
        td,
        "workbench",
        &format!("{} — {}", title_str, td.slug),
        mode,
        csrf_token,
        &body_inner,
    )
}

pub fn render_ledger_page(
    ws: &Workspace,
    td: &ThreadData,
    flash: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let slug = escape_html(&td.slug);
    let csrf = escape_html(csrf_token);
    let flash_html = flash
        .map(|m| {
            format!(
                r#"<div class="alert success" style="margin-bottom:14px">{}</div>"#,
                escape_html(m)
            )
        })
        .unwrap_or_default();

    let conv_colspan = if mode.is_read_only() { 5 } else { 6 };
    let conv_action_th = if mode.is_read_only() {
        ""
    } else {
        "<th>Actions</th>"
    };

    // 1. Shared workspace-root conventions (`conventions.toml`)
    let mut shared_rows = String::new();
    for (key, cv) in &ws.conventions.symbols {
        let k_esc = escape_html(key);
        let shadowed = td.conventions.symbols.contains_key(key);
        let shadow_tag = if shadowed {
            r#" <span class="badge warning" title="Overridden by thread conventions.toml">shadowed in thread</span>"#
        } else {
            ""
        };
        let mut used: Vec<(String, String)> = Vec::new();
        for (ot_slug, otd) in &ws.threads {
            for (oid, oc) in &otd.claims {
                if oc.frontmatter.conventions.iter().any(|x| x == key) {
                    used.push((ot_slug.clone(), oid.clone()));
                }
            }
        }
        let macro_col = cv.katex_macro.as_ref().map_or_else(
            || r#"<span class="muted">None</span>"#.into(),
            |(k, v)| format!("<code>{} &rarr; {}</code>", escape_html(k), escape_html(v)),
        );
        let macro_val = cv
            .katex_macro
            .as_ref()
            .map(|(k, v)| format!("{k}={v}"))
            .unwrap_or_default();
        let src_note_html = cv
            .source_notation
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| {
                format!(
                    r#"<div class="small muted" style="margin-top:4px">Source notation: {}</div>"#,
                    render_markdown_with_math(s.trim())
                )
            })
            .unwrap_or_default();
        let action_col = if mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"<td>
  <details>
    <summary class="small" style="cursor:pointer;color:var(--link)">Edit</summary>
    <form method="post" action="/t/{slug}/conventions/save" class="form-stack" style="margin-top:6px;min-width:250px">
      <input type="hidden" name="csrf" value="{csrf}" />
      <input type="hidden" name="scope" value="shared" />
      <input type="hidden" name="key" value="{k_esc}" />
      <input type="text" name="symbol" value="{sym_v}" placeholder="Symbol (e.g. $G$)" required />
      <textarea name="definition" rows="2" required>{def_v}</textarea>
      <input type="text" name="source_notation" value="{src_v}" placeholder="Source paper notation (optional)" />
      <input type="text" name="katex_macro" value="{mac_v}" placeholder="KaTeX macro e.g. \cO=\mathcal{{O}}" />
      <button type="submit" class="primary">Save shared</button>
    </form>
  </details>
</td>"#,
                sym_v = escape_html(&cv.symbol),
                def_v = escape_html(&cv.definition),
                src_v = escape_html(cv.source_notation.as_deref().unwrap_or("")),
                mac_v = escape_html(&macro_val),
            )
        };
        let used_html = if used.is_empty() {
            "unused".into()
        } else {
            used.iter()
                .map(|(ot, u)| {
                    let lbl = if ot == &td.slug {
                        u.clone()
                    } else {
                        format!("{ot}/{u}")
                    };
                    format!(
                        r#"<a href="/t/{ot}/c/{u}"><code>{lbl}</code></a>"#,
                        ot = escape_html(ot),
                        u = escape_html(u),
                        lbl = escape_html(&lbl)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        shared_rows.push_str(&format!(
            r#"<tr id="shared-conv-{k_esc}">
  <td><code>{k_esc}</code>{shadow_tag}</td>
  <td>{sym}</td>
  <td>{def}{src_note_html}</td>
  <td>{macro_col}</td>
  <td class="muted">{used_html}</td>
  {action_col}
</tr>"#,
            sym = render_markdown_with_math(&cv.symbol),
            def = render_markdown_with_math(&cv.definition),
        ));
    }
    if shared_rows.is_empty() {
        shared_rows.push_str(&format!(
            r#"<tr><td colspan="{conv_colspan}" class="muted" style="text-align:center;padding:14px">No workspace-wide shared conventions in <code>conventions.toml</code> yet.</td></tr>"#
        ));
    }
    let add_shared_pop = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<details class="pop-wrap">
  <summary class="btn">+ Add shared convention</summary>
  <div class="pop-menu pop-right" style="min-width:340px">
    <form method="post" action="/t/{slug}/conventions/save" class="form-stack">
      <input type="hidden" name="csrf" value="{csrf}" />
      <input type="hidden" name="scope" value="shared" />
      <input type="text" name="key" placeholder="Key slug (e.g. g_grp)" required />
      <input type="text" name="symbol" placeholder="Symbol (e.g. $G$)" required />
      <textarea name="definition" rows="2" placeholder="Definition shared across all threads (KaTeX supported)" required></textarea>
      <input type="text" name="source_notation" placeholder="Source notation (optional)" />
      <input type="text" name="katex_macro" placeholder="KaTeX macro (optional, e.g. \cO=\mathcal{{O}})" />
      <button type="submit" class="primary">Save shared convention</button>
    </form>
  </div>
</details>"#
        )
    };

    // 2. Thread-local conventions (`threads/<slug>/conventions.toml`)
    let mut conv_rows = String::new();
    for (key, cv) in &td.conventions.symbols {
        let k_esc = escape_html(key);
        let overrides_tag = if ws.conventions.symbols.contains_key(key) {
            r#" <span class="scope-pill">overrides shared</span>"#
        } else {
            ""
        };
        let used: Vec<&str> = td
            .claims
            .iter()
            .filter(|(_, c)| c.frontmatter.conventions.iter().any(|x| x == key))
            .map(|(id, _)| id.as_str())
            .collect();
        let macro_col = cv.katex_macro.as_ref().map_or_else(
            || r#"<span class="muted">None</span>"#.into(),
            |(k, v)| format!("<code>{} &rarr; {}</code>", escape_html(k), escape_html(v)),
        );
        let macro_val = cv
            .katex_macro
            .as_ref()
            .map(|(k, v)| format!("{k}={v}"))
            .unwrap_or_default();
        let src_note_html = cv
            .source_notation
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| {
                format!(
                    r#"<div class="small muted" style="margin-top:4px">Source notation: {}</div>"#,
                    render_markdown_with_math(s.trim())
                )
            })
            .unwrap_or_default();
        let action_col = if mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"<td>
  <details>
    <summary class="small" style="cursor:pointer;color:var(--link)">Edit</summary>
    <form method="post" action="/t/{slug}/conventions/save" class="form-stack" style="margin-top:6px;min-width:250px">
      <input type="hidden" name="csrf" value="{csrf}" />
      <input type="hidden" name="key" value="{k_esc}" />
      <input type="text" name="symbol" value="{sym_v}" placeholder="Symbol (e.g. $L$)" required />
      <textarea name="definition" rows="2" required>{def_v}</textarea>
      <input type="text" name="source_notation" value="{src_v}" placeholder="Source paper notation (optional)" />
      <input type="text" name="katex_macro" value="{mac_v}" placeholder="KaTeX macro e.g. \cO=\mathcal{{O}}" />
      <button type="submit" class="primary">Save</button>
    </form>
  </details>
</td>"#,
                sym_v = escape_html(&cv.symbol),
                def_v = escape_html(&cv.definition),
                src_v = escape_html(cv.source_notation.as_deref().unwrap_or("")),
                mac_v = escape_html(&macro_val),
            )
        };
        conv_rows.push_str(&format!(
            r#"<tr id="conv-{k_esc}">
  <td><code>{k_esc}</code>{overrides_tag}</td>
  <td>{sym}</td>
  <td>{def}{src_note_html}</td>
  <td>{macro_col}</td>
  <td class="muted">{used}</td>
  {action_col}
</tr>"#,
            sym = render_markdown_with_math(&cv.symbol),
            def = render_markdown_with_math(&cv.definition),
            used = if used.is_empty() {
                "unused".into()
            } else {
                used.iter()
                    .map(|u| {
                        format!(
                            r#"<a href="/t/{slug}/c/{u}"><code>{u}</code></a>"#,
                            u = escape_html(u)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ));
    }
    if conv_rows.is_empty() {
        conv_rows.push_str(&format!(
            r#"<tr><td colspan="{conv_colspan}" class="muted" style="text-align:center;padding:18px">No thread-local conventions defined in <code>threads/{slug}/conventions.toml</code> yet.</td></tr>"#
        ));
    }
    let add_conv_pop = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<details class="pop-wrap">
  <summary class="btn">+ Add thread convention</summary>
  <div class="pop-menu pop-right" style="min-width:340px">
    <form method="post" action="/t/{slug}/conventions/save" class="form-stack">
      <input type="hidden" name="csrf" value="{csrf}" />
      <input type="text" name="key" placeholder="Key slug (e.g. split_field)" required />
      <input type="text" name="symbol" placeholder="Symbol (e.g. $L$)" required />
      <textarea name="definition" rows="2" placeholder="Definition (KaTeX supported)" required></textarea>
      <input type="text" name="source_notation" placeholder="Source notation (optional, e.g. D in kott5 §8)" />
      <input type="text" name="katex_macro" placeholder="KaTeX macro (optional, e.g. \cO=\mathcal{{O}})" />
      <button type="submit" class="primary">Save convention</button>
    </form>
  </div>
</details>"#
        )
    };

    let mut src_rows = String::new();
    for (sid, s) in &td.sources.sources {
        let bcls = if s.provenance.is_tainted() {
            "warning"
        } else {
            "muted"
        };
        let action_col = if let Some(ref p) = s.path {
            if p.ends_with(".pdf") {
                format!(
                    r#"<div>{}</div><a href="/t/{slug}/pdf/{p}" target="_blank">Open PDF in browser</a>"#,
                    escape_html(&s.ref_note),
                    p = escape_html(p)
                )
            } else {
                format!(
                    "{} (<code>{}</code>)",
                    escape_html(&s.ref_note),
                    escape_html(p)
                )
            }
        } else {
            escape_html(&s.ref_note)
        };
        src_rows.push_str(&format!(
            r#"<tr>
  <td><code>{sid}</code></td>
  <td>{cit}</td>
  <td><span class="badge {bcls}">{prov}</span></td>
  <td>{act}</td>
</tr>"#,
            sid = escape_html(sid),
            cit = escape_html(&s.citation),
            prov = s.provenance.label(),
            act = action_col,
        ));
    }
    if src_rows.is_empty() {
        src_rows.push_str(
            r#"<tr><td colspan="4" class="muted" style="text-align:center;padding:18px">No load-bearing sources registered in <code>sources.toml</code> yet.</td></tr>"#,
        );
    }

    let body_inner = format!(
        r#"<div class="wide-page"><div class="wide-inner">
  {flash_html}
  <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;gap:12px;flex-wrap:wrap">
    <div>
      <h1 style="font-size:17px;margin:0">Shared workspace conventions</h1>
      <div class="small muted" style="margin-top:2px"><code>conventions.toml</code> &middot; inherited by all threads (thread conventions override on key collision)</div>
    </div>
    {add_shared_pop}
  </div>
  <div class="table-wrap" style="margin-bottom:28px">
    <table>
      <thead><tr><th>Key</th><th>Symbol</th><th>Definition</th><th>KaTeX macro</th><th>Used by</th>{conv_action_th}</tr></thead>
      <tbody>{shared_rows}</tbody>
    </table>
  </div>

  <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;gap:12px;flex-wrap:wrap">
    <div>
      <h1 style="font-size:17px;margin:0">Thread conventions</h1>
      <div class="small muted" style="margin-top:2px"><code>threads/{slug}/conventions.toml</code></div>
    </div>
    {add_conv_pop}
  </div>
  <div class="table-wrap" style="margin-bottom:28px">
    <table>
      <thead><tr><th>Key</th><th>Symbol</th><th>Definition</th><th>KaTeX macro</th><th>Used by</th>{conv_action_th}</tr></thead>
      <tbody>{conv_rows}</tbody>
    </table>
  </div>

  <div style="display:flex;justify-content:space-between;align-items:baseline;margin-bottom:10px">
    <h1 style="font-size:17px;margin:0">Load-bearing sources</h1>
    <span class="small muted"><code>threads/{slug}/sources.toml</code></span>
  </div>
  <div class="table-wrap">
    <table>
      <thead><tr><th>Source ID</th><th>Citation</th><th>Provenance</th><th>Reference / PDF</th></tr></thead>
      <tbody>{src_rows}</tbody>
    </table>
  </div>
</div></div>"#
    );

    page_shell(
        ws,
        td,
        "ledger",
        &format!("{} — Conventions & sources", td.slug),
        mode,
        csrf_token,
        &body_inner,
    )
}

pub fn render_routes_page(
    ws: &Workspace,
    td: &ThreadData,
    flash: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let slug = escape_html(&td.slug);
    let csrf = escape_html(csrf_token);
    let flash_html = flash
        .map(|m| {
            format!(
                r#"<div class="alert success" style="margin-bottom:14px">{}</div>"#,
                escape_html(m)
            )
        })
        .unwrap_or_default();

    let mut n_active = 0usize;
    let mut n_parked = 0usize;
    let mut n_dead = 0usize;
    let mut n_done = 0usize;
    for r in td.routes.routes.values() {
        match r.status {
            RouteStatus::Active => n_active += 1,
            RouteStatus::Parked => n_parked += 1,
            RouteStatus::DeadEnd => n_dead += 1,
            RouteStatus::Succeeded => n_done += 1,
        }
    }

    let mut rows = String::new();
    for (rid, r) in &td.routes.routes {
        let rid_esc = escape_html(rid);
        let bcls = match r.status {
            RouteStatus::Active => "primary",
            RouteStatus::Parked => "warning",
            RouteStatus::DeadEnd => "error",
            RouteStatus::Succeeded => "success",
        };
        let mut details = String::new();
        if !r.summary.trim().is_empty() {
            details.push_str(&format!(
                r#"<div class="route-note">{}</div>"#,
                render_markdown_with_math(&r.summary)
            ));
        }
        if !r.obstacle.trim().is_empty() {
            details.push_str(&format!(
                r#"<div class="small route-note" style="margin-top:4px;color:var(--error)"><strong>Obstacle:</strong> {}</div>"#,
                render_markdown_with_math(&r.obstacle)
            ));
        }
        if !r.revisit_when.trim().is_empty() {
            details.push_str(&format!(
                r#"<div class="small muted route-note" style="margin-top:4px"><strong>Revisit when:</strong> {}</div>"#,
                render_markdown_with_math(&r.revisit_when)
            ));
        }
        if details.is_empty() {
            details.push_str(r#"<span class="muted small">No notes recorded.</span>"#);
        }

        let claims_col = if r.claims.is_empty() {
            r#"<span class="muted small">None</span>"#.to_string()
        } else {
            r.claims
                .iter()
                .map(|c| {
                    let title = td
                        .claims
                        .get(c)
                        .map_or(c.as_str(), |doc| doc.frontmatter.title.as_str());
                    format!(
                        r#"<a href="/t/{slug}/c/{c}">{t}</a>"#,
                        c = escape_html(c),
                        t = escape_html(title)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        };

        let action_col = if mode.is_read_only() {
            String::new()
        } else {
            let sel = |st: RouteStatus| if r.status == st { " selected" } else { "" };
            format!(
                r#"<td>
  <details>
    <summary class="small" style="cursor:pointer;color:var(--link)">Update</summary>
    <form method="post" action="/t/{slug}/routes/update" class="form-stack" style="margin-top:6px;min-width:220px">
      <input type="hidden" name="csrf" value="{csrf}" />
      <input type="hidden" name="route_id" value="{rid_esc}" />
      <select name="status">
        <option value="active"{s_act}>active</option>
        <option value="parked"{s_prk}>parked</option>
        <option value="dead_end"{s_ded}>dead_end</option>
        <option value="succeeded"{s_suc}>succeeded</option>
      </select>
      <input type="text" name="obstacle" value="{obs}" placeholder="Obstacle / counterexample" />
      <input type="text" name="revisit_when" value="{rev}" placeholder="Revisit condition" />
      <button type="submit">Save</button>
    </form>
  </details>
</td>"#,
                s_act = sel(RouteStatus::Active),
                s_prk = sel(RouteStatus::Parked),
                s_ded = sel(RouteStatus::DeadEnd),
                s_suc = sel(RouteStatus::Succeeded),
                obs = escape_html(&r.obstacle),
                rev = escape_html(&r.revisit_when),
            )
        };

        rows.push_str(&format!(
            r#"<tr>
  <td>
    <div style="font-weight:600">{title}</div>
    <div class="small muted"><code>{rid_esc}</code></div>
  </td>
  <td><span class="badge {bcls}">{st}</span></td>
  <td>{details}</td>
  <td>{claims_col}</td>
  {action_col}
</tr>"#,
            title = escape_html(&r.title),
            st = r.status.label(),
        ));
    }

    let colspan = if mode.is_read_only() { 4 } else { 5 };
    if rows.is_empty() {
        rows.push_str(&format!(
            r#"<tr><td colspan="{colspan}" class="muted" style="text-align:center;padding:18px">No routes or dead ends logged yet. Agents log them via <code>autocrank route add {slug} "..."</code>, or use <strong>+ Log route</strong> above.</td></tr>"#
        ));
    }

    let action_th = if mode.is_read_only() {
        ""
    } else {
        "<th>Actions</th>"
    };

    let claim_opts: String = td
        .claims
        .iter()
        .map(|(cid, doc)| {
            format!(
                r#"<option value="{cid}">{t}</option>"#,
                cid = escape_html(cid),
                t = escape_html(&doc.frontmatter.title)
            )
        })
        .collect();

    let add_popover = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<details class="pop-wrap">
  <summary class="btn-like" style="padding:5px 10px;border:1px solid var(--border);border-radius:5px;background:var(--card);font-size:13px;font-weight:500">+ Log route</summary>
  <div class="pop-menu right">
    <form method="post" action="/t/{slug}/routes/add" class="form-stack">
      <input type="hidden" name="csrf" value="{csrf}" />
      <input type="text" name="title" placeholder="Approach title..." required />
      <div style="display:flex;gap:6px;min-width:0">
        <select name="status" style="flex:0 0 118px;min-width:0">
          <option value="dead_end">dead_end</option>
          <option value="active">active</option>
          <option value="parked">parked</option>
          <option value="succeeded">succeeded</option>
        </select>
        <select name="claims" style="flex:1;min-width:0">
          <option value="">No linked claim</option>
          {claim_opts}
        </select>
      </div>
      <input type="text" name="obstacle" placeholder="Obstacle / why it failed (optional)" />
      <input type="text" name="summary" placeholder="Short mechanism note (optional)" />
      <input type="text" name="revisit_when" placeholder="Revisit condition (optional)" />
      <button type="submit" class="primary">Save route</button>
    </form>
  </div>
</details>"#
        )
    };

    let body_inner = format!(
        r#"<div class="wide-page"><div class="wide-inner">
  {flash_html}
  <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:8px;gap:12px;flex-wrap:wrap">
    <div>
      <h1 style="font-size:17px;margin:0">Routes &amp; dead ends</h1>
      <div class="small muted" style="margin-top:2px"><code>threads/{slug}/routes.toml</code> &middot; injected into scout / falsify / develop prompts (hidden from referee)</div>
    </div>
    {add_popover}
  </div>
  <div class="small muted tabular" style="margin-bottom:14px;display:flex;gap:14px;flex-wrap:wrap">
    <span>Active: <strong>{n_active}</strong></span>
    <span>Parked: <strong>{n_parked}</strong></span>
    <span>Dead ends: <strong>{n_dead}</strong></span>
    <span>Succeeded: <strong>{n_done}</strong></span>
  </div>
  <div class="table-wrap">
    <table>
      <thead><tr><th>Route</th><th>Status</th><th>Mechanism, obstacle &amp; revisit condition</th><th>Claims</th>{action_th}</tr></thead>
      <tbody>{rows}</tbody>
    </table>
  </div>
</div></div>"#
    );

    page_shell(
        ws,
        td,
        "routes",
        &format!("{} — Routes & dead ends", td.slug),
        mode,
        csrf_token,
        &body_inner,
    )
}

pub fn render_runs_page(
    ws: &Workspace,
    td: &ThreadData,
    drivers: &DriversFile,
    active_job_id: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let slug = escape_html(&td.slug);
    let mut claim_opts = format!(r#"<option value="">Auto-select in thread ({slug})</option>"#);
    for (id, doc) in &td.claims {
        if doc.frontmatter.lifecycle == Lifecycle::Active {
            claim_opts.push_str(&format!(
                r#"<option value="{id}">Single claim: {title}</option>"#,
                id = escape_html(id),
                title = escape_html(&doc.frontmatter.title)
            ));
        }
    }

    let runnable = runnable_drivers(drivers);
    let default_dev = ws.config.default_dev_driver.as_deref().unwrap_or("");
    let default_ref = ws.config.default_referee_driver.as_deref().unwrap_or("");
    let mut cli_opts = String::new();
    let mut ref_opts = String::new();
    for (name, cfg) in &runnable {
        let ne = escape_html(name);
        let dev_sel = if *name == default_dev {
            " selected"
        } else {
            ""
        };
        let ref_sel = if *name == default_ref {
            " selected"
        } else {
            ""
        };
        match cfg {
            DriverConfig::Cli { .. } => {
                cli_opts.push_str(&format!(
                    r#"<option value="{ne}"{dev_sel}>{ne} (official CLI)</option>"#
                ));
                ref_opts.push_str(&format!(
                    r#"<option value="{ne}"{ref_sel}>{ne} (official CLI)</option>"#
                ));
            }
            DriverConfig::OpenAiCompat {
                base_url, model, ..
            } => {
                ref_opts.push_str(&format!(
                    r#"<option value="{ne}"{ref_sel}>{ne} ({model} @ {base_url})</option>"#,
                    model = escape_html(model),
                    base_url = escape_html(base_url)
                ));
            }
            DriverConfig::Anthropic { model, .. } => {
                ref_opts.push_str(&format!(
                    r#"<option value="{ne}"{ref_sel}>{ne} ({model})</option>"#,
                    model = escape_html(model)
                ));
            }
        }
    }

    let cook_launch_body = if cli_opts.is_empty() || ref_opts.is_empty() {
        r#"<div class="small muted" style="line-height:1.6">
  <p style="margin:0 0 8px">No runnable CLI driver detected in <code>PATH</code> (expected <code>claude</code>, <code>codex</code>, <code>agy</code>, or <code>gemini</code>).</p>
  <p style="margin:0">Run <code>autocrank doctor</code> to inspect available drivers, or work interactively by pointing Claude Code or Antigravity at this repository.</p>
</div>"#
            .to_string()
    } else {
        format!(
            r#"<form method="post" action="/t/{slug}/cook" class="form-stack">
          <input type="hidden" name="csrf" value="{csrf}" />
          <label>Target scope
            <select name="claim">{claim_opts}</select>
          </label>
          <label>Max steps (1-12)
            <input type="number" name="max_steps" min="1" max="12" value="4" />
          </label>
          <label>Per-step timeout (minutes)
            <input type="number" name="timeout_mins" min="1" max="60" value="20" />
          </label>
          <label>Develop / falsify driver (official CLI)
            <select name="dev_driver">{cli_opts}</select>
          </label>
          <label>Referee driver (fresh context; CLI, API, or local Ollama)
            <select name="referee_driver">{ref_opts}</select>
          </label>
          <button type="submit" class="primary">Start bounded cook run</button>
        </form>"#,
            csrf = escape_html(csrf_token)
        )
    };

    let stream_js = if let Some(jid) = active_job_id {
        format!(
            r#"<script>
  (function () {{
    var pre = document.getElementById("cook-stream-log");
    var es = new EventSource("/api/jobs/{jid}/stream");
    es.onmessage = function (e) {{
      pre.textContent += e.data + "\n";
      pre.scrollTop = pre.scrollHeight;
    }};
    es.onerror = function () {{ es.close(); }};
  }})();
</script>"#,
            jid = escape_html(jid)
        )
    } else {
        String::new()
    };

    let body_inner = format!(
        r#"<div class="wide-page"><div class="wide-inner">
  <div style="display:flex;justify-content:space-between;align-items:baseline;margin-bottom:14px">
    <h1 style="font-size:17px;margin:0">Bounded cook runner</h1>
    <span class="small muted">Isolated git worktree; forced checks + fresh-context referee after every develop step.</span>
  </div>
  <div class="cook-grid">
    <div class="pane">
      <div class="pane-head"><span>Runner stream (SSE)</span><span class="muted">{job_status}</span></div>
      <pre id="cook-stream-log" class="log-out" style="min-height:360px">{initial_msg}</pre>
    </div>
    <div class="pane">
      <div class="pane-head"><span>Launch bounded run</span></div>
      <div class="pane-body">
        {cook_launch_body}
      </div>
    </div>
  </div>
  {stream_js}
</div></div>"#,
        job_status = active_job_id.map_or_else(|| "Idle".into(), |j| format!("Streaming {j}")),
        initial_msg = if active_job_id.is_some() {
            "Connecting to live job stream...\n"
        } else {
            "No active cook job.\n"
        },
    );

    page_shell(
        ws,
        td,
        "runs",
        &format!("{} — Cook", td.slug),
        mode,
        csrf_token,
        &body_inner,
    )
}

/// Full-bleed 16:9 Library & Side-by-Side Excerpt Verifier.
#[allow(clippy::too_many_arguments)]
pub fn render_library_page(
    ws: &Workspace,
    active_thread: &ThreadData,
    selected_source: Option<&str>,
    selected_excerpt: Option<&str>,
    search_query: Option<&str>,
    search_hits: &[SearchHit],
    thm_query: Option<&str>,
    thm_hits: &[TheoremSearchHit],
    thm_error: Option<&str>,
    flash: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let lib = &ws.library;
    let csrf_esc = escape_html(csrf_token);
    let q_val = search_query.unwrap_or("");
    let thm_val = thm_query.unwrap_or("");

    let mut src_items = String::new();
    for (sid, src) in &lib.index.sources {
        let is_act = selected_source == Some(sid.as_str());
        let act_cls = if is_act { " active" } else { "" };
        let bcls = if src.provenance.is_tainted() {
            "warning"
        } else {
            "muted"
        };
        let ex_count = lib.excerpts.get(sid).map_or(0, |m| m.len());
        src_items.push_str(&format!(
            r#"<a href="/library/{s}" class="rail-item{act_cls}">
  <div class="rail-item-title">{cit}</div>
  <div class="rail-item-meta">
    <span class="badge {bcls}">{prov}</span>
    <span class="muted tabular">{ex_count} ex</span>
  </div>
</a>"#,
            s = escape_html(sid),
            cit = escape_html(&src.citation),
            prov = src.provenance.label(),
        ));
    }
    if src_items.is_empty() {
        src_items.push_str(
            r#"<div class="small muted" style="padding:4px">No sources registered yet. Add an arXiv ID below or run <code>autocrank source add ./book.pdf</code>.</div>"#,
        );
    }

    let add_arxiv_form = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<form method="post" action="/library/add-arxiv" class="quick-add">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="text" name="arxiv_id" placeholder="arXiv ID or https://...pdf" required />
  <button type="submit">+</button>
</form>"#
        )
    };

    let mut ex_section = String::new();
    if let Some(sid) = selected_source.filter(|s| lib.index.sources.contains_key(*s)) {
        let sid_esc = escape_html(sid);
        let mut ex_items = String::new();
        if let Some(ex_map) = lib.excerpts.get(sid) {
            for (ex_slug, doc) in ex_map {
                let is_act = selected_excerpt == Some(ex_slug.as_str());
                let act_cls = if is_act { " active" } else { "" };
                let bcls = if doc.frontmatter.status == ExcerptStatus::Verified {
                    "success"
                } else {
                    "warning"
                };
                ex_items.push_str(&format!(
                    r#"<a href="/library/{sid_esc}/e/{es}" class="rail-item{act_cls}">
  <div class="rail-item-title">{t}</div>
  <div class="rail-item-meta">
    <span class="badge {bcls}">{st}</span>
    <span class="muted">{pg}</span>
  </div>
</a>"#,
                    es = escape_html(ex_slug),
                    t = escape_html(&doc.frontmatter.title),
                    st = doc.frontmatter.status.label(),
                    pg = doc
                        .frontmatter
                        .pages
                        .as_deref()
                        .map(|p| format!("p. {}", escape_html(p)))
                        .unwrap_or_default(),
                ));
            }
        }
        if ex_items.is_empty() {
            ex_items
                .push_str(r#"<div class="small muted" style="padding:4px">No excerpts yet.</div>"#);
        }
        let add_ex_form = if mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"<form method="post" action="/library/{sid_esc}/excerpts/new" class="form-stack" style="margin-top:8px">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="text" name="title" placeholder="New excerpt (e.g. Theorem 18.7)" required />
  <div style="display:flex;gap:6px">
    <input type="number" name="page_start" min="1" placeholder="PDF page #" style="flex:1" />
    <button type="submit" class="primary">Add</button>
  </div>
</form>"#
            )
        };
        ex_section = format!(
            r#"<div class="rail-section" style="border-bottom:0">
  <div class="rail-head"><span>Excerpts ({sid_esc})</span></div>
  <div class="rail-list">{ex_items}</div>
  {add_ex_form}
</div>"#
        );
    }

    let search_sections = if mode.is_static_export() {
        String::new()
    } else {
        let thm_section = if mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"
  <div class="rail-section">
    <div class="rail-head"><span>Find arXiv theorems (free)</span></div>
    <form method="get" action="/library" class="quick-add" style="margin-top:0">
      <input type="text" name="thm" value="{tv}" placeholder="Statement (via leansearch.net)..." />
      <button type="submit">Find</button>
    </form>
  </div>"#,
                tv = escape_html(thm_val),
            )
        };
        format!(
            r#"  <div class="rail-section">
    <div class="rail-head"><span>Local search (offline)</span></div>
    <form method="get" action="/library" class="quick-add" style="margin-top:0">
      <input type="text" name="q" value="{qv}" placeholder="Search excerpts, .tex, PDFs..." />
      <button type="submit">Go</button>
    </form>
  </div>{thm_section}"#,
            qv = escape_html(q_val),
        )
    };

    let left_rail = format!(
        r#"<aside class="left-rail">
{search_sections}
  <div class="rail-section">
    <div class="rail-head"><span>Library sources ({cnt})</span></div>
    <div class="rail-list">{src_items}</div>
    {add_arxiv_form}
  </div>
  {ex_section}
</aside>"#,
        cnt = lib.index.sources.len(),
    );

    let flash_html = flash
        .map(|m| format!(r#"<div class="alert success">{}</div>"#, escape_html(m)))
        .unwrap_or_default();

    // Main area: Live arXiv theorem search OR Local search OR Excerpt Verifier OR Source PDF
    let main_html = if !thm_val.trim().is_empty() {
        let err_html = thm_error
            .map(|e| {
                format!(
                    r#"<div class="alert error" style="margin-bottom:14px">{}</div>"#,
                    escape_html(e)
                )
            })
            .unwrap_or_default();
        let mut cards = String::new();
        for (idx, h) in thm_hits.iter().enumerate() {
            let aid_esc = escape_html(&h.arxiv_id);
            let existing_slug = lib.index.sources.iter().find_map(|(sid, s)| {
                if s.arxiv_id.as_deref() == Some(h.arxiv_id.as_str()) {
                    Some(sid.as_str())
                } else {
                    None
                }
            });
            let preview_btn = if h.arxiv_id.is_empty() {
                String::new()
            } else {
                format!(
                    r##"<button type="button" hx-get="/library/preview-arxiv?id={aid_esc}" hx-target="#thm-prev-{idx}" hx-swap="innerHTML">Preview</button>
<a href="https://arxiv.org/pdf/{aid_esc}.pdf" target="_blank" rel="noopener" class="small" style="padding:4px 6px">PDF &nearr;</a>"##
                )
            };
            let import_btn = if let Some(es) = existing_slug {
                format!(
                    r#"<a href="/library/{es}" class="badge success">In library &rarr;</a>"#,
                    es = escape_html(es)
                )
            } else if mode.is_read_only() || h.arxiv_id.is_empty() {
                String::new()
            } else {
                format!(
                    r#"<form method="post" action="/library/add-arxiv" style="display:inline">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="hidden" name="arxiv_id" value="{aid_esc}" />
  <button type="submit">Import</button>
</form>"#
                )
            };
            let thm_rendered = render_markdown_with_math(&h.theorem);
            cards.push_str(&format!(
                r#"<div style="padding:14px 0;border-top:1px solid var(--border)">
  <div style="display:flex;justify-content:space-between;align-items:flex-start;gap:10px;flex-wrap:wrap;margin-bottom:6px">
    <div style="min-width:0;flex:1">
      <strong>{tid}</strong> &middot; <a href="https://arxiv.org/abs/{aid_esc}" target="_blank" rel="noopener"><code>arXiv:{aid_esc}</code></a>
      <div class="small muted">{title}</div>
    </div>
    <div style="display:flex;align-items:center;gap:6px;flex-shrink:0">{preview_btn}{import_btn}</div>
  </div>
  <div class="prose" style="font-size:14.5px">{thm_rendered}</div>
  <div id="thm-prev-{idx}"></div>
</div>"#,
                tid = escape_html(if h.theorem_id.is_empty() { "Result" } else { &h.theorem_id }),
                title = escape_html(&h.title),
            ));
        }
        if cards.is_empty() && thm_error.is_none() {
            cards.push_str(r#"<div class="muted" style="padding:20px 0">No matching arXiv theorems returned.</div>"#);
        }
        format!(
            r#"<section class="center-pane" style="padding:20px 24px;overflow-y:auto">
  <div style="margin-bottom:12px">
    <h1 style="font-size:18px;margin:0">arXiv theorem matches for <code>{tv}</code></h1>
    <div class="small muted" style="margin-top:2px">Verbatim statements via free public <code>leansearch.net/thm/search</code> (no API key). Click <strong>Preview</strong> for abstract/authors or <strong>PDF &nearr;</strong> before importing into your local library.</div>
  </div>
  {err_html}
  {cards}
</section>"#,
            tv = escape_html(thm_val)
        )
    } else if !q_val.trim().is_empty() {
        let mut rows = String::new();
        for h in search_hits {
            let link = match &h.excerpt_slug {
                Some(ex) => format!(
                    "/library/{}/e/{}",
                    escape_html(&h.source_id),
                    escape_html(ex)
                ),
                None => format!("/library/{}", escape_html(&h.source_id)),
            };
            rows.push_str(&format!(
                r#"<tr>
  <td><span class="badge muted">{tier}</span></td>
  <td><a href="{link}"><code>{sid}</code></a></td>
  <td class="muted">{loc}</td>
  <td><code>{snip}</code></td>
</tr>"#,
                tier = h.tier,
                sid = escape_html(&h.source_id),
                loc = escape_html(&h.location),
                snip = escape_html(&h.snippet),
            ));
        }
        if rows.is_empty() {
            rows.push_str(r#"<tr><td colspan="4" class="muted" style="text-align:center;padding:24px">No matches across excerpts, arXiv .tex sources, or PDF caches.</td></tr>"#);
        }
        format!(
            r#"<section class="center-pane" style="padding:20px 24px">
  <h1 style="font-size:18px;margin:0 0 12px">Search results for <code>{qv}</code></h1>
  <div class="table-wrap">
    <table>
      <thead><tr><th>Tier</th><th>Source</th><th>Location</th><th>Match</th></tr></thead>
      <tbody>{rows}</tbody>
    </table>
  </div>
</section>"#,
            qv = escape_html(q_val)
        )
    } else if let (Some(sid), Some(ex_slug)) = (selected_source, selected_excerpt) {
        if let Some(ex_doc) = lib.excerpts.get(sid).and_then(|m| m.get(ex_slug)) {
            let sid_esc = escape_html(sid);
            let ex_esc = escape_html(ex_slug);
            let src = lib.index.sources.get(sid);
            let page_frag = ex_doc
                .frontmatter
                .page_start
                .map(|p| format!("#page={p}"))
                .unwrap_or_default();
            let pdf_pane = if src.and_then(|s| s.pdf_blob.as_ref()).is_some()
                && !mode.static_omits_library_pdfs()
            {
                format!(
                    r#"<div style="display:flex;flex-direction:column;min-width:0;height:100%">
  <div class="col-bar">
    <span>Original PDF {pg}</span>
    <a href="/library/pdf/{sid_esc}{page_frag}" target="_blank">Open PDF in tab</a>
  </div>
  <iframe class="pdf-frame" style="flex:1;height:100%" src="/library/pdf/{sid_esc}{page_frag}" title="Source PDF"></iframe>
</div>"#,
                    pg = ex_doc
                        .frontmatter
                        .page_start
                        .map(|p| format!("(page {p})"))
                        .unwrap_or_default()
                )
            } else if mode.static_omits_library_pdfs() {
                let ext = src
                    .and_then(|s| {
                        s.url.clone().or_else(|| {
                            s.arxiv_id
                                .as_ref()
                                .map(|aid| format!("https://arxiv.org/pdf/{aid}.pdf"))
                        })
                    })
                    .map(|u| {
                        format!(
                            r#"<p style="margin-top:10px"><a href="{u}{page_frag}" target="_blank" rel="noopener">Open original PDF online</a></p>"#,
                            u = escape_html(&u)
                        )
                    })
                    .unwrap_or_default();
                format!(
                    r#"<div style="padding:24px" class="muted"><div>Source PDF blob was omitted from this static bundle (re-export with <code>autocrank export --include-pdfs</code> to embed PDFs offline).</div>{ext}</div>"#
                )
            } else {
                r#"<div style="padding:24px" class="muted">No local PDF blob cached for this source. Run <code>autocrank source fetch</code> or add a local PDF.</div>"#.to_string()
            };

            let verify_btn = if mode.is_read_only()
                || ex_doc.frontmatter.status == ExcerptStatus::Verified
            {
                String::new()
            } else {
                format!(
                    r#"<form method="post" action="/library/{sid_esc}/e/{ex_esc}/verify" style="display:inline">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <button type="submit" class="primary">Verify excerpt against PDF</button>
</form>"#
                )
            };

            let rendered = render_markdown_with_math(&ex_doc.body);
            let left_col = if mode.is_read_only() {
                format!(r#"<div class="ws-preview-col"><div class="prose">{rendered}</div></div>"#)
            } else {
                format!(
                    r##"<form method="post" action="/library/{sid_esc}/e/{ex_esc}/save" class="ws-editor-col" style="min-height:0">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <div class="col-bar">
    <span>Cite as <code>{sid_esc}#{ex_esc}</code></span>
    <button type="submit" class="primary">Save</button>
  </div>
  <textarea name="raw_text" class="code-ed" style="min-height:240px" spellcheck="false"
    hx-post="/t/{tslug}/api/preview-md"
    hx-trigger="keyup changed delay:250ms"
    hx-target="#ex-preview"
    hx-swap="innerHTML">{raw}</textarea>
  <div class="col-bar" style="border-top:1px solid var(--border)"><span>Live KaTeX preview</span></div>
  <div id="ex-preview" class="ws-preview-col prose" style="flex:1;overflow-y:auto">{rendered}</div>
</form>"##,
                    tslug = escape_html(&active_thread.slug),
                    raw = escape_html(&ex_doc.raw_text),
                )
            };

            let st_cls = if ex_doc.frontmatter.status == ExcerptStatus::Verified {
                "success"
            } else {
                "warning"
            };

            format!(
                r#"<section class="center-pane">
  <div class="center-head lib-head">
    <img class="lib-babel-head-art" src="/assets/babel.jpg" alt="" aria-hidden="true" />
    <div style="position:relative;z-index:1">
      <div style="display:flex;gap:8px;align-items:center;margin-bottom:2px">
        <span class="badge {st_cls}">{st_lbl}</span>
        <span class="small muted"><code>{sid_esc}#{ex_esc}</code></span>
      </div>
      <h1>{title}</h1>
    </div>
    <div style="position:relative;z-index:1;display:flex;gap:8px;align-items:center">{verify_btn}</div>
  </div>
  {flash_html}
  <div class="center-body">
    <div class="split-workspace">{left_col}{pdf_pane}</div>
  </div>
</section>"#,
                st_lbl = ex_doc.frontmatter.status.label(),
                title = escape_html(&ex_doc.frontmatter.title),
            )
        } else {
            r#"<section class="center-pane" style="padding:28px"><div class="muted">Excerpt not found.</div></section>"#.to_string()
        }
    } else if let Some(sid) = selected_source.filter(|s| lib.index.sources.contains_key(*s)) {
        let src = &lib.index.sources[sid];
        let sid_esc = escape_html(sid);
        let bcls = if src.provenance.is_tainted() {
            "warning"
        } else {
            "muted"
        };
        let pdf_view = if src.pdf_blob.is_some() && !mode.static_omits_library_pdfs() {
            format!(
                r#"<iframe class="pdf-frame" style="flex:1;height:100%" src="/library/pdf/{sid_esc}" title="Source PDF"></iframe>"#
            )
        } else if mode.static_omits_library_pdfs() {
            let ext = src
                .url
                .clone()
                .or_else(|| {
                    src.arxiv_id
                        .as_ref()
                        .map(|aid| format!("https://arxiv.org/pdf/{aid}.pdf"))
                })
                .map(|u| {
                    format!(
                        r#"<p style="margin-top:10px"><a href="{u}" target="_blank" rel="noopener">Open original PDF online</a></p>"#,
                        u = escape_html(&u)
                    )
                })
                .unwrap_or_default();
            format!(
                r#"<div style="padding:28px" class="muted"><div>Source PDF blob was omitted from this static bundle (re-export with <code>autocrank export --include-pdfs</code> to embed PDFs offline).</div>{ext}</div>"#
            )
        } else {
            r#"<div style="padding:28px" class="muted">No PDF blob present locally. Run <code>autocrank source fetch</code> for arXiv entries.</div>"#.to_string()
        };
        let url_link = src
            .url
            .as_deref()
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            .map(|u| {
                format!(
                    r#" &middot; <a href="{u}" target="_blank" rel="noopener">Source URL</a>"#,
                    u = escape_html(u)
                )
            })
            .unwrap_or_default();
        format!(
            r#"<section class="center-pane">
  <div class="center-head lib-head">
    <img class="lib-babel-head-art" src="/assets/babel.jpg" alt="" aria-hidden="true" />
    <div style="position:relative;z-index:1">
      <div style="display:flex;gap:8px;align-items:center;margin-bottom:2px">
        <span class="badge {bcls}">{prov}</span>
        <span class="small muted"><code>{sid_esc}</code>{tex_tag}{url_link}</span>
      </div>
      <h1>{cit}</h1>
      <div class="small muted" style="margin-top:2px">{note}</div>
    </div>
  </div>
  {flash_html}
  <div class="center-body">{pdf_view}</div>
</section>"#,
            prov = src.provenance.label(),
            tex_tag = if src.tex_dir.is_some() {
                " &middot; raw .tex indexed"
            } else if src.text_cache.is_some() {
                " &middot; PDF text indexed"
            } else {
                ""
            },
            cit = escape_html(&src.citation),
            note = escape_html(&src.ref_note),
        )
    } else {
        r#"<section class="center-pane lib-landing" style="padding:36px 28px">
  <img class="lib-babel-art" src="/assets/babel.jpg" alt="" aria-hidden="true" />
  <div class="prose" style="margin:0 auto;position:relative;z-index:1">
    <h1>Reference library</h1>
    <p>Add arXiv papers (fetches metadata, PDF, and lossless raw <code>.tex</code> source) from the left rail, or register local/scanned PDFs with <code>autocrank source add ./book.pdf</code>.</p>
    <p>For scanned books or load-bearing theorems, add an excerpt under a source, transcribe the exact theorem statement on the left while viewing the PDF page on the right, click <strong>Verify excerpt</strong>, and cite it as <code>source#excerpt</code> in any claim.</p>
  </div>
</section>"#.to_string()
    };

    let body_inner = format!(r#"<div class="shell-lib">{left_rail}{main_html}</div>"#);
    page_shell(
        ws,
        active_thread,
        "library",
        "Library",
        mode,
        csrf_token,
        &body_inner,
    )
}

/// Deterministic "Crank Board" layered topological DAG audit view (`/t/{thread}/graph` and `/graph`).
pub fn render_graph_page(
    ws: &Workspace,
    active_thread: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    scope: GraphScope<'_>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let layout = build_dag_layout(ws, ws_eval, scope);
    let slug_esc = escape_html(&active_thread.slug);
    let is_workspace = matches!(scope, GraphScope::Workspace);

    // Compute positive stage coordinate shift so Layer -1 sources & top cycle arcs never clip.
    let mut all_min_x = layout.min_x;
    let mut all_min_y = layout.min_y;
    let mut all_max_x = layout.max_x;
    let mut all_max_y = layout.max_y;
    for n in &layout.nodes {
        all_min_x = all_min_x.min(n.x);
        all_min_y = all_min_y.min(n.y);
        all_max_x = all_max_x.max(n.x + n.w);
        all_max_y = all_max_y.max(n.y + n.h);
    }
    let shift_x = -all_min_x + 72.0;
    let shift_y = -all_min_y + 92.0;
    let stage_w = (all_max_x - all_min_x + 144.0).max(800.0);
    let stage_h = (all_max_y - all_min_y + 184.0).max(460.0);

    let card_min_x = layout.min_x + shift_x;
    let card_min_y = layout.min_y + shift_y;
    let card_max_x = layout.max_x + shift_x;
    let card_max_y = layout.max_y + shift_y;

    // 1. Thread swimlanes (Workspace mode)
    let mut lanes_html = String::new();
    for lane in &layout.lanes {
        lanes_html.push_str(&format!(
            r#"<div class="cb-lane" style="left:{x:.1}px;top:{y:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="cb-lane-head">
    <a href="/t/{ls}/graph" class="cb-lane-slug">{ls}</a>
    <span class="cb-lane-title">{lt}</span>
    <span class="cb-lane-meta tabular">{lm} &middot; {cc} cards &middot; {cl} clean</span>
  </div>
</div>"#,
            x = lane.x + shift_x,
            y = lane.y + shift_y,
            w = lane.w,
            h = lane.h,
            ls = escape_html(&lane.slug),
            lt = escape_html(&lane.title),
            lm = escape_html(&lane.mode),
            cc = lane.card_count,
            cl = lane.clean_count,
        ));
    }

    // 2. SVG wires
    let mut edges_svg = String::new();
    for e in &layout.edges {
        let mut cls = format!("cb-edge {}", e.severity.css_class());
        if e.is_cross_thread {
            cls.push_str(" edge-cross");
        }
        if e.is_cycle {
            cls.push_str(" edge-cycle");
        }
        if e.is_source {
            cls.push_str(" edge-source");
        }
        let marker = match e.severity {
            crate::graph::EdgeSeverity::Blocker => "url(#cb-arr-blocker)",
            crate::graph::EdgeSeverity::Clean => "url(#cb-arr-clean)",
            crate::graph::EdgeSeverity::Warn => "url(#cb-arr-warn)",
            crate::graph::EdgeSeverity::Muted => "url(#cb-arr-muted)",
        };
        edges_svg.push_str(&format!(
            r#"<path class="{cls}" data-from="{from}" data-to="{to}" d="{d}" marker-end="{marker}" />"#,
            from = escape_html(&e.from),
            to = escape_html(&e.to),
            d = e.path_d,
        ));
    }

    // 3. HTML cards & optional Layer -1 source provenance nodes
    let mut nodes_html = String::new();
    let mut meta_map: BTreeMap<String, serde_json::Value> = BTreeMap::new();

    for n in &layout.nodes {
        let up = layout.upstream.get(&n.id).cloned().unwrap_or_default();
        let down = layout.downstream.get(&n.id).cloned().unwrap_or_default();
        let down_cards = down.iter().filter(|id| id.starts_with("card:")).count();
        meta_map.insert(
            n.id.clone(),
            serde_json::json!({
                "kind": n.node_kind,
                "cardKind": n.card_kind.map(|k| k.label()),
                "thread": n.thread,
                "slug": n.slug,
                "title": n.title,
                "state": n.state_label,
                "tone": badge_class(n.tone),
                "hash": n.short_hash,
                "locked": n.statement_locked,
                "lockBroken": n.statement_lock_broken,
                "checkModified": n.check_modified_since_referee,
                "frontierRank": n.frontier_rank,
                "frontierAction": n.frontier_action,
                "blockers": n.blockers,
                "upstream": up,
                "downstream": down,
                "blastCards": down_cards,
            }),
        );

        let nx = n.x + shift_x;
        let ny = n.y + shift_y;
        let id_esc = escape_html(&n.id);
        let href_esc = escape_html(&n.href);
        let title_esc = escape_html(&n.title);
        let bcls = badge_class(n.tone);

        if n.node_kind == "source" {
            nodes_html.push_str(&format!(
                r#"<div class="cb-node cb-source tone-{bcls}" data-id="{id_esc}" data-role="source" style="left:{nx:.1}px;top:{ny:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="cb-node-top">
    <span class="scope-pill">SRC</span>
    <span class="badge {bcls}">{st}</span>
  </div>
  <a class="cb-card-link cb-src-title" href="{href_esc}">{title_esc}</a>
</div>"#,
                w = n.w,
                h = n.h,
                st = escape_html(&n.state_label),
            ));
        } else {
            let mut ncls = format!("cb-node cb-card tone-{bcls}");
            if n.is_external {
                ncls.push_str(" is-external");
            }
            if n.frontier_rank.is_some() {
                ncls.push_str(" is-frontier");
            }
            if n.statement_lock_broken {
                ncls.push_str(" is-lock-broken");
            }
            let kind_pill = n
                .card_kind
                .and_then(|k| k.short_badge())
                .map(|b| format!(r#"<span class="kind-pill">{b}</span>"#))
                .unwrap_or_default();
            let thread_pill = if n.is_external {
                format!(
                    r#"<span class="scope-pill">{}/</span>"#,
                    escape_html(&n.thread)
                )
            } else {
                String::new()
            };
            let frontier_pill = n
                .frontier_rank
                .map(|r| format!(r#"<span class="cb-frontier-pill">NEXT #{r}</span>"#))
                .unwrap_or_default();
            let lock_pill = if n.statement_lock_broken {
                r#"<span class="lock-pill broken" title="Statement lock broken">LOCK!</span>"#
            } else if n.statement_locked {
                r#"<span class="lock-pill" title="Statement locked">LOCK</span>"#
            } else {
                ""
            };
            let blocker_pill = if n.blockers.is_empty() {
                String::new()
            } else {
                let b_word = if n.blockers.len() == 1 {
                    "blocker"
                } else {
                    "blockers"
                };
                format!(
                    r#"<span class="cb-blocker-ct">{} {b_word}</span>"#,
                    n.blockers.len()
                )
            };

            nodes_html.push_str(&format!(
                r#"<div class="{ncls}" data-id="{id_esc}" data-role="card" style="left:{nx:.1}px;top:{ny:.1}px;width:{w:.1}px;height:{h:.1}px">
  <div class="cb-node-top">
    <div class="cb-node-tags">{thread_pill}{kind_pill}{frontier_pill}</div>
    <span class="cb-node-hash tabular">{lock_pill}{hash}</span>
  </div>
  <a class="cb-card-link cb-card-title" href="{href_esc}">{title_esc}</a>
  <div class="cb-node-foot">
    <span class="badge {bcls}">{st}</span>
    {blocker_pill}
  </div>
</div>"#,
                w = n.w,
                h = n.h,
                hash = escape_html(&n.short_hash),
                st = escape_html(&n.state_label),
            ));
        }
    }

    let payload = serde_json::json!({
        "nodes": meta_map,
        "cardBounds": {
            "minX": card_min_x,
            "minY": card_min_y,
            "maxX": card_max_x,
            "maxY": card_max_y,
        },
        "allBounds": {
            "minX": 72.0,
            "minY": 92.0,
            "maxX": stage_w - 72.0,
            "maxY": stage_h - 92.0,
        }
    });
    let payload_json = serde_json::to_string(&payload)
        .unwrap_or_else(|_| "{}".into())
        .replace("</", "<\\/");

    let scope_thread_cls = if !is_workspace { " active" } else { "" };
    let scope_all_cls = if is_workspace { " active" } else { "" };
    let src_btn = if layout.source_count > 0 {
        format!(
            r#"<button type="button" id="cb-sources-btn" aria-pressed="false" title="Toggle library source &amp; excerpt provenance column (S)">Sources ({})</button>"#,
            layout.source_count
        )
    } else {
        String::new()
    };

    let empty_hint = if layout.card_count == 0 {
        r#"<div class="cb-empty">No active cards in this view yet. Add a card from the Workbench or CLI (<code>autocrank new-card</code>).</div>"#
    } else {
        ""
    };
    let datalist_opts: String = layout
        .nodes
        .iter()
        .filter(|n| n.node_kind == "card")
        .map(|n| {
            format!(
                r#"<option value="{t} ({th}/{sl})"></option>"#,
                t = escape_html(&n.title),
                th = escape_html(&n.thread),
                sl = escape_html(&n.slug),
            )
        })
        .collect();

    let body_inner = format!(
        r##"<div class="cb-shell">
  <div class="cb-toolbar">
    <div class="cb-toolbar-left">
      <div class="seg" role="group" aria-label="Board scope">
        <a href="/t/{slug_esc}/graph" class="seg-link{scope_thread_cls}">This thread</a>
        <a href="/graph" class="seg-link{scope_all_cls}">All threads ({n_threads})</a>
      </div>
      <span class="small muted tabular cb-stats">{cc} cards &middot; {ec} deps &middot; {bc} with blockers &middot; {fc} on frontier</span>
    </div>
    <div class="cb-toolbar-right">
      <input type="search" id="cb-find" class="cb-find" list="cb-card-list" placeholder="Jump to card... (/)" aria-label="Jump to card" />
      <datalist id="cb-card-list">{datalist_opts}</datalist>
      <button type="button" id="cb-frontier-btn" aria-pressed="false" title="Highlight &amp; frame unblocked next-step frontier (F)">Frontier ({fc})</button>
      {src_btn}
      <div class="seg" role="group" aria-label="Zoom controls">
        <button type="button" id="cb-zoom-out" title="Zoom out">&minus;</button>
        <button type="button" id="cb-zoom-fit" title="Fit board to view (0)">Fit</button>
        <button type="button" id="cb-zoom-in" title="Zoom in">+</button>
      </div>
      <span id="cb-zoom-pct" class="small muted tabular" style="min-width:40px;text-align:right">100%</span>
    </div>
  </div>
  <div id="cb-viewport" class="cb-viewport" data-show-sources="0">
    {empty_hint}
    <div id="cb-stage" class="cb-stage" style="width:{stage_w:.1}px;height:{stage_h:.1}px">
      {lanes_html}
      <svg class="cb-svg" width="{stage_w:.1}" height="{stage_h:.1}" viewBox="0 0 {stage_w:.1} {stage_h:.1}" aria-hidden="true">
        <defs>
          <marker id="cb-arr-blocker" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1.5 L 9 5 L 0 8.5 z" class="cb-arr-blocker" />
          </marker>
          <marker id="cb-arr-clean" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1.5 L 9 5 L 0 8.5 z" class="cb-arr-clean" />
          </marker>
          <marker id="cb-arr-warn" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1.5 L 9 5 L 0 8.5 z" class="cb-arr-warn" />
          </marker>
          <marker id="cb-arr-muted" viewBox="0 0 10 10" refX="8.5" refY="5" markerWidth="6" markerHeight="6" orient="auto-start-reverse">
            <path d="M 0 1.5 L 9 5 L 0 8.5 z" class="cb-arr-muted" />
          </marker>
        </defs>
        <g transform="translate({shift_x:.1} {shift_y:.1})">
          {edges_svg}
        </g>
      </svg>
      <div class="cb-nodes">{nodes_html}</div>
    </div>
  </div>
  <div id="cb-inspector" class="cb-inspector">
    <div id="cb-insp-legend" class="cb-legend small muted">
      <span><i class="cb-dot dot-blocker"></i>Blocker / Gap / Broken</span>
      <span><i class="cb-dot dot-clean"></i>Clean / Verified</span>
      <span><i class="cb-dot dot-warn"></i>Stale / Tainted</span>
      <span><i class="cb-dot dot-muted"></i>Untested</span>
      <span>Dashed = cross-thread</span>
      <span>Click card for upstream cone &amp; blast radius (dbl-click to open)</span>
    </div>
    <div id="cb-insp-detail" class="cb-insp-detail" hidden>
      <div class="cb-insp-main">
        <span id="cb-insp-badge" class="badge"></span>
        <strong id="cb-insp-title"></strong>
        <code id="cb-insp-ref" class="small muted"></code>
        <span id="cb-insp-counts" class="small muted tabular"></span>
        <span id="cb-insp-blockers" class="small"></span>
      </div>
      <div class="cb-insp-actions">
        <button type="button" id="cb-insp-clear">Clear</button>
        <a id="cb-insp-open" class="btn primary" href="#">Open card &rarr;</a>
      </div>
    </div>
  </div>
</div>
<script>
(function () {{
  var DATA = {payload_json};
  var vp = document.getElementById("cb-viewport");
  var stage = document.getElementById("cb-stage");
  var zoomPct = document.getElementById("cb-zoom-pct");
  var frontierBtn = document.getElementById("cb-frontier-btn");
  var sourcesBtn = document.getElementById("cb-sources-btn");
  var inspLegend = document.getElementById("cb-insp-legend");
  var inspDetail = document.getElementById("cb-insp-detail");
  var inspBadge = document.getElementById("cb-insp-badge");
  var inspTitle = document.getElementById("cb-insp-title");
  var inspRef = document.getElementById("cb-insp-ref");
  var inspCounts = document.getElementById("cb-insp-counts");
  var inspBlockers = document.getElementById("cb-insp-blockers");
  var inspOpen = document.getElementById("cb-insp-open");
  var inspClear = document.getElementById("cb-insp-clear");
  if (!vp || !stage) return;

  var scale = 1, tx = 0, ty = 0;
  var showSources = false;
  var frontierOnly = false;
  var pinnedId = null;
  var hoveredId = null;

  var nodeEls = Array.from(stage.querySelectorAll(".cb-node"));
  var edgeEls = Array.from(stage.querySelectorAll(".cb-edge"));
  var nodeById = Object.create(null);
  nodeEls.forEach(function (el) {{ nodeById[el.getAttribute("data-id")] = el; }});

  function applyTransform() {{
    stage.style.transform = "translate(" + tx.toFixed(1) + "px," + ty.toFixed(1) + "px) scale(" + scale.toFixed(4) + ")";
    if (zoomPct) zoomPct.textContent = Math.round(scale * 100) + "%";
  }}

  function fitBounds(b, maxScale) {{
    var r = vp.getBoundingClientRect();
    if (!r.width || !r.height) return;
    var bw = Math.max(260, b.maxX - b.minX);
    var bh = Math.max(180, b.maxY - b.minY);
    var pad = 42;
    scale = Math.min(maxScale || 1.15, Math.max(0.12, Math.min((r.width - pad * 2) / bw, (r.height - pad * 2) / bh)));
    tx = (r.width - bw * scale) * 0.5 - b.minX * scale;
    ty = (r.height - bh * scale) * 0.5 - b.minY * scale;
    applyTransform();
  }}

  function fitBoard() {{
    fitBounds(showSources ? DATA.allBounds : DATA.cardBounds, 1.15);
  }}

  function fitNodeSubset(els, maxScale) {{
    if (!els || !els.length) {{ fitBoard(); return; }}
    var minX = Infinity, minY = Infinity, maxX = -Infinity, maxY = -Infinity;
    els.forEach(function (el) {{
      var x = parseFloat(el.style.left) || 0;
      var y = parseFloat(el.style.top) || 0;
      var w = parseFloat(el.style.width) || 248;
      var h = parseFloat(el.style.height) || 92;
      if (x < minX) minX = x;
      if (y < minY) minY = y;
      if (x + w > maxX) maxX = x + w;
      if (y + h > maxY) maxY = y + h;
    }});
    fitBounds({{ minX: minX - 24, minY: minY - 24, maxX: maxX + 24, maxY: maxY + 24 }}, maxScale || 1.05);
  }}

  function focusNode(id) {{
    var el = nodeById[id];
    if (!el) return;
    pinnedId = id;
    frontierOnly = false;
    if (frontierBtn) {{ frontierBtn.setAttribute("aria-pressed", "false"); frontierBtn.classList.remove("primary"); }}
    renderHighlight();
    var r = vp.getBoundingClientRect();
    var x = (parseFloat(el.style.left) || 0) + (parseFloat(el.style.width) || 248) * 0.5;
    var y = (parseFloat(el.style.top) || 0) + (parseFloat(el.style.height) || 92) * 0.5;
    scale = Math.max(scale, 0.92);
    tx = r.width * 0.5 - x * scale;
    ty = r.height * 0.5 - y * scale;
    applyTransform();
  }}

  function zoomAt(factor, cx, cy) {{
    var next = Math.min(2.2, Math.max(0.10, scale * factor));
    var ratio = next / scale;
    tx = cx - (cx - tx) * ratio;
    ty = cy - (cy - ty) * ratio;
    scale = next;
    applyTransform();
  }}

  function renderHighlight() {{
    var activeId = pinnedId || hoveredId;
    if (activeId && DATA.nodes[activeId]) {{
      var info = DATA.nodes[activeId];
      var upSet = Object.create(null);
      var downSet = Object.create(null);
      info.upstream.forEach(function (x) {{ upSet[x] = true; }});
      info.downstream.forEach(function (x) {{ downSet[x] = true; }});

      nodeEls.forEach(function (el) {{
        var id = el.getAttribute("data-id");
        var isSel = id === activeId;
        var isUp = !!upSet[id];
        var isDown = !!downSet[id];
        el.classList.toggle("is-selected", isSel);
        el.classList.toggle("cone-up", isUp);
        el.classList.toggle("cone-down", isDown);
        el.classList.toggle("is-dim", !(isSel || isUp || isDown));
      }});
      edgeEls.forEach(function (el) {{
        var f = el.getAttribute("data-from");
        var t = el.getAttribute("data-to");
        var inUp = (upSet[f] || f === activeId) && (upSet[t] || t === activeId) && (t === activeId || upSet[t]);
        var inDown = (downSet[f] || f === activeId) && (downSet[t] || t === activeId) && (f === activeId || downSet[f]);
        var lit = inUp || inDown;
        el.classList.toggle("is-lit", lit);
        el.classList.toggle("is-dim", !lit);
      }});

      inspLegend.hidden = true;
      inspDetail.hidden = false;
      inspBadge.className = "badge " + info.tone;
      inspBadge.textContent = info.state;
      inspTitle.textContent = info.title;
      inspRef.textContent = info.kind === "card" ? (info.thread + "/" + info.slug + " · " + info.hash) : info.slug;
      inspCounts.textContent = "Upstream: " + info.upstream.length + " · Blast radius: " + info.blastCards + (info.blastCards === 1 ? " card" : " cards");
      if (info.blockers && info.blockers.length > 0) {{
        inspBlockers.className = "small cb-insp-err";
        inspBlockers.textContent = "Blockers: " + info.blockers.slice(0, 3).join("; ");
      }} else if (info.frontierRank) {{
        inspBlockers.className = "small cb-insp-frontier";
        inspBlockers.textContent = "Frontier #" + info.frontierRank + ": " + (info.frontierAction || "");
      }} else {{
        inspBlockers.className = "small muted";
        inspBlockers.textContent = "No active blockers.";
      }}
      var linkEl = nodeById[activeId] && nodeById[activeId].querySelector("a.cb-card-link");
      if (linkEl) {{
        inspOpen.setAttribute("href", linkEl.getAttribute("href"));
        inspOpen.textContent = info.kind === "source" ? "Open source →" : "Open card →";
      }}
    }} else if (frontierOnly) {{
      nodeEls.forEach(function (el) {{
        var isF = el.classList.contains("is-frontier");
        el.classList.remove("is-selected", "cone-up", "cone-down");
        el.classList.toggle("is-dim", !isF);
      }});
      edgeEls.forEach(function (el) {{
        el.classList.remove("is-lit");
        el.classList.add("is-dim");
      }});
      inspLegend.hidden = false;
      inspDetail.hidden = true;
    }} else {{
      nodeEls.forEach(function (el) {{
        el.classList.remove("is-selected", "cone-up", "cone-down", "is-dim");
      }});
      edgeEls.forEach(function (el) {{
        el.classList.remove("is-lit", "is-dim");
      }});
      inspLegend.hidden = false;
      inspDetail.hidden = true;
    }}
  }}

  nodeEls.forEach(function (el) {{
    var id = el.getAttribute("data-id");
    el.addEventListener("mouseenter", function () {{
      if (!pinnedId) {{ hoveredId = id; renderHighlight(); }}
    }});
    el.addEventListener("mouseleave", function () {{
      if (!pinnedId && hoveredId === id) {{ hoveredId = null; renderHighlight(); }}
    }});
    el.addEventListener("click", function (ev) {{
      ev.stopPropagation();
      if (ev.metaKey || ev.ctrlKey) return;
      ev.preventDefault();
      pinnedId = (pinnedId === id) ? null : id;
      renderHighlight();
    }});
    el.addEventListener("dblclick", function (ev) {{
      ev.stopPropagation();
      var a = el.querySelector("a.cb-card-link");
      if (a) window.location = a.getAttribute("href");
    }});
  }});

  // Pan on drag
  var dragging = false, startX = 0, startY = 0, origTx = 0, origTy = 0, moved = false;
  vp.addEventListener("mousedown", function (ev) {{
    if (ev.button !== 0) return;
    if (ev.target.closest && ev.target.closest(".cb-node")) return;
    dragging = true; moved = false;
    startX = ev.clientX; startY = ev.clientY;
    origTx = tx; origTy = ty;
    vp.classList.add("is-panning");
  }});
  window.addEventListener("mousemove", function (ev) {{
    if (!dragging) return;
    var dx = ev.clientX - startX, dy = ev.clientY - startY;
    if (Math.abs(dx) > 3 || Math.abs(dy) > 3) moved = true;
    tx = origTx + dx; ty = origTy + dy;
    applyTransform();
  }});
  window.addEventListener("mouseup", function () {{
    if (!dragging) return;
    dragging = false;
    vp.classList.remove("is-panning");
  }});
  vp.addEventListener("click", function () {{
    if (!moved && pinnedId) {{ pinnedId = null; hoveredId = null; renderHighlight(); }}
  }});
  vp.addEventListener("dblclick", function (ev) {{
    if (ev.target.closest && ev.target.closest(".cb-node")) return;
    fitBoard();
  }});
  vp.addEventListener("wheel", function (ev) {{
    ev.preventDefault();
    var r = vp.getBoundingClientRect();
    var factor = ev.deltaY < 0 ? 1.12 : 0.89;
    zoomAt(factor, ev.clientX - r.left, ev.clientY - r.top);
  }}, {{ passive: false }});

  var zIn = document.getElementById("cb-zoom-in");
  var zOut = document.getElementById("cb-zoom-out");
  var zFit = document.getElementById("cb-zoom-fit");
  if (zIn) zIn.addEventListener("click", function () {{ var r = vp.getBoundingClientRect(); zoomAt(1.2, r.width * 0.5, r.height * 0.5); }});
  if (zOut) zOut.addEventListener("click", function () {{ var r = vp.getBoundingClientRect(); zoomAt(0.82, r.width * 0.5, r.height * 0.5); }});
  if (zFit) zFit.addEventListener("click", fitBoard);
  if (inspClear) inspClear.addEventListener("click", function () {{ pinnedId = null; hoveredId = null; renderHighlight(); }});
  if (frontierBtn) frontierBtn.addEventListener("click", function () {{
    frontierOnly = !frontierOnly;
    pinnedId = null;
    frontierBtn.setAttribute("aria-pressed", frontierOnly ? "true" : "false");
    frontierBtn.classList.toggle("primary", frontierOnly);
    renderHighlight();
    if (frontierOnly) {{
      var fEls = nodeEls.filter(function (el) {{ return el.classList.contains("is-frontier"); }});
      if (fEls.length) fitNodeSubset(fEls, 1.0);
    }} else {{
      fitBoard();
    }}
  }});
  var findInput = document.getElementById("cb-find");
  if (findInput) {{
    function tryJump(q) {{
      var ql = (q || "").trim().toLowerCase();
      if (!ql) return;
      var best = null;
      Object.keys(DATA.nodes).forEach(function (id) {{
        if (best) return;
        var info = DATA.nodes[id];
        if (info.kind !== "card") return;
        var full = (info.title + " (" + info.thread + "/" + info.slug + ")").toLowerCase();
        if (full === ql || (info.thread + "/" + info.slug).toLowerCase() === ql || info.slug.toLowerCase() === ql) {{
          best = id;
        }}
      }});
      if (!best) {{
        Object.keys(DATA.nodes).forEach(function (id) {{
          if (best) return;
          var info = DATA.nodes[id];
          if (info.kind !== "card") return;
          var hay = (info.title + " " + info.thread + "/" + info.slug).toLowerCase();
          if (hay.indexOf(ql) !== -1) best = id;
        }});
      }}
      if (best) {{ focusNode(best); findInput.blur(); }}
    }}
    findInput.addEventListener("change", function () {{ tryJump(findInput.value); }});
    findInput.addEventListener("keydown", function (ev) {{
      if (ev.key === "Enter") {{ ev.preventDefault(); tryJump(findInput.value); }}
    }});
  }}
  if (sourcesBtn) sourcesBtn.addEventListener("click", function () {{
    showSources = !showSources;
    vp.setAttribute("data-show-sources", showSources ? "1" : "0");
    sourcesBtn.setAttribute("aria-pressed", showSources ? "true" : "false");
    sourcesBtn.classList.toggle("primary", showSources);
    fitBoard();
  }});

  document.addEventListener("keydown", function (ev) {{
    if (ev.target && /INPUT|TEXTAREA|SELECT/.test(ev.target.tagName)) return;
    if (ev.key === "Escape" && pinnedId) {{ pinnedId = null; hoveredId = null; renderHighlight(); }}
    else if (ev.key === "0") {{ fitBoard(); }}
    else if (ev.key === "/") {{ if (findInput) {{ ev.preventDefault(); findInput.focus(); findInput.select(); }} }}
    else if (ev.key === "f" || ev.key === "F") {{ if (frontierBtn) frontierBtn.click(); }}
    else if (ev.key === "s" || ev.key === "S") {{ if (sourcesBtn) sourcesBtn.click(); }}
  }});

  fitBoard();
  window.addEventListener("resize", fitBoard);
}})();
</script>"##,
        n_threads = ws.threads.len(),
        cc = layout.card_count,
        ec = layout.edge_count,
        bc = layout.blocker_count,
        fc = layout.frontier_count,
    );

    let title = if is_workspace {
        format!("Crank Board — {} (all threads)", ws.config.name)
    } else {
        format!("Crank Board — {}", active_thread.slug)
    };
    page_shell(
        ws,
        active_thread,
        "graph",
        &title,
        mode,
        csrf_token,
        &body_inner,
    )
}

#[derive(Debug, Clone)]
pub struct SyncConflictView {
    pub path: String,
    pub reason: String,
    pub has_ours: bool,
    pub has_theirs: bool,
    pub ours_text: Option<String>,
    pub theirs_text: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SyncWebReport {
    pub ok: bool,
    pub headline: String,
    pub committed_message: Option<String>,
    pub auto_resolved: Vec<String>,
    pub warnings: Vec<String>,
    pub skipped_files: Vec<(String, String)>,
    pub changelog: crate::sync::SyncChangelog,
}

fn render_inline_code(s: &str) -> String {
    let parts: Vec<&str> = s.split('`').collect();
    if parts.len() < 3 || parts.len().is_multiple_of(2) {
        return escape_html(s);
    }
    let mut out = String::with_capacity(s.len() + 16);
    for (idx, part) in parts.iter().enumerate() {
        if idx % 2 == 1 {
            out.push_str("<code>");
            out.push_str(&escape_html(part));
            out.push_str("</code>");
        } else {
            out.push_str(&escape_html(part));
        }
    }
    out
}

fn sync_card_href(thread_card: &str) -> Option<String> {
    let (t, c) = thread_card.split_once('/')?;
    if t.is_empty() || c.is_empty() || c.contains('/') {
        return None;
    }
    Some(format!("/t/{}/c/{}", escape_html(t), escape_html(c)))
}

fn render_changelog_card_entry(entry: &str) -> (String, String) {
    let trimmed = entry.trim();
    let (first, rest) = match trimmed.find(|ch: char| ch.is_whitespace() || ch == ':') {
        Some(idx) => (
            &trimmed[..idx],
            trimmed[idx..].trim_start_matches([':', ' ']),
        ),
        None => (trimmed, ""),
    };
    let left = if let Some(href) = sync_card_href(first) {
        format!(
            r#"<a href="{href}" class="sync-mono-link">{}</a>"#,
            escape_html(first)
        )
    } else {
        format!("<code>{}</code>", escape_html(first))
    };
    let right = rest
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(rest)
        .to_string();
    (left, escape_html(&right))
}

fn summarize_commit_files(files: &[String]) -> String {
    if files.is_empty() {
        return String::new();
    }
    let mut cards = 0usize;
    let mut receipts = 0usize;
    let mut conventions = false;
    let mut library = false;
    let mut other = 0usize;
    for p in files {
        if p.starts_with("threads/") && p.contains("/cards/") && p.ends_with(".md") {
            cards += 1;
        } else if p.starts_with(".evidence/") {
            receipts += 1;
        } else if p == "conventions.toml" || p.ends_with("/conventions.toml") {
            conventions = true;
        } else if p.starts_with("library/") {
            library = true;
        } else {
            other += 1;
        }
    }
    let mut parts = Vec::new();
    if cards > 0 {
        parts.push(if cards == 1 {
            "1 card".to_string()
        } else {
            format!("{cards} cards")
        });
    }
    if conventions {
        parts.push("conventions".into());
    }
    if library {
        parts.push("library".into());
    }
    if receipts > 0 {
        parts.push(if receipts == 1 {
            "1 receipt".to_string()
        } else {
            format!("{receipts} receipts")
        });
    }
    if other > 0 {
        parts.push(if other == 1 {
            "1 file".to_string()
        } else {
            format!("{other} files")
        });
    }
    parts.join(", ")
}

fn sync_path_label(path: &str) -> (String, &'static str, Option<&'static str>) {
    if path.starts_with("threads/") && path.ends_with(".md") {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() == 4 && parts[2] == "cards" {
            let slug = parts[3].trim_end_matches(".md");
            let tc = format!("{}/{slug}", parts[1]);
            let html = if let Some(href) = sync_card_href(&tc) {
                format!(
                    r#"<a href="{href}" class="sync-mono-link">{}</a>"#,
                    escape_html(&tc)
                )
            } else {
                format!("<code>{}</code>", escape_html(&tc))
            };
            return (html, "card", None);
        }
    }
    if path == "conventions.toml" || path.ends_with("/conventions.toml") {
        return (
            format!("<code>{}</code>", escape_html(path)),
            "notation",
            Some("auto-merges by key"),
        );
    }
    if path == "library/index.toml" || path.ends_with("/sources.toml") {
        return (
            format!("<code>{}</code>", escape_html(path)),
            "library",
            Some("auto-merges by key"),
        );
    }
    if path.ends_with("/routes.toml") {
        return (
            format!("<code>{}</code>", escape_html(path)),
            "routes",
            Some("auto-merges by key"),
        );
    }
    if path.contains("/checks/") || path.starts_with("formal/") {
        return (format!("<code>{}</code>", escape_html(path)), "check", None);
    }
    if path.contains("/notes/") {
        return (format!("<code>{}</code>", escape_html(path)), "note", None);
    }
    (format!("<code>{}</code>", escape_html(path)), "file", None)
}

fn diff_line_flags(a: &[&str], b: &[&str]) -> (Vec<bool>, Vec<bool>) {
    let n = a.len();
    let m = b.len();
    let mut dp = vec![vec![0u16; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut a_diff = vec![true; n];
    let mut b_diff = vec![true; m];
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if a[i] == b[j] {
            a_diff[i] = false;
            b_diff[j] = false;
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            i += 1;
        } else {
            j += 1;
        }
    }
    (a_diff, b_diff)
}

fn render_diff_pane_lines(
    opt: Option<&str>,
    flags: &[bool],
    diff_cls: &str,
    empty_msg: &str,
) -> String {
    let Some(txt) = opt else {
        return format!(
            r#"<div class="sync-diff-empty">{}</div>"#,
            escape_html(empty_msg)
        );
    };
    let all_lines: Vec<&str> = txt.lines().collect();
    let cap = all_lines.len().min(140);
    let mut out = String::new();
    for (idx, line) in all_lines.iter().take(cap).enumerate() {
        let is_diff = flags.get(idx).copied().unwrap_or(false);
        let cls = if is_diff {
            format!("sync-diff-line {diff_cls}")
        } else {
            "sync-diff-line".to_string()
        };
        let body = if line.is_empty() {
            "&nbsp;".to_string()
        } else {
            escape_html(line)
        };
        out.push_str(&format!(r#"<div class="{cls}">{body}</div>"#));
    }
    if all_lines.len() > cap {
        out.push_str(&format!(
            r#"<div class="sync-diff-line muted">… (+{} more lines)</div>"#,
            all_lines.len() - cap
        ));
    }
    out
}

/// Conflict-safe `/sync` page. Renders inside the full `page_shell` whenever `Workspace::load`
/// succeeds (keeping every topbar tab intact with `/api/version` polling disabled), and falls
/// back cleanly to a minimal shell if `project.toml` or `thread.toml` fails to parse during a
/// merge conflict.
#[allow(clippy::too_many_arguments)]
pub fn render_sync_page(
    ws_ctx: Option<(&Workspace, &ThreadData)>,
    project_name: &str,
    default_theme: &str,
    status: &crate::sync::SyncStatus,
    conflict_views: &[SyncConflictView],
    broken_locks: &[String],
    last_probe: Option<&crate::sync::UpstreamProbe>,
    last_report: Option<&SyncWebReport>,
    flash: Option<&str>,
    auto_check_needed: bool,
    csrf_token: &str,
) -> String {
    let csrf_esc = escape_html(csrf_token);
    let active_slug = ws_ctx.map(|(_, td)| td.slug.as_str()).unwrap_or("");
    let thread_hidden = if active_slug.is_empty() {
        String::new()
    } else {
        format!(
            r#"<input type="hidden" name="t" value="{}" />"#,
            escape_html(active_slug)
        )
    };
    let theme_attr = if default_theme.eq_ignore_ascii_case("balmer") {
        "balmer"
    } else {
        "default"
    };
    let br_raw = status.branch.as_deref().unwrap_or("(detached)");
    let br = escape_html(br_raw);
    let def_br_raw = status.default_branch.as_deref().unwrap_or("main");
    let def_br = escape_html(def_br_raw);
    let is_feature_branch = status.branch.as_deref() != status.default_branch.as_deref();
    let probe_failed = last_probe.map(|p| !p.ok).unwrap_or(false);

    // Status dot and quiet single-line telemetry in `.sync-bar` (zero pills!)
    let dot_cls = if !status.is_git_repo || !status.has_origin {
        "muted"
    } else if status.in_merge_conflict || probe_failed {
        "err"
    } else if !status.overlap_paths.is_empty() || !broken_locks.is_empty() {
        "warn"
    } else {
        "clean"
    };

    let mut meta_parts: Vec<String> = Vec::new();
    if !status.is_git_repo {
        meta_parts.push("Not a Git repository".into());
    } else {
        meta_parts.push(format!("<code>{br}</code>"));
        if let Some(ref disp) = status.origin_display {
            meta_parts.push(format!("<code>{}</code>", escape_html(disp)));
        } else {
            meta_parts.push("Local repository (no origin remote)".into());
        }
        if status.in_merge_conflict {
            meta_parts.push(format!(
                r#"<span class="sync-txt-err">Paused with {} conflict(s)</span>"#,
                conflict_views.len()
            ));
        } else if let Some(probe) = last_probe {
            if probe.ok {
                let who = status
                    .git_user_name
                    .as_deref()
                    .map(|n| format!(" ({})", escape_html(n)))
                    .unwrap_or_default();
                meta_parts.push(format!("{}{who}", escape_html(&probe.summary)));
            } else {
                meta_parts.push(format!(
                    r#"<span class="sync-txt-err">{}</span>"#,
                    escape_html(&probe.summary)
                ));
            }
        } else if let Some(ref tr) = status.origin_transport {
            let who = status
                .git_user_name
                .as_deref()
                .map(|n| format!(" ({})", escape_html(n)))
                .unwrap_or_default();
            meta_parts.push(format!("{}{who}", escape_html(tr)));
        } else if let Some(ref name) = status.git_user_name {
            meta_parts.push(format!("Identity: {}", escape_html(name)));
        }
        if is_feature_branch && status.has_origin {
            meta_parts.push(format!("pulls <code>origin/{def_br}</code>"));
        }
        let checked_unix = last_probe
            .map(|p| p.checked_unix)
            .or(status.last_fetch_unix);
        if let Some(ts) = checked_unix {
            meta_parts.push(format!(
                "Checked {}",
                escape_html(&crate::sync::format_relative_age(ts))
            ));
        }
    }

    // Right-side header controls
    let bar_actions = if !status.is_git_repo {
        String::new()
    } else if status.in_merge_conflict {
        format!(
            r#"<div class="sync-actions">
  <form method="post" action="/sync/abort" style="display:inline">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    {thread_hidden}
    <button type="submit">Cancel sync</button>
  </form>
  <form method="post" action="/sync/run" style="display:inline">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    {thread_hidden}
    <button type="submit" class="primary">Finish sync &amp; push</button>
  </form>
</div>"#
        )
    } else if !status.has_origin {
        String::new()
    } else {
        let check_lbl = if probe_failed {
            "Retry check"
        } else {
            "Check upstream"
        };
        let sync_dis = if probe_failed { " disabled" } else { "" };
        format!(
            r#"<div class="sync-actions">
  <label class="sync-opt small muted">
    <input type="checkbox" name="pull_only" value="1" form="sync-run-form" />
    <span>Pull only</span>
  </label>
  <form method="post" action="/sync/check" style="display:inline">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    {thread_hidden}
    <button type="submit">{check_lbl}</button>
  </form>
  <form id="sync-run-form" method="post" action="/sync/run" style="display:inline">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    {thread_hidden}
    <button type="submit" class="primary"{sync_dis}>Sync now</button>
  </form>
</div>"#
        )
    };

    let sync_bar = format!(
        r#"<div class="sync-bar">
  <div class="sync-bar-left">
    <h1 class="sync-title">Sync</h1>
    <div class="sync-meta tabular">
      <span class="sync-dot {dot_cls}" aria-hidden="true"></span>
      {}
      <span id="sync-auto-msg" class="muted"></span>
    </div>
  </div>
  {bar_actions}
</div>"#,
        meta_parts.join(r#" <span class="sync-sep" aria-hidden="true">&middot;</span> "#)
    );

    // Flush contextual bands (flash, auth error, just-synced math changelog) — zero cards!
    let mut bands = String::new();
    if let Some(m) = flash.filter(|s| !s.trim().is_empty()) {
        bands.push_str(&format!(
            r#"<div class="sync-band sync-band-info"><div class="small">{}</div></div>"#,
            render_inline_code(m)
        ));
    }

    if let Some(probe) = last_probe.filter(|p| !p.ok && !status.in_merge_conflict) {
        let detail_html = probe
            .detail
            .as_deref()
            .map(|d| format!(r#"<div class="sync-band-mono">{}</div>"#, escape_html(d)))
            .unwrap_or_default();
        let hint_html = probe
            .hint
            .as_deref()
            .map(|h| {
                format!(
                    r#"<div class="small muted" style="margin-top:4px">{}</div>"#,
                    render_inline_code(h)
                )
            })
            .unwrap_or_default();
        bands.push_str(&format!(
            r#"<div class="sync-band sync-band-err">
  <div class="sync-band-head">{}</div>
  {detail_html}
  {hint_html}
</div>"#,
            escape_html(&probe.summary)
        ));
    }

    let suppress_duplicate_pause_report = status.in_merge_conflict
        && last_report
            .map(|r| !r.ok && r.headline.starts_with("Sync paused on "))
            .unwrap_or(false);

    if let Some(rep) = last_report.filter(|_| !suppress_duplicate_pause_report) {
        let band_cls = if rep.ok {
            "sync-band-ok"
        } else {
            "sync-band-err"
        };
        let mut sub_parts = Vec::new();
        if let Some(ref cm) = rep.committed_message {
            sub_parts.push(format!(
                "Committed <code>{}</code>",
                escape_html(cm.lines().next().unwrap_or(cm))
            ));
        }
        if !rep.auto_resolved.is_empty() {
            sub_parts.push(format!(
                "Auto-merged <code>{}</code>",
                escape_html(&rep.auto_resolved.join(", "))
            ));
        }
        let sub_html = if sub_parts.is_empty() {
            String::new()
        } else {
            format!(
                r#"<div class="small muted" style="margin-top:3px">{}</div>"#,
                sub_parts.join(" &middot; ")
            )
        };
        let mut warn_html = String::new();
        for w in &rep.warnings {
            warn_html.push_str(&format!(
                r#"<div class="small sync-txt-warn" style="margin-top:4px">{}</div>"#,
                escape_html(w)
            ));
        }
        let cl = &rep.changelog;
        let changelog_html = if cl.is_empty() {
            String::new()
        } else {
            let mut rows = String::new();
            for c in &cl.added_cards {
                let (left, right) = render_changelog_card_entry(c);
                rows.push_str(&format!(
                    r#"<div class="sync-cl-row"><span class="sync-cl-tag ok">+ card</span><span class="sync-cl-main">{left}</span><span class="sync-cl-detail muted">{right}</span></div>"#
                ));
            }
            for c in &cl.removed_cards {
                let (left, right) = render_changelog_card_entry(c);
                rows.push_str(&format!(
                    r#"<div class="sync-cl-row"><span class="sync-cl-tag err">- card</span><span class="sync-cl-main">{left}</span><span class="sync-cl-detail muted">{right}</span></div>"#
                ));
            }
            for c in &cl.newly_stale {
                let (left, right) = render_changelog_card_entry(c);
                rows.push_str(&format!(
                    r#"<div class="sync-cl-row"><span class="sync-cl-tag warn">! stale</span><span class="sync-cl-main">{left}</span><span class="sync-cl-detail sync-txt-warn">{right}</span></div>"#
                ));
            }
            for c in &cl.state_changes {
                let (left, right) = render_changelog_card_entry(c);
                rows.push_str(&format!(
                    r#"<div class="sync-cl-row"><span class="sync-cl-tag ok">~ state</span><span class="sync-cl-main">{left}</span><span class="sync-cl-detail muted">{right}</span></div>"#
                ));
            }
            for c in &cl.added_conventions {
                rows.push_str(&format!(
                    r#"<div class="sync-cl-row"><span class="sync-cl-tag muted">+ conv</span><span class="sync-cl-main"><code>{}</code></span><span class="sync-cl-detail muted">merged</span></div>"#,
                    escape_html(c)
                ));
            }
            for s in &cl.added_sources {
                rows.push_str(&format!(
                    r#"<div class="sync-cl-row"><span class="sync-cl-tag muted">+ source</span><span class="sync-cl-main"><code>{}</code></span><span class="sync-cl-detail muted">library</span></div>"#,
                    escape_html(s)
                ));
            }
            for s in &cl.hydrated_sources {
                rows.push_str(&format!(
                    r#"<div class="sync-cl-row"><span class="sync-cl-tag ok">fetched</span><span class="sync-cl-main">{}</span><span class="sync-cl-detail muted">cached</span></div>"#,
                    escape_html(s)
                ));
            }
            for w in &cl.hydrate_warnings {
                rows.push_str(&format!(
                    r#"<div class="sync-cl-row"><span class="sync-cl-tag warn">warn</span><span class="sync-cl-main sync-txt-warn">{}</span><span class="sync-cl-detail"></span></div>"#,
                    escape_html(w)
                ));
            }
            for m in &cl.missing_local_pdfs {
                rows.push_str(&format!(
                    r#"<div class="sync-cl-row"><span class="sync-cl-tag warn">pdf</span><span class="sync-cl-main">Missing local PDF {}</span><button type="button" class="sync-copy-link" onclick="copySyncCmd(this, 'autocrank source fetch --from <dir>')">Copy fetch command</button></div>"#,
                    escape_html(m)
                ));
            }
            format!(
                r#"<div class="sync-cl-block"><div class="small muted" style="font-weight:600;margin-bottom:4px">Incoming math changelog</div><div class="sync-cl-list">{rows}</div></div>"#
            )
        };
        let skipped_band = if rep.skipped_files.is_empty() {
            String::new()
        } else {
            let names: Vec<String> = rep
                .skipped_files
                .iter()
                .take(5)
                .map(|(p, _)| format!("<code>{}</code>", escape_html(p)))
                .collect();
            format!(
                r#"<div class="small muted" style="margin-top:8px">Kept local (not auto-staged): {}</div>"#,
                names.join(", ")
            )
        };
        bands.push_str(&format!(
            r#"<div class="sync-band {band_cls}">
  <div class="sync-band-head">{}</div>
  {sub_html}
  {warn_html}
  {changelog_html}
  {skipped_band}
</div>"#,
            render_inline_code(&rep.headline)
        ));
    }

    // Main architectural body below `.sync-bar` + `.sync-band`
    let main_body = if !status.is_git_repo {
        r#"<div class="sync-empty-full">
  <h2 style="margin:0 0 6px;font-size:15px">Git not initialized</h2>
  <p class="small muted" style="margin:0 0 12px;max-width:58ch">Initialize a Git repository and link a remote once to sync with collaborators.</p>
  <pre class="sync-cmd-pre">git init -b main
git remote add origin &lt;repo-url&gt;
git push -u origin main</pre>
</div>"#
            .to_string()
    } else if status.in_merge_conflict {
        let mut pause_extra = String::new();
        if let Some(rep) = last_report.filter(|_| suppress_duplicate_pause_report) {
            if !rep.auto_resolved.is_empty() {
                pause_extra.push_str(&format!(
                    r#"<div class="small muted" style="margin-top:4px">Auto-merged bookkeeping files: <code>{}</code></div>"#,
                    escape_html(&rep.auto_resolved.join(", "))
                ));
            }
            if !rep.skipped_files.is_empty() {
                let sk: Vec<String> = rep
                    .skipped_files
                    .iter()
                    .take(8)
                    .map(|(p, why)| {
                        format!(
                            "<code>{}</code> ({})",
                            escape_html(p),
                            render_inline_code(why)
                        )
                    })
                    .collect();
                pause_extra.push_str(&format!(
                    r#"<div class="small muted" style="margin-top:4px">Kept local: {}</div>"#,
                    sk.join(" &middot; ")
                ));
            }
        }
        let guidance = if conflict_views.is_empty() {
            r#"<div class="small sync-txt-ok">All file conflicts are staged. Click <strong>Finish sync &amp; push</strong> above to complete the merge.</div>"#
        } else {
            r#"<div class="small muted">Choose <strong>Keep mine</strong> or <strong>Keep theirs</strong> per file, or ask Claude / Codex to combine both proofs on disk, then click <strong>Finish sync &amp; push</strong>. Nothing has been pushed.</div>"#
        };
        let mut files_html = String::new();
        for c in conflict_views {
            let p_esc = escape_html(&c.path);
            let r_esc = escape_html(&c.reason);
            let mine_lbl = if c.has_ours {
                "Keep mine"
            } else {
                "Keep my deletion"
            };
            let theirs_lbl = if c.has_theirs {
                "Keep theirs"
            } else {
                "Accept deletion"
            };
            let action_btns = if c.path.starts_with('(') {
                String::new()
            } else {
                format!(
                    r#"<div class="sync-conflict-actions">
  <form method="post" action="/sync/resolve" style="display:inline">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    {thread_hidden}
    <input type="hidden" name="path" value="{p_esc}" />
    <input type="hidden" name="side" value="mine" />
    <button type="submit" class="primary">{mine_lbl}</button>
  </form>
  <form method="post" action="/sync/resolve" style="display:inline">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    {thread_hidden}
    <input type="hidden" name="path" value="{p_esc}" />
    <input type="hidden" name="side" value="theirs" />
    <button type="submit">{theirs_lbl}</button>
  </form>
</div>"#
                )
            };
            let diff_split = if c.path.starts_with('(') {
                String::new()
            } else {
                let ours_lines: Vec<&str> = c
                    .ours_text
                    .as_deref()
                    .map(|t| t.lines().take(140).collect())
                    .unwrap_or_default();
                let theirs_lines: Vec<&str> = c
                    .theirs_text
                    .as_deref()
                    .map(|t| t.lines().take(140).collect())
                    .unwrap_or_default();
                let (ours_flags, theirs_flags) = diff_line_flags(&ours_lines, &theirs_lines);
                let ours_html = render_diff_pane_lines(
                    c.ours_text.as_deref(),
                    &ours_flags,
                    "ours",
                    "(deleted in your branch)",
                );
                let theirs_html = render_diff_pane_lines(
                    c.theirs_text.as_deref(),
                    &theirs_flags,
                    "theirs",
                    "(deleted in collaborator branch)",
                );
                format!(
                    r#"<div class="sync-diff-split">
  <div class="sync-diff-col">
    <div class="sync-diff-col-head small muted">Yours (local)</div>
    <div class="sync-diff-code">{ours_html}</div>
  </div>
  <div class="sync-diff-col">
    <div class="sync-diff-col-head small muted">Theirs (origin/{br})</div>
    <div class="sync-diff-code">{theirs_html}</div>
  </div>
</div>"#
                )
            };
            files_html.push_str(&format!(
                r#"<section class="sync-diff-file">
  <div class="sync-diff-file-head">
    <div class="sync-diff-file-meta"><code>{p_esc}</code> <span class="small muted">&mdash; {r_esc}</span></div>
    {action_btns}
  </div>
  {diff_split}
</section>"#
            ));
        }
        format!(
            r#"<div class="sync-conflicts-scroll">
  <div class="sync-band sync-band-err">
    {guidance}
    {pause_extra}
  </div>
  {files_html}
</div>"#
        )
    } else {
        // ---- Left pane: Local (yours) ----
        let mut local_summary_parts = Vec::new();
        if status.ahead_count > 0 {
            local_summary_parts.push(format!("{} unpushed", status.ahead_count));
        }
        if !status.dirty_paths.is_empty() {
            local_summary_parts.push(format!("{} modified", status.dirty_paths.len()));
        }
        let local_summary = if local_summary_parts.is_empty() {
            "Clean".to_string()
        } else {
            local_summary_parts.join(" · ")
        };

        let mut local_rows = String::new();
        if status.git_user_name.is_none() || status.git_user_email.is_none() {
            local_rows.push_str(
                r#"<div class="sync-notice warn">
  <div class="small">Git identity is not configured. Run <code>git config user.name "Your Name"</code> and <code>git config user.email "you@example.org"</code> before syncing.</div>
</div>"#,
            );
        }
        for c in &status.unpushed_commits {
            let touched = summarize_commit_files(&c.files);
            let meta = if touched.is_empty() {
                format!(
                    "<code>{}</code> · {}",
                    escape_html(&c.short_sha),
                    escape_html(&c.relative_time)
                )
            } else {
                format!(
                    "<code>{}</code> · {} · {}",
                    escape_html(&c.short_sha),
                    escape_html(&touched),
                    escape_html(&c.relative_time)
                )
            };
            local_rows.push_str(&format!(
                r#"<div class="sync-row">
  <div class="sync-row-main">
    <div class="sync-row-title">{}</div>
    <div class="sync-row-sub small muted tabular">{meta}</div>
  </div>
  <span class="sync-row-role small muted">unpushed</span>
</div>"#,
                escape_html(&c.subject)
            ));
        }

        // Group dirty paths semantically, collapsing `.evidence/*.json` into one clean row
        let mut evidence_count = 0usize;
        let mut other_dirty: Vec<&str> = Vec::new();
        for p in &status.dirty_paths {
            if p.starts_with(".evidence/") {
                evidence_count += 1;
            } else {
                other_dirty.push(p.as_str());
            }
        }
        for p in other_dirty.iter().take(25) {
            let (label_html, role, note_opt) = sync_path_label(p);
            let note_html = note_opt
                .map(|n| format!(r#" <span class="small muted">&middot; {n}</span>"#))
                .unwrap_or_default();
            local_rows.push_str(&format!(
                r#"<div class="sync-row">
  <div class="sync-row-main">{label_html}{note_html}</div>
  <span class="sync-row-role small muted">{role}</span>
</div>"#
            ));
        }
        if other_dirty.len() > 25 {
            local_rows.push_str(&format!(
                r#"<div class="sync-row"><span class="small muted">… (+{} more files)</span></div>"#,
                other_dirty.len() - 25
            ));
        }
        if evidence_count > 0 {
            let lbl = if evidence_count == 1 {
                "1 check or referee receipt".to_string()
            } else {
                format!("{evidence_count} check &amp; referee receipts")
            };
            local_rows.push_str(&format!(
                r#"<div class="sync-row">
  <div class="sync-row-main"><span>{lbl}</span> <span class="small muted">&middot; auto-merges by hash</span></div>
  <span class="sync-row-role small muted">evidence</span>
</div>"#
            ));
        }
        if status.unpushed_commits.is_empty() && status.dirty_paths.is_empty() {
            let msg = if status.has_remote_branch {
                format!("Working tree is clean with no unpushed commits on <code>{br}</code>.")
            } else {
                format!("Working tree is clean on <code>{br}</code>.")
            };
            local_rows.push_str(&format!(r#"<p class="sync-empty small muted">{msg}</p>"#));
        }

        if !broken_locks.is_empty() {
            let links: Vec<String> = broken_locks
                .iter()
                .map(|tc| {
                    if let Some(href) = sync_card_href(tc) {
                        format!(
                            r#"<a href="{href}" class="sync-mono-link">{}</a>"#,
                            escape_html(tc)
                        )
                    } else {
                        format!("<code>{}</code>", escape_html(tc))
                    }
                })
                .collect();
            local_rows.push_str(&format!(
                r#"<div class="sync-notice warn">
  <div class="small sync-txt-warn">{} broken statement lock(s): {}</div>
  <label class="sync-opt small" style="margin-top:6px">
    <input type="checkbox" name="allow_broken_lock" value="1" form="sync-run-form" />
    <span>Override broken lock and record in commit message</span>
  </label>
</div>"#,
                broken_locks.len(),
                links.join(", ")
            ));
        }

        if !status.skipped_paths.is_empty() {
            let sk_rows: String = status
                .skipped_paths
                .iter()
                .take(15)
                .map(|(p, why)| {
                    format!(
                        r#"<div class="sync-skipped-item"><code>{}</code> <span class="muted">&mdash; {}</span></div>"#,
                        escape_html(p),
                        render_inline_code(why)
                    )
                })
                .collect();
            local_rows.push_str(&format!(
                r#"<details class="sync-skipped small">
  <summary class="muted">{} file(s) kept local (never auto-staged)</summary>
  <div class="sync-skipped-list">{sk_rows}</div>
</details>"#,
                status.skipped_paths.len()
            ));
        }

        // ---- Right pane: Upstream ----
        let total_incoming = status.behind_count + status.default_behind_count;
        let upstream_title = if status.has_origin {
            format!(r#"Upstream <code class="small muted">origin/{br}</code>"#)
        } else {
            "Upstream".to_string()
        };
        let upstream_summary = if !status.has_origin {
            "Not linked".to_string()
        } else if probe_failed {
            "Check failed".to_string()
        } else if !status.has_remote_branch {
            "New branch".to_string()
        } else if total_incoming == 0 {
            "Up to date".to_string()
        } else if !status.overlap_paths.is_empty() {
            format!(
                r#"<span class="sync-txt-warn">{total_incoming} incoming &middot; {} overlap</span>"#,
                status.overlap_paths.len()
            )
        } else {
            format!("{total_incoming} incoming")
        };

        let mut upstream_body = String::new();
        if !status.has_origin {
            let setup_cmd =
                format!("git remote add origin <repo-url>\ngit push -u origin {br_raw}");
            let setup_js = serde_json::to_string(&setup_cmd).unwrap_or_else(|_| "\"\"".into());
            upstream_body.push_str(&format!(
                r#"<div class="sync-setup">
  <p class="small muted" style="margin:0 0 10px;max-width:56ch">This repository is local-only. Link a GitHub or Git remote once to sync with collaborators:</p>
  <pre class="sync-cmd-pre">{}</pre>
  <div style="margin-top:8px;display:flex;align-items:center;gap:12px">
    <button type="button" class="sync-copy-link" onclick='copySyncCmd(this, {setup_js})'>Copy setup commands</button>
    <span class="small muted">Then reload this page.</span>
  </div>
</div>"#,
                escape_html(&setup_cmd)
            ));
        } else {
            if !status.overlap_paths.is_empty() {
                let items: Vec<String> = status
                    .overlap_paths
                    .iter()
                    .map(|p| sync_path_label(p).0)
                    .collect();
                upstream_body.push_str(&format!(
                    r#"<div class="sync-notice warn">
  <div class="small"><span class="sync-txt-warn" style="font-weight:600">Overlap detected:</span> {} also edited locally. Clicking <strong>Sync now</strong> will pause for side-by-side review before pushing.</div>
</div>"#,
                    items.join(", ")
                ));
            }
            if !status.incoming_commits.is_empty() {
                for c in &status.incoming_commits {
                    let touched = summarize_commit_files(&c.files);
                    let meta = if touched.is_empty() {
                        escape_html(&c.author)
                    } else {
                        format!(
                            "{} &middot; {}",
                            escape_html(&c.author),
                            escape_html(&touched)
                        )
                    };
                    upstream_body.push_str(&format!(
                        r#"<div class="sync-row">
  <div class="sync-row-main">
    <div class="sync-row-title">{}</div>
    <div class="sync-row-sub small muted">{meta}</div>
  </div>
  <span class="sync-row-role small muted tabular">{}</span>
</div>"#,
                        escape_html(&c.subject),
                        escape_html(&c.relative_time)
                    ));
                }
            }
            if !status.default_incoming_commits.is_empty() {
                upstream_body.push_str(&format!(
                    r#"<div class="sync-subhead small muted">Also incoming from <code>origin/{def_br}</code></div>"#
                ));
                for c in &status.default_incoming_commits {
                    let touched = summarize_commit_files(&c.files);
                    let meta = if touched.is_empty() {
                        escape_html(&c.author)
                    } else {
                        format!(
                            "{} &middot; {}",
                            escape_html(&c.author),
                            escape_html(&touched)
                        )
                    };
                    upstream_body.push_str(&format!(
                        r#"<div class="sync-row">
  <div class="sync-row-main">
    <div class="sync-row-title">{}</div>
    <div class="sync-row-sub small muted">{meta}</div>
  </div>
  <span class="sync-row-role small muted tabular">{}</span>
</div>"#,
                        escape_html(&c.subject),
                        escape_html(&c.relative_time)
                    ));
                }
            }
            if status.incoming_commits.is_empty() && status.default_incoming_commits.is_empty() {
                if !status.has_remote_branch {
                    upstream_body.push_str(&format!(
                        r#"<p class="sync-empty small muted">Branch <code>{br}</code> is not on <code>origin</code> yet. Clicking <strong>Sync now</strong> will publish <code>origin/{br}</code>.</p>"#
                    ));
                } else {
                    let latest_line = status
                        .latest_remote_commit
                        .as_ref()
                        .map(|c| {
                            format!(
                                r#"<div class="small muted" style="margin-top:8px">Latest on <code>origin/{br}</code>: <span style="color:var(--fg)">{}</span> &middot; {} &middot; {}</div>"#,
                                escape_html(&c.subject),
                                escape_html(&c.author),
                                escape_html(&c.relative_time)
                            )
                        })
                        .unwrap_or_default();
                    upstream_body.push_str(&format!(
                        r#"<div class="sync-empty"><p class="small muted" style="margin:0">Up to date with <code>origin/{br}</code>.</p>{latest_line}</div>"#
                    ));
                }
            }
        }

        format!(
            r#"<div class="sync-split">
  <section class="sync-pane sync-pane-local">
    <div class="sync-pane-head">
      <h2 class="sync-pane-title">Local</h2>
      <span class="small muted tabular">{local_summary}</span>
    </div>
    <div class="sync-pane-body">{local_rows}</div>
  </section>
  <section class="sync-pane sync-pane-upstream">
    <div class="sync-pane-head">
      <h2 class="sync-pane-title">{upstream_title}</h2>
      <span class="small muted tabular">{upstream_summary}</span>
    </div>
    <div class="sync-pane-body">{upstream_body}</div>
  </section>
</div>"#
        )
    };

    let auto_script = if auto_check_needed {
        let csrf_js = serde_json::to_string(csrf_token).unwrap_or_else(|_| "\"\"".into());
        let slug_js = serde_json::to_string(active_slug).unwrap_or_else(|_| "\"\"".into());
        format!(
            r#"<script>
  (function () {{
    var el = document.getElementById("sync-auto-msg");
    if (el) el.textContent = " \u00b7 Checking upstream\u2026";
    var body = new URLSearchParams({{ csrf: {csrf_js}, t: {slug_js} }});
    fetch("/sync/check", {{
      method: "POST",
      headers: {{ "X-Autocrank-Csrf": {csrf_js}, "X-Autocrank-Async": "1" }},
      body: body
    }}).then(function (r) {{
      if (r.ok) location.reload();
      else if (el) el.textContent = "";
    }}).catch(function () {{
      if (el) el.textContent = "";
    }});
  }})();
</script>"#
        )
    } else {
        String::new()
    };

    let copy_script = r#"<script>
  function copySyncCmd(btn, text) {
    if (!btn) return;
    var orig = btn.textContent;
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text).then(function () {
        btn.textContent = "Copied";
        setTimeout(function () { btn.textContent = orig; }, 1400);
      }).catch(function () {});
    }
  }
</script>"#;

    let body_inner = format!(
        r#"<main class="sync-shell">
  {sync_bar}
  {bands}
  {main_body}
</main>
{copy_script}
{auto_script}"#
    );

    if let Some((ws, active_thread)) = ws_ctx {
        return page_shell(
            ws,
            active_thread,
            "sync",
            "Sync",
            AccessMode::LocalEdit,
            csrf_token,
            &body_inner,
        );
    }

    let sync_dot = if status.in_merge_conflict {
        r#"<span class="sync-nav-dot err" title="Sync paused with conflict"></span>"#
    } else {
        ""
    };

    format!(
        r#"<!DOCTYPE html>
<html lang="en" data-theme="{theme_attr}">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>Sync — {proj} — autocrank</title>
  <link rel="icon" type="image/svg+xml" href="/favicon.svg" />
  <link rel="stylesheet" href="/assets/app.css" />
  <script>
    (function () {{
      try {{
        var saved = localStorage.getItem("autocrank_theme");
        if (saved === "balmer" || saved === "default") {{
          document.documentElement.setAttribute("data-theme", saved);
        }}
      }} catch (_) {{}}
    }})();
    function toggleAutocrankTheme() {{
      var cur = document.documentElement.getAttribute("data-theme") || "default";
      var next = cur === "balmer" ? "default" : "balmer";
      document.documentElement.setAttribute("data-theme", next);
      try {{ localStorage.setItem("autocrank_theme", next); }} catch (_) {{}}
    }}
  </script>
</head>
<body>
  <div class="app-frame">
    <header class="topbar">
      <div class="topbar-left">
        <a href="/" class="brand" aria-label="autocrank"><img src="/assets/wordmark.svg" alt="autocrank" class="brand-logo" /></a>
        <span class="vsep"></span>
        <nav class="nav" aria-label="Main navigation">
          <a href="/">Workbench</a>
          <a href="/graph">Board</a>
          <a href="/library">Library</a>
          <a href="/sync" class="active sync-nav-link">Sync{sync_dot}</a>
        </nav>
      </div>
      <div class="topbar-right small muted tabular">
        <span>{proj}</span>
        <span>&middot;</span>
        <span>local</span>
        <button type="button" id="theme-toggle" class="theme-btn" onclick="toggleAutocrankTheme()"><span class="balmer-swatch" aria-hidden="true"><i></i><i></i><i></i><i></i></span><span class="theme-lbl">Theme</span></button>
      </div>
    </header>
    {body_inner}
  </div>
</body>
</html>"#,
        proj = escape_html(project_name),
    )
}
