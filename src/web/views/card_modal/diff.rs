use crate::markdown::escape_html;

pub fn render_claim_diff_fragment(heading_html: &str, raw_diff: &str) -> String {
    if raw_diff.is_empty() {
        return format!(r#"<div class="diff-meta">{heading_html}</div>"#);
    }

    let mut lines_html = String::new();
    for line in raw_diff.lines() {
        let cls = if line.starts_with("+++")
            || line.starts_with("---")
            || line.starts_with("diff ")
            || line.starts_with("index ")
        {
            "diff-line muted"
        } else if line.starts_with("@@") {
            "diff-line diff-hunk"
        } else if line.starts_with('+') {
            "diff-line diff-add"
        } else if line.starts_with('-') {
            "diff-line diff-del"
        } else {
            "diff-line"
        };
        lines_html.push_str(&format!(
            r#"<div class="{cls}">{}</div>"#,
            escape_html(line)
        ));
    }

    format!(
        r#"<div class="diff-meta">{heading_html}</div><div class="diff-view cm-diff-view">{lines_html}</div>"#
    )
}
