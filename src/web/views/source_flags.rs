use crate::library::parse_scan_flag;
use crate::markdown::escape_html;
use crate::model::LibrarySource;
use crate::workspace::Workspace;

fn human_flag_label(code: &str) -> &'static str {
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

/// Compute the single compact status chip `(tone, code)` for a Library tree source card.
/// Places `FLAG` right after `CAVEAT` so newly imported 0-excerpt flagged papers surface clearly
/// without breaking fixed card heights or overriding `SUSP`/`VER` states.
pub(super) fn library_source_tree_status(
    src: &LibrarySource,
    susp_ct: usize,
    todo_ct: usize,
    ver_ct: usize,
    ex_total: usize,
) -> (&'static str, String) {
    if susp_ct > 0 {
        ("err", format!("{susp_ct} SUSP"))
    } else if todo_ct > 0 {
        ("warn", format!("{ver_ct}/{ex_total} VER"))
    } else if ex_total > 0 && src.provenance.is_caveat_source() {
        ("warn", "CAVEAT".to_string())
    } else if !src.scan_flags.is_empty() {
        ("warn", "FLAG".to_string())
    } else if ex_total > 0 {
        ("ok", String::new())
    } else if src.provenance.is_tainted() {
        ("warn", "0 EX".to_string())
    } else {
        ("mute", "0 EX".to_string())
    }
}

/// Render the inline status note beside an excerpt title (suspect or receipt integrity failure).
pub(super) fn excerpt_header_status_note(
    is_suspect: bool,
    eff_status: crate::library::EffectiveExcerptStatus,
) -> &'static str {
    if is_suspect {
        r#"<span class="meta-sep">|</span><span class="mono t-err">pauses frontier</span>"#
    } else {
        match eff_status {
            crate::library::EffectiveExcerptStatus::UnreadableReceipt => {
                r#"<span class="meta-sep">|</span><span class="mono t-err">unreadable verification receipt</span>"#
            }
            crate::library::EffectiveExcerptStatus::ModifiedAfterVerify => {
                r#"<span class="meta-sep">|</span><span class="mono t-warn">modified after verify</span>"#
            }
            crate::library::EffectiveExcerptStatus::MissingReceipt => {
                r#"<span class="meta-sep">|</span><span class="mono t-warn">missing verification receipt</span>"#
            }
            _ => "",
        }
    }
}

/// Compute the accent rule tone for a Library source detail header.
pub(super) fn library_source_head_tone(
    src: &LibrarySource,
    src_has_suspect: bool,
    unverified_count: usize,
    ex_total: usize,
) -> &'static str {
    if src_has_suspect {
        "err"
    } else if unverified_count > 0
        || !src.scan_flags.is_empty()
        || src.provenance.is_caveat_source()
        || (ex_total == 0 && src.provenance.is_tainted())
    {
        "warn"
    } else {
        "ok"
    }
}
