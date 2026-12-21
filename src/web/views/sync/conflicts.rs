use super::{SyncConflictView, SyncWebReport};
use crate::markdown::escape_html;

const FULL_RENDER_LIMIT: usize = 140;
const HUNK_CONTEXT: usize = 4;
const MAX_LCS_CELLS: usize = 2_000_000;
const MAX_RENDERED_LINES: usize = 600;

pub(super) struct SyncConflictsCtx<'a> {
    pub br: &'a str,
    pub is_feature_branch: bool,
    pub has_origin: bool,
    pub finish_label: &'a str,
    pub conflict_views: &'a [SyncConflictView],
    pub last_report: Option<&'a SyncWebReport>,
    pub suppress_duplicate_pause_report: bool,
    pub csrf_esc: &'a str,
    pub thread_hidden: &'a str,
}

pub(crate) fn diff_line_flags(a: &[&str], b: &[&str]) -> (Vec<bool>, Vec<bool>, usize) {
    crate::diff::diff_line_flags(a, b, MAX_LCS_CELLS)
}

fn build_hunk_ranges(total: usize, flags: &[bool], fallback_anchor: usize) -> Vec<(usize, usize)> {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for (idx, &changed) in flags.iter().enumerate() {
        if !changed {
            continue;
        }
        let start = idx.saturating_sub(HUNK_CONTEXT);
        let end = (idx + HUNK_CONTEXT + 1).min(total);
        if let Some(last) = ranges.last_mut()
            && start <= last.1 + 1
        {
            last.1 = last.1.max(end);
        } else {
            ranges.push((start, end));
        }
    }
    if ranges.is_empty() && total > 0 {
        let anchor = fallback_anchor.min(total.saturating_sub(1));
        let start = anchor.saturating_sub(HUNK_CONTEXT);
        let end = (anchor + HUNK_CONTEXT + 1).min(total);
        ranges.push((start, end));
    }
    ranges
}

fn push_diff_line(out: &mut String, idx: usize, line: &str, is_diff: bool, diff_cls: &str) {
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
    out.push_str(&format!(
        r#"<div class="{cls}"><span class="sync-diff-ln">{}</span><span class="sync-diff-txt">{body}</span></div>"#,
        idx + 1
    ));
}

pub(crate) fn render_diff_pane_lines(
    opt: Option<&str>,
    flags: &[bool],
    fallback_anchor: usize,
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
    let mut out = String::new();
    if all_lines.len() <= FULL_RENDER_LIMIT {
        for (idx, line) in all_lines.iter().enumerate() {
            let is_diff = flags.get(idx).copied().unwrap_or(false);
            push_diff_line(&mut out, idx, line, is_diff, diff_cls);
        }
        return out;
    }

    let ranges = build_hunk_ranges(all_lines.len(), flags, fallback_anchor);
    let mut prev_end = 0usize;
    let mut rendered = 0usize;
    let mut truncated_at: Option<usize> = None;
    for (start, end) in ranges {
        if start > prev_end {
            let skipped = start - prev_end;
            out.push_str(&format!(
                r#"<div class="sync-diff-hunk-sep muted">&hellip; {skipped} unchanged line(s) (lines {}&ndash;{})</div>"#,
                prev_end + 1,
                start
            ));
        }
        for (idx, line) in all_lines.iter().enumerate().take(end).skip(start) {
            if rendered >= MAX_RENDERED_LINES {
                truncated_at = Some(idx);
                break;
            }
            let is_diff = flags.get(idx).copied().unwrap_or(false);
            push_diff_line(&mut out, idx, line, is_diff, diff_cls);
            rendered += 1;
        }
        if truncated_at.is_some() {
            break;
        }
        prev_end = end;
    }
    if let Some(stop_idx) = truncated_at {
        let remaining = all_lines.len().saturating_sub(stop_idx);
        out.push_str(&format!(
            r#"<div class="sync-diff-hunk-sep muted">&hellip; (+{remaining} more line(s) omitted)</div>"#
        ));
    } else if prev_end < all_lines.len() {
        let skipped = all_lines.len() - prev_end;
        out.push_str(&format!(
            r#"<div class="sync-diff-hunk-sep muted">&hellip; {skipped} unchanged line(s) (lines {}&ndash;{})</div>"#,
            prev_end + 1,
            all_lines.len()
        ));
    }
    out
}

pub(super) fn render_sync_conflicts_body(ctx: &SyncConflictsCtx<'_>) -> String {
    let SyncConflictsCtx {
        br,
        is_feature_branch,
        has_origin,
        finish_label,
        conflict_views,
        last_report,
        suppress_duplicate_pause_report,
        csrf_esc,
        thread_hidden,
    } = *ctx;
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
        format!(
            r#"<div class="small sync-txt-ok">All file conflicts are staged. Click <strong>{finish_label}</strong> above to complete the merge.</div>"#
        )
    } else if has_origin {
        format!(
            r#"<div class="small muted">Choose <strong>Keep mine</strong> or <strong>Keep theirs</strong> per file, or merge both proofs on disk (manually or with your coding agent), then click <strong>{finish_label}</strong>. Nothing has been pushed.</div>"#
        )
    } else {
        format!(
            r#"<div class="small muted">Choose <strong>Keep mine</strong> or <strong>Keep theirs</strong> per file, or edit the merged files on disk, then click <strong>{finish_label}</strong> to commit the local merge.</div>"#
        )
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
                .map(|t| t.lines().collect())
                .unwrap_or_default();
            let theirs_lines: Vec<&str> = c
                .theirs_text
                .as_deref()
                .map(|t| t.lines().collect())
                .unwrap_or_default();
            let (ours_flags, theirs_flags, prefix) = diff_line_flags(&ours_lines, &theirs_lines);
            let ours_html = render_diff_pane_lines(
                c.ours_text.as_deref(),
                &ours_flags,
                prefix,
                "ours",
                "(deleted in your branch)",
            );
            let theirs_html = render_diff_pane_lines(
                c.theirs_text.as_deref(),
                &theirs_flags,
                prefix,
                "theirs",
                "(deleted in collaborator branch)",
            );
            let theirs_head = if !has_origin || is_feature_branch {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_file_diff_surfaces_hunks_past_line_140_with_line_numbers() {
        let mut ours_vec: Vec<String> = (1..=220).map(|i| format!("line {i}")).collect();
        let mut theirs_vec = ours_vec.clone();
        ours_vec[199] = "ours changed line 200".into();
        theirs_vec[199] = "theirs changed line 200".into();
        let ours_txt = ours_vec.join("\n");
        let theirs_txt = theirs_vec.join("\n");
        let ours_refs: Vec<&str> = ours_txt.lines().collect();
        let theirs_refs: Vec<&str> = theirs_txt.lines().collect();
        let (a_flags, b_flags, prefix) = diff_line_flags(&ours_refs, &theirs_refs);
        assert_eq!(prefix, 199);
        assert!(a_flags[199]);
        assert!(b_flags[199]);
        assert!(!a_flags[0]);

        let ours_html = render_diff_pane_lines(Some(&ours_txt), &a_flags, prefix, "ours", "empty");
        assert!(ours_html.contains("sync-diff-hunk-sep"));
        assert!(ours_html.contains(r#"<span class="sync-diff-ln">200</span>"#));
        assert!(ours_html.contains("ours changed line 200"));
        assert!(!ours_html.contains(">line 1<"));
    }
}
