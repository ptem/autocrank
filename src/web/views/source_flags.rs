use crate::library::parse_scan_flag;
use crate::markdown::escape_html;
use crate::workspace::Workspace;

pub(super) fn human_flag_label(code: &str) -> &'static str {
    match code {
        "prompt_injection" => "Prompt injection",
        "hidden_pdf_text" => "Hidden PDF text",
        "hidden_tex_text" => "Hidden TeX text",
        "llm_artifact" => "LLM artifact",
        _ => "Import flag",
    }
}

/// Render a quiet, flat hairline advisory note for a source's soft `scan_flags`.
/// Returns an empty string when clean (`quiet-when-clean`).
pub(super) fn render_source_scan_flags_inline(flags: &[String]) -> String {
    if flags.is_empty() {
        return String::new();
    }
    let items: Vec<String> = flags
        .iter()
        .map(|raw| {
            let (code, detail) = parse_scan_flag(raw);
            format!(
                "<strong>{}</strong>: {}",
                escape_html(human_flag_label(code)),
                escape_html(detail)
            )
        })
        .collect();
    format!(
        r#"<div class="source-scan-note small" role="note"><span class="rr-status-inline warning"><span class="rr-dot warning"></span>Import flag</span> {}</div>"#,
        items.join(" &middot; ")
    )
}

/// Lookup a library source by slug and render its inline soft-flag note (empty if missing or clean).
pub(super) fn source_scan_flags_for(ws: &Workspace, sid: &str) -> String {
    ws.library
        .index
        .sources
        .get(sid)
        .map_or_else(String::new, |s| {
            render_source_scan_flags_inline(&s.scan_flags)
        })
}

/// Render a flat hairline erratum banner for an excerpt with a confirmed published error.
pub(super) fn render_excerpt_erratum_banner(
    ws: &Workspace,
    fm: &crate::model::ExcerptFrontmatter,
    direct_active_citers: usize,
) -> String {
    let Some(note) = fm.erratum_note() else {
        return String::new();
    };
    let sup_html = fm
        .superseded_by_card()
        .map(|raw| {
            if let Some((t, c)) = raw.split_once('/')
                && ws.card(t, c).is_some()
            {
                let href = escape_html(&crate::web::urls::card_url(t, c));
                let raw_e = escape_html(raw);
                format!(
                    r#" &middot; Superseded by <a class="chip-hairline" href="{href}" data-card-modal="{raw_e}">{raw_e}</a>"#
                )
            } else {
                format!(
                    r#" &middot; Superseded by <code>{}</code>"#,
                    escape_html(raw)
                )
            }
        })
        .unwrap_or_default();
    let tone = if direct_active_citers > 0 {
        "error"
    } else {
        "muted"
    };
    let label = if direct_active_citers > 0 {
        format!("Erratum ({direct_active_citers} active citer(s) blocked)")
    } else {
        "Confirmed erratum".to_string()
    };
    format!(
        r#"<div class="ex-erratum-note tone-{tone} small" role="note"><span class="rr-status-inline {tone}"><span class="rr-dot {tone}"></span>{label}</span> {}{sup_html}</div>"#,
        escape_html(note),
    )
}
