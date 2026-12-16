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

/// Render the inline status note beside an excerpt title (suspect, erratum, or receipt integrity failure).
pub(super) fn excerpt_header_status_note(
    is_suspect: bool,
    has_erratum: bool,
    eff_status: crate::library::EffectiveExcerptStatus,
) -> &'static str {
    if is_suspect {
        r#"<span class="meta-sep">|</span><span class="mono t-err">pauses frontier</span>"#
    } else if has_erratum {
        ""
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
                format!(
                    r#" &middot; Superseded by <a class="chip-hairline" href="{href}">{}</a>"#,
                    escape_html(raw)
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

/// Render the verify/advance and suspect toolbar forms for an excerpt header.
pub(super) fn render_excerpt_verify_and_suspect_btns(
    sid_esc: &str,
    ex_esc: &str,
    title_esc: &str,
    csrf_esc: &str,
    hidden_t_val: &str,
    verify_label: &str,
    flags: (bool, bool, bool),
) -> (String, String) {
    let (is_verified, has_next_todo, is_suspect) = flags;
    let verify_btn = if is_verified {
        String::new()
    } else if has_next_todo {
        format!(
            r#"<form method="post" action="/library/{sid_esc}/e/{ex_esc}/verify" style="display:inline-flex;gap:8px;align-items:center" data-lib-dirty-guard="1">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="hidden" name="t" class="js-active-thread" value="{hidden_t_val}" />
  <button type="submit">{verify_label}</button>
  <button type="submit" name="advance" value="1" class="primary">Verify &amp; next</button>
</form>"#
        )
    } else {
        format!(
            r#"<form method="post" action="/library/{sid_esc}/e/{ex_esc}/verify" style="display:inline" data-lib-dirty-guard="1">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="hidden" name="t" class="js-active-thread" value="{hidden_t_val}" />
  <button type="submit" class="primary">{verify_label}</button>
</form>"#
        )
    };
    let suspect_btn = if is_suspect {
        format!(
            r#"<form method="post" action="/library/{sid_esc}/e/{ex_esc}/suspect" style="display:inline" data-lib-dirty-guard="1">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="hidden" name="t" class="js-active-thread" value="{hidden_t_val}" />
  <input type="hidden" name="suspect" value="0" />
  <button type="submit" class="btn-danger is-on">Clear suspect</button>
</form>"#
        )
    } else {
        format!(
            r#"<button type="button" class="btn-danger" data-lib-suspect-open="1" data-src-id="{sid_esc}" data-ex-slug="{ex_esc}" data-ex-title="{title_esc}">Flag as suspect</button>"#
        )
    };
    (verify_btn, suspect_btn)
}

/// Render the Record/Edit erratum toolbar button for an excerpt header.
pub(super) fn render_excerpt_erratum_btn(
    sid_esc: &str,
    ex_esc: &str,
    fm: &crate::model::ExcerptFrontmatter,
    default_superseded_by: Option<&str>,
) -> String {
    let has_err = fm.has_erratum();
    let lbl = if has_err {
        "Edit erratum"
    } else {
        "Record erratum"
    };
    let note_attr = escape_html(fm.erratum_note().unwrap_or(""));
    let sup_attr = escape_html(
        fm.superseded_by_card()
            .or(default_superseded_by)
            .unwrap_or(""),
    );
    let has_attr = if has_err { "1" } else { "0" };
    format!(
        r#"<button type="button" data-lib-erratum-open="1" data-src-id="{sid_esc}" data-ex-slug="{ex_esc}" data-erratum-has="{has_attr}" data-erratum-note="{note_attr}" data-erratum-sup="{sup_attr}">{lbl}</button>"#
    )
}

/// Render the "Edit metadata" trigger button carrying blast-radius data attributes.
pub(super) fn render_edit_source_btn(
    ws: &Workspace,
    sid: &str,
    src: &LibrarySource,
    active_excerpt: Option<&str>,
) -> String {
    let sid_esc = escape_html(sid);
    let (direct_cites, total_blast, _) = crate::frontier::source_citation_blast_radius(ws, sid);
    let ex_attr = active_excerpt.map(escape_html).unwrap_or_default();
    format!(
        r#"<button type="button" data-lib-edit-open="1" data-src-id="{sid_esc}" data-src-excerpt="{ex_attr}" data-src-citation="{cit_attr}" data-src-kind="{kind_attr}" data-src-doi="{doi_attr}" data-src-url="{url_attr}" data-src-identifier="{ident_attr}" data-src-note="{note_attr}" data-src-direct="{direct_cites}" data-src-total="{total_blast}">Edit metadata</button>"#,
        cit_attr = escape_html(&src.citation),
        kind_attr = escape_html(src.effective_kind().label()),
        doi_attr = escape_html(src.doi.as_deref().unwrap_or("")),
        url_attr = escape_html(src.safe_web_url().unwrap_or("")),
        ident_attr = escape_html(src.identifier.as_deref().unwrap_or("")),
        note_attr = escape_html(&src.ref_note),
    )
}

/// Render the Library erratum modal dialog (LocalEdit only).
pub(super) fn render_library_erratum_dialog(csrf_esc: &str, t_slug_esc: &str) -> String {
    format!(
        r#"<dialog id="lib-erratum-dialog" class="confirm-dialog lib-add-dialog" aria-labelledby="lib-erratum-dialog-title">
  <div class="lib-add-dialog-head">
    <div style="display:flex;align-items:baseline;gap:8px;min-width:0">
      <h2 id="lib-erratum-dialog-title">Record confirmed erratum</h2>
      <code id="lib-erratum-ex-ref" class="mono small muted truncate"></code>
    </div>
    <button type="button" id="lib-erratum-close" class="ctrl-sm">Close</button>
  </div>
  <div class="lib-add-dialog-body">
    <form id="lib-erratum-form" method="post" action="" class="form-stack" data-no-dirty="1" data-lib-dirty-guard="1">
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="t" class="js-active-thread" value="{t_slug_esc}" />
      <input type="hidden" name="action" id="lib-erratum-action" value="set" />
      <div class="small muted">Marks a confirmed error in the published statement while keeping PDF verification intact. Blocks active cards that still cite this excerpt directly; stays calm in triage once citers rewire.</div>
      <label>Erratum summary
        <input type="text" name="note" id="lib-erratum-note" placeholder="e.g. Missing (-1)^c sign factor in published Theorem 2" required />
      </label>
      <label>Superseded by card (optional, <code>&lt;thread&gt;/&lt;card&gt;</code>)
        <input type="text" name="superseded_by" id="lib-erratum-sup" placeholder="e.g. anible-keith-2018/bc-coefficient-extraction" />
      </label>
      <div style="display:flex;justify-content:space-between;align-items:center;gap:8px;margin-top:4px">
        <button type="button" id="lib-erratum-clear" class="btn-danger" hidden>Clear erratum</button>
        <div style="display:flex;gap:8px;margin-left:auto">
          <button type="button" id="lib-erratum-cancel">Cancel</button>
          <button type="submit" class="primary">Save erratum</button>
        </div>
      </div>
    </form>
  </div>
</dialog>"#
    )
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
