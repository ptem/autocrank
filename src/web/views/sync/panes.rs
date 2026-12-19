use super::render_inline_code;
use crate::markdown::escape_html;

fn sync_card_href(thread_card: &str) -> Option<String> {
    let (t, c) = thread_card.split_once('/')?;
    if t.is_empty() || c.is_empty() || c.contains('/') {
        return None;
    }
    Some(format!("/t/{}/c/{}", escape_html(t), escape_html(c)))
}

pub(super) fn render_changelog_card_entry(entry: &str) -> (String, String) {
    let trimmed = entry.trim();
    let (first, rest) = match trimmed.find(|ch: char| ch.is_whitespace() || ch == ':') {
        Some(idx) => (
            &trimmed[..idx],
            trimmed[idx..].trim_start_matches([':', ' ']),
        ),
        None => (trimmed, ""),
    };
    let left = if let Some(href) = sync_card_href(first) {
        let first_e = escape_html(first);
        format!(
            r#"<a href="{href}" data-card-modal="{first_e}" class="sync-mono-link">{first_e}</a>"#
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

pub(super) fn sync_path_label(path: &str) -> (String, &'static str, Option<&'static str>) {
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
                let tc_e = escape_html(&tc);
                format!(
                    r#"<a href="{href}" data-card-modal="{tc_e}" class="sync-mono-link">{tc_e}</a>"#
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

pub(super) fn render_sync_local_pane(
    status: &crate::sync::SyncStatus,
    broken_locks: &[String],
    br: &str,
) -> (String, String) {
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

    (local_summary, local_rows)
}

pub(super) fn render_sync_upstream_pane(
    status: &crate::sync::SyncStatus,
    br_raw: &str,
    br: &str,
    def_br: &str,
    probe_failed: bool,
) -> (String, String, String) {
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
        let setup_cmd = format!("git remote add origin <repo-url>\ngit push -u origin {br_raw}");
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
        let append_commits = |out: &mut String, commits: &[crate::sync::CommitBrief]| {
            for c in commits {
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
                out.push_str(&format!(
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
        };
        append_commits(&mut upstream_body, &status.incoming_commits);
        if !status.default_incoming_commits.is_empty() {
            upstream_body.push_str(&format!(
                r#"<div class="sync-subhead small muted">Also incoming from <code>origin/{def_br}</code></div>"#
            ));
            append_commits(&mut upstream_body, &status.default_incoming_commits);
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

    (upstream_title, upstream_summary, upstream_body)
}
