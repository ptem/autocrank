use super::{SyncConflictView, SyncWebReport};
use crate::markdown::escape_html;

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

pub(super) fn render_sync_conflicts_body(
    br: &str,
    is_feature_branch: bool,
    conflict_views: &[SyncConflictView],
    last_report: Option<&SyncWebReport>,
    suppress_duplicate_pause_report: bool,
    csrf_esc: &str,
    thread_hidden: &str,
) -> String {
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
                        super::render_inline_code(why)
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
            let theirs_head = if is_feature_branch {
                "Theirs (incoming)".to_string()
            } else {
                format!("Theirs (origin/{br})")
            };
            format!(
                r#"<div class="sync-diff-split">
  <div class="sync-diff-col">
    <div class="sync-diff-col-head small muted">Yours (local)</div>
    <div class="sync-diff-code">{ours_html}</div>
  </div>
  <div class="sync-diff-col">
    <div class="sync-diff-col-head small muted">{theirs_head}</div>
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
}
