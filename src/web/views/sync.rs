use super::shell::{PageChrome, inline_wordmark_svg, page_shell};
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

pub use crate::web::state::SyncWebReport;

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
        if p.starts_with("threads/")
            && p.contains("/cards/")
            && std::path::Path::new(p)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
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
    if path.starts_with("threads/")
        && std::path::Path::new(path)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
    {
        let parts: Vec<&str> = path.split('/').collect();
        if parts.len() == 4 && parts[2] == "cards" {
            let slug = std::path::Path::new(parts[3])
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or(parts[3]);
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
#[expect(
    clippy::too_many_arguments,
    reason = "conflict-safe sync page SSR renderer; consolidate into view struct later"
)]
#[expect(
    clippy::too_many_lines,
    reason = "legacy view monolith; shrinks once inline JS moves to assets/js in P2-21"
)]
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
            let setup_esc = escape_html(&setup_cmd);
            upstream_body.push_str(&format!(
                r#"<div class="sync-setup">
  <p class="small muted" style="margin:0 0 10px;max-width:56ch">This repository is local-only. Link a GitHub or Git remote once to sync with collaborators:</p>
  <pre class="sync-cmd-pre">{setup_esc}</pre>
  <div style="margin-top:8px;display:flex;align-items:center;gap:12px">
    <button type="button" class="sync-copy-link" data-copy-cmd="{setup_esc}">Copy setup commands</button>
    <span class="small muted">Then reload this page.</span>
  </div>
</div>"#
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
        let csrf_js = crate::web::state::json_for_script(&csrf_token);
        let slug_js = crate::web::state::json_for_script(&active_slug);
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
    if (typeof window.autocrankCopyText === "function") {
      window.autocrankCopyText(btn, text, "Copied", 1400);
      return;
    }
    var orig = btn.getAttribute("data-orig-label") || btn.textContent;
    btn.setAttribute("data-orig-label", orig);
    function done() {
      if (btn._copyTimer) clearTimeout(btn._copyTimer);
      btn.textContent = "Copied";
      btn._copyTimer = setTimeout(function () { btn.textContent = orig; }, 1400);
    }
    function fallback() {
      var ta = document.createElement("textarea");
      ta.value = String(text == null ? "" : text);
      ta.setAttribute("readonly", "");
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      try { if (document.execCommand("copy")) done(); } catch (_) {}
      document.body.removeChild(ta);
    }
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      navigator.clipboard.writeText(text).then(done, fallback);
    } else {
      fallback();
    }
  }
  document.addEventListener("click", function (ev) {
    var btn = ev.target && ev.target.closest ? ev.target.closest("[data-copy-cmd]") : null;
    if (!btn) return;
    copySyncCmd(btn, btn.getAttribute("data-copy-cmd") || "");
  });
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

    let sync_dot = if status.in_merge_conflict {
        r#"<span class="sync-nav-dot err" title="Sync paused with conflict"></span>"#
    } else {
        ""
    };
    let global_s = crate::settings::load_global_settings();
    let eff_theme = crate::settings::normalize_theme(global_s.theme.as_deref())
        .unwrap_or_else(|| theme_attr.to_string());
    let eff_scheme = global_s.color_scheme.unwrap_or_default().as_str();
    let wordmark_svg = inline_wordmark_svg();

    format!(
        r#"<!DOCTYPE html>
<html lang="en" data-theme="{eff_theme}" data-color-scheme="{eff_scheme}">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>Sync — {proj} — autocrank</title>
  <link rel="icon" type="image/svg+xml" href="/favicon.svg" />
  <link rel="stylesheet" href="/assets/app.css" />
</head>
<body>
  <div class="app-frame">
    <header class="topbar">
      <div class="topbar-left">
        <a href="/" class="brand" aria-label="autocrank">{wordmark_svg}</a>
        <span class="vsep"></span>
        <nav class="nav" aria-label="Main navigation">
          <a href="/">Workbench</a>
          <a href="/graph">Board</a>
          <a href="/library">Library</a>
          <a href="/sync" class="active sync-nav-link">Sync{sync_dot}</a>
        </nav>
      </div>
      <div class="topbar-right small muted tabular">
        <span class="topbar-meta"><span>{proj}</span><span>&middot;</span><span>local</span></span>
        <a href="/settings" class="settings-nav-link" title="Settings" aria-label="Settings"><svg width="14" height="14" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><circle cx="12" cy="12" r="3"></circle><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9c.26.6.85 1 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z"></path></svg><span class="settings-nav-label">Settings</span></a>
      </div>
    </header>
    {body_inner}
  </div>
</body>
</html>"#,
        proj = escape_html(project_name),
    )
}
