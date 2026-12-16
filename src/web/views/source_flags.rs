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
/// Uncited 0-excerpt `external_ref`/`scanned_pdf` sources stay muted (`0 EX`) until a card
/// relies on them, while permanent caveat sources always warn.
pub(super) fn library_source_tree_status(
    src: &LibrarySource,
    susp_ct: usize,
    todo_ct: usize,
    ver_ct: usize,
    ex_total: usize,
    active_cites: usize,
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
    } else if src.provenance.is_caveat_source() || (src.provenance.is_tainted() && active_cites > 0)
    {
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

/// Count active card citations to `sid` as `(total_cites, bare_cites)` where `bare_cites`
/// counts citations without an `#excerpt` fragment.
pub(super) fn source_active_citation_counts(ws: &Workspace, sid: &str) -> (usize, usize) {
    let mut total = 0usize;
    let mut bare = 0usize;
    for td in ws.threads.values() {
        for cdoc in td.claims.values() {
            if cdoc.frontmatter.lifecycle != crate::model::Lifecycle::Active {
                continue;
            }
            for raw in &cdoc.frontmatter.sources {
                let (s, ex) = crate::library::parse_source_ref(raw);
                if s == sid {
                    total += 1;
                    if ex.is_none() {
                        bare += 1;
                    }
                }
            }
        }
    }
    (total, bare)
}

/// Compute the provenance badge class for a Library source detail header.
pub(super) fn library_source_prov_badge_class(
    src: &LibrarySource,
    ex_total: usize,
    unverified_count: usize,
    active_cites: usize,
    bare_cites: usize,
) -> &'static str {
    if src.provenance.is_caveat_source()
        || (src.provenance.is_tainted()
            && (unverified_count > 0 || (ex_total == 0 && active_cites > 0) || bare_cites > 0))
    {
        "warning"
    } else {
        "muted"
    }
}

/// Compute the accent rule tone for a Library source detail header.
pub(super) fn library_source_head_tone(
    src: &LibrarySource,
    src_has_suspect: bool,
    unverified_count: usize,
    ex_total: usize,
    active_cites: usize,
    bare_cites: usize,
) -> &'static str {
    if src_has_suspect {
        "err"
    } else if unverified_count > 0
        || !src.scan_flags.is_empty()
        || src.provenance.is_caveat_source()
        || (src.provenance.is_tainted() && ((ex_total == 0 && active_cites > 0) || bare_cites > 0))
    {
        "warn"
    } else if ex_total == 0 {
        "mute"
    } else {
        "ok"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::SourceProvenance;

    fn sample_source(provenance: SourceProvenance) -> LibrarySource {
        LibrarySource {
            citation: "Sample Reference".into(),
            provenance,
            kind: None,
            arxiv_id: None,
            doi: None,
            url: None,
            pdf_url: None,
            identifier: None,
            bibtex: None,
            ref_note: String::new(),
            pdf_blob: None,
            tex_dir: None,
            text_cache: None,
            transcript: None,
            sha256: None,
            scan_flags: Vec::new(),
        }
    }

    #[test]
    fn uncited_zero_excerpt_external_ref_is_muted() {
        let src = sample_source(SourceProvenance::ExternalRef);
        assert_eq!(
            library_source_tree_status(&src, 0, 0, 0, 0, 0),
            ("mute", "0 EX".to_string())
        );
        assert_eq!(library_source_head_tone(&src, false, 0, 0, 0, 0), "mute");
        assert_eq!(library_source_prov_badge_class(&src, 0, 0, 0, 0), "muted");
    }

    #[test]
    fn cited_zero_excerpt_external_ref_warns() {
        let src = sample_source(SourceProvenance::ExternalRef);
        assert_eq!(
            library_source_tree_status(&src, 0, 0, 0, 0, 1),
            ("warn", "0 EX".to_string())
        );
        assert_eq!(library_source_head_tone(&src, false, 0, 0, 1, 1), "warn");
        assert_eq!(library_source_prov_badge_class(&src, 0, 0, 1, 1), "warning");
    }

    #[test]
    fn uncited_zero_excerpt_caveat_source_still_warns() {
        let src = sample_source(SourceProvenance::UnrefereedPreprint);
        assert_eq!(
            library_source_tree_status(&src, 0, 0, 0, 0, 0),
            ("warn", "0 EX".to_string())
        );
        assert_eq!(library_source_head_tone(&src, false, 0, 0, 0, 0), "warn");
        assert_eq!(library_source_prov_badge_class(&src, 0, 0, 0, 0), "warning");
    }

    #[test]
    fn verified_external_ref_clears_unless_cited_bare() {
        let src = sample_source(SourceProvenance::ExternalRef);
        assert_eq!(
            library_source_tree_status(&src, 0, 0, 2, 2, 2),
            ("ok", String::new())
        );
        assert_eq!(library_source_head_tone(&src, false, 0, 2, 2, 0), "ok");
        assert_eq!(library_source_prov_badge_class(&src, 2, 0, 2, 0), "muted");
        assert_eq!(library_source_head_tone(&src, false, 0, 2, 3, 1), "warn");
        assert_eq!(library_source_prov_badge_class(&src, 2, 0, 3, 1), "warning");
    }
}
