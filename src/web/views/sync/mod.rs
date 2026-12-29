mod conflicts;
mod panes;

use super::shell::{PageChrome, inline_wordmark_svg, page_shell, render_fallback_head_and_body};
use crate::markdown::escape_html;
use crate::workspace::{ThreadData, Workspace};

#[derive(Debug, Clone)]
pub struct SyncConflictView {
    pub path: String,
    pub reason: String,
    pub has_ours: bool,
    pub has_theirs: bool,
    pub ours_text: Option<String>,
    pub theirs_text: Option<String>,
}

pub use crate::web::types::SyncWebReport;

fn sync_finish_label(status: &crate::sync::SyncStatus) -> &'static str {
    if !status.has_origin {
        "Finish merge"
    } else if status.paused_pull_only {
        "Finish pull"
    } else {
        "Finish sync &amp; push"
    }
}

pub(super) fn render_inline_code(s: &str) -> String {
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

fn render_sync_bar(
    status: &crate::sync::SyncStatus,
    conflict_views: &[SyncConflictView],
    broken_locks: &[String],
    last_probe: Option<&crate::sync::UpstreamProbe>,
    csrf_esc: &str,
    thread_hidden: &str,
) -> String {
    let br_raw = status.branch.as_deref().unwrap_or("(detached)");
    let br = escape_html(br_raw);
    let def_br_raw = status.default_branch.as_deref().unwrap_or("main");
    let def_br = escape_html(def_br_raw);
    let is_feature_branch = status.branch.as_deref() != status.default_branch.as_deref();
    let probe_failed = last_probe.map(|p| !p.ok).unwrap_or(false);

    // Status dot and quiet single-line telemetry in `.sync-bar` (zero pills!)
    let dot_cls = if status.git_missing {
        "err"
    } else if !status.is_git_repo {
        "muted"
    } else if status.in_merge_conflict || (status.has_origin && probe_failed) {
        "err"
    } else if !status.has_origin {
        "muted"
    } else if !status.overlap_paths.is_empty() || !broken_locks.is_empty() {
        "warn"
    } else {
        "clean"
    };

    let mut meta_parts: Vec<String> = Vec::new();
    if status.git_missing {
        meta_parts
            .push(r#"<span class="sync-txt-err">Git executable not found on PATH</span>"#.into());
    } else if !status.is_git_repo {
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
        } else if status.has_origin
            && let Some(probe) = last_probe
        {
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

    let bar_actions = if !status.is_git_repo {
        String::new()
    } else if status.in_merge_conflict {
        let finish_label = sync_finish_label(status);
        let pull_only_hidden = if !status.has_origin || status.paused_pull_only {
            r#"<input type="hidden" name="pull_only" value="1" />"#
        } else {
            ""
        };
        format!(
            r#"<div class="sync-actions">
  <form method="post" action="/sync/abort" style="display:inline"><input type="hidden" name="csrf" value="{csrf_esc}" />{thread_hidden}<button type="submit">Cancel sync</button></form>
  <form method="post" action="/sync/run" style="display:inline"><input type="hidden" name="csrf" value="{csrf_esc}" />{thread_hidden}{pull_only_hidden}<button type="submit" class="primary">{finish_label}</button></form>
</div>"#
        )
    } else if !status.has_origin {
        let dis = if status.dirty_paths.is_empty() {
            " disabled"
        } else {
            ""
        };
        format!(
            r#"<div class="sync-actions"><form method="post" action="/sync/commit" class="sync-commit-form" data-save-form="1"><input type="hidden" name="csrf" value="{csrf_esc}" />{thread_hidden}<input type="text" name="message" class="sync-commit-input" placeholder="Commit message (optional)" aria-label="Optional commit message"{dis} /><button type="submit" class="primary"{dis}>Commit local changes</button></form></div>"#
        )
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

    format!(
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
    )
}

fn render_sync_bands(
    status: &crate::sync::SyncStatus,
    last_probe: Option<&crate::sync::UpstreamProbe>,
    last_report: Option<&SyncWebReport>,
    flash: Option<&str>,
    suppress_duplicate_pause_report: bool,
) -> String {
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
                let (left, right) = panes::render_changelog_card_entry(c);
                rows.push_str(&format!(
                    r#"<div class="sync-cl-row"><span class="sync-cl-tag ok">+ card</span><span class="sync-cl-main">{left}</span><span class="sync-cl-detail muted">{right}</span></div>"#
                ));
            }
            for c in &cl.removed_cards {
                let (left, right) = panes::render_changelog_card_entry(c);
                rows.push_str(&format!(
                    r#"<div class="sync-cl-row"><span class="sync-cl-tag err">- card</span><span class="sync-cl-main">{left}</span><span class="sync-cl-detail muted">{right}</span></div>"#
                ));
            }
            for c in &cl.newly_stale {
                let (left, right) = panes::render_changelog_card_entry(c);
                rows.push_str(&format!(
                    r#"<div class="sync-cl-row"><span class="sync-cl-tag warn">! stale</span><span class="sync-cl-main">{left}</span><span class="sync-cl-detail sync-txt-warn">{right}</span></div>"#
                ));
            }
            for c in &cl.state_changes {
                let (left, right) = panes::render_changelog_card_entry(c);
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
                    r#"<div class="sync-cl-row"><span class="sync-cl-tag warn">pdf</span><span class="sync-cl-main">Missing local PDF {}</span><button type="button" class="sync-copy-link" data-copy-cmd="autocrank source fetch --from &lt;dir&gt;">Copy fetch command</button></div>"#,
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

    bands
}

fn render_sync_fallback_shell(
    project_name: &str,
    fallback_eff: &crate::settings::EffectiveSettings,
    in_merge_conflict: bool,
    body_inner: &str,
) -> String {
    let sync_dot = if in_merge_conflict {
        r#"<span class="sync-nav-dot err" title="Sync paused with conflict"></span>"#
    } else {
        ""
    };
    let eff_theme = escape_html(&fallback_eff.theme);
    let eff_scheme = fallback_eff.color_scheme.as_str();
    let (head_css, stamped_body) = render_fallback_head_and_body(fallback_eff, body_inner);
    format!(
        r#"<!DOCTYPE html>
<html lang="en" data-theme="{eff_theme}" data-color-scheme="{eff_scheme}">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>Sync &middot; {proj} &middot; autocrank</title>
  <link rel="icon" type="image/svg+xml" href="/favicon.svg" />
  {head_css}
</head>
<body>
  <div class="app-frame">
    <header class="topbar">
      <div class="topbar-left">
        <a href="/" class="brand" aria-label="autocrank">{wordmark_svg}</a>
        <span class="vsep"></span>
        <nav class="nav" aria-label="Main navigation">
          <a href="/">Lab</a>
          <a href="/graph">Board</a>
          <a href="/manuscript">Manuscript</a>
          <a href="/library">Library</a>
          <a href="/sync" class="active sync-nav-link" aria-current="page">Sync{sync_dot}</a>
        </nav>
      </div>
      <div class="topbar-right small muted tabular">
        <span class="topbar-meta"><span>{proj}</span><span>&middot;</span><span>local</span></span>
        <a href="/settings" class="settings-nav-link" title="Settings" aria-label="Settings"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="3"></circle><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"></path></svg><span class="settings-nav-label">Settings</span></a>
      </div>
    </header>
    {stamped_body}
  </div>
</body>
</html>"#,
        proj = escape_html(project_name),
        wordmark_svg = inline_wordmark_svg(),
    )
}

/// Renders the `/sync` page. Uses the standard `page_shell` whenever `Workspace::load`
/// succeeds (keeping every topbar tab intact with `/api/version` polling disabled), and falls
/// back cleanly to a minimal shell if `project.toml` or `thread.toml` fails to parse during a
/// merge conflict.
#[expect(
    clippy::too_many_arguments,
    reason = "conflict-safe sync page SSR renderer accepting optional workspace context, git status, conflicts, probe, and flash"
)]
pub fn render_sync_page(
    ws_ctx: Option<(&Workspace, &ThreadData)>,
    project_name: &str,
    fallback_eff: &crate::settings::EffectiveSettings,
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
    let br_raw = status.branch.as_deref().unwrap_or("(detached)");
    let br = escape_html(br_raw);
    let def_br = escape_html(status.default_branch.as_deref().unwrap_or("main"));
    let probe_failed = last_probe.map(|p| !p.ok).unwrap_or(false);

    let sync_bar = render_sync_bar(
        status,
        conflict_views,
        broken_locks,
        last_probe,
        &csrf_esc,
        &thread_hidden,
    );
    let suppress_duplicate_pause_report =
        status.in_merge_conflict && last_report.is_some_and(|r| r.paused_on_conflict);
    let bands = render_sync_bands(
        status,
        last_probe,
        last_report,
        flash,
        suppress_duplicate_pause_report,
    );

    let main_body = if status.git_missing {
        r#"<div class="sync-empty-full">
  <h2 style="margin:0 0 6px;font-size:15px">Git not installed</h2>
  <p class="small muted" style="margin:0 0 12px;max-width:58ch">The <code>git</code> executable was not found on <code>PATH</code>. Install Git and restart <code>autocrank serve</code> to use Sync.</p>
</div>"#
            .to_string()
    } else if !status.is_git_repo {
        r#"<div class="sync-empty-full">
  <h2 style="margin:0 0 6px;font-size:15px">Git not initialized</h2>
  <p class="small muted" style="margin:0 0 12px;max-width:58ch">Initialize a Git repository and link a remote once to sync with collaborators.</p>
  <pre class="sync-cmd-pre">git init -b main
git remote add origin &lt;repo-url&gt;
git push -u origin main</pre>
</div>"#
            .to_string()
    } else if status.in_merge_conflict {
        let is_feature_branch = status.branch.as_deref() != status.default_branch.as_deref();
        let finish_label = sync_finish_label(status);
        conflicts::render_sync_conflicts_body(&conflicts::SyncConflictsCtx {
            br: &br,
            is_feature_branch,
            has_origin: status.has_origin,
            finish_label,
            conflict_views,
            last_report,
            suppress_duplicate_pause_report,
            csrf_esc: &csrf_esc,
            thread_hidden: &thread_hidden,
        })
    } else {
        let (local_summary, local_rows) = panes::render_sync_local_pane(status, broken_locks, &br);
        let (upstream_title, upstream_summary, upstream_body) =
            panes::render_sync_upstream_pane(status, br_raw, &br, &def_br, probe_failed);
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

    let auto_attrs = if auto_check_needed {
        format!(
            r#" data-auto-check="1" data-auto-check-csrf="{}" data-auto-check-thread="{}""#,
            escape_html(csrf_token),
            escape_html(active_slug)
        )
    } else {
        String::new()
    };

    let body_inner = format!(
        r#"<main class="sync-shell"{auto_attrs}>
  {sync_bar}
  {bands}
  {main_body}
</main>
<script src="/assets/js/sync.js" defer></script>"#
    );

    if let Some((ws, active_thread)) = ws_ctx {
        let sync_ind = if status.in_merge_conflict {
            crate::sync::SyncNavIndicator::Conflict
        } else if status.behind_count > 0 {
            crate::sync::SyncNavIndicator::Behind(status.behind_count)
        } else {
            crate::sync::SyncNavIndicator::Clean
        };
        return page_shell(
            ws,
            active_thread,
            "sync",
            "Sync",
            PageChrome::local_edit(csrf_token, sync_ind),
            &body_inner,
        );
    }

    render_sync_fallback_shell(
        project_name,
        fallback_eff,
        status.in_merge_conflict,
        &body_inner,
    )
}
