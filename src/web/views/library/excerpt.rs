use super::super::shell::AccessMode;
use super::super::ui::render_status_chip;
use super::LibraryPartial;
use crate::graph::excerpt_status_glyph;
use crate::library::excerpt_canonical_url;
use crate::markdown::{escape_html, render_markdown_in_workspace};
use crate::workspace::{ThreadData, Workspace};

fn render_library_excerpt_meta_strip(
    ws: &Workspace,
    sid: &str,
    ex_slug: &str,
    ex_doc: &crate::model::ExcerptDoc,
) -> (String, Option<String>, usize) {
    let mut used_by_links: Vec<String> = Vec::new();
    let mut audited_by_links: Vec<String> = Vec::new();
    let mut first_auditor: Option<String> = None;
    let mut direct_active_citers: usize = 0;
    for (t_slug, td) in &ws.threads {
        for (c_id, cdoc) in &td.claims {
            let cites_direct = cdoc.frontmatter.sources.iter().any(|raw| {
                let (s, e) = crate::library::parse_source_ref(raw);
                s == sid && e == Some(ex_slug)
            });
            let audits_direct = cdoc.frontmatter.lifecycle == crate::model::Lifecycle::Active
                && cdoc
                    .frontmatter
                    .audited_excerpt
                    .as_deref()
                    .is_some_and(|raw| {
                        let (s, e) = crate::library::parse_source_ref(raw);
                        s == sid && e == Some(ex_slug)
                    });
            if cites_direct || audits_direct {
                let chip = format!(
                    r#"<a class="chip-hairline" href="{href}" data-card-modal="{t}/{c}" title="{title} (click to inspect card; Ctrl/middle-click opens Workbench)">{t}/{c}</a>"#,
                    href = escape_html(&crate::web::urls::card_url(t_slug, c_id)),
                    t = escape_html(t_slug),
                    c = escape_html(c_id),
                    title = escape_html(&cdoc.frontmatter.title),
                );
                if cites_direct {
                    if cdoc.frontmatter.lifecycle == crate::model::Lifecycle::Active
                        && cdoc.frontmatter.kind != crate::model::CardKind::DeadEnd
                    {
                        direct_active_citers += 1;
                    }
                    used_by_links.push(chip.clone());
                }
                if audits_direct {
                    if first_auditor.is_none() {
                        first_auditor = Some(format!("{t_slug}/{c_id}"));
                    }
                    audited_by_links.push(chip);
                }
            }
        }
    }
    let mut meta_rows = String::new();
    if !used_by_links.is_empty() {
        meta_rows.push_str(&format!(
            r#"<div class="ex-meta-row"><span class="ex-meta-label">Used by ({n})</span><div class="ex-meta-chips">{links}</div></div>"#,
            n = used_by_links.len(),
            links = used_by_links.join(" "),
        ));
    }
    if !audited_by_links.is_empty() {
        meta_rows.push_str(&format!(
            r#"<div class="ex-meta-row"><span class="ex-meta-label">Audited by ({n})</span><div class="ex-meta-chips">{links}</div></div>"#,
            n = audited_by_links.len(),
            links = audited_by_links.join(" "),
        ));
    }
    if !ex_doc.frontmatter.context.is_empty() {
        let ctx_chips: Vec<String> = ex_doc
            .frontmatter
            .context
            .iter()
            .map(|raw| {
                let (csid, cex) = crate::library::resolve_excerpt_context_ref(sid, raw);
                format!(
                    r#"<a class="chip-hairline" href="/library/{s}/e/{e}">{s}#{e}</a>"#,
                    s = escape_html(csid),
                    e = escape_html(cex),
                )
            })
            .collect();
        meta_rows.push_str(&format!(
            r#"<div class="ex-meta-row"><span class="ex-meta-label">Context</span><div class="ex-meta-chips">{}</div></div>"#,
            ctx_chips.join(" ")
        ));
    }
    if !ex_doc.frontmatter.conventions.is_empty() {
        let conv_chips: Vec<String> = ex_doc
            .frontmatter
            .conventions
            .iter()
            .map(|ck| {
                if let Some(cv) = ws.conventions.symbols.get(ck) {
                    let sn = cv
                        .source_notation
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| format!(" &larr; {}", escape_html(s.trim())))
                        .unwrap_or_default();
                    format!(
                        r#"<span class="chip-hairline" title="{}">{}{sn}</span>"#,
                        escape_html(&cv.definition),
                        escape_html(ck),
                    )
                } else {
                    format!(
                        r#"<span class="chip-hairline is-err">{} (missing shared)</span>"#,
                        escape_html(ck)
                    )
                }
            })
            .collect();
        meta_rows.push_str(&format!(
            r#"<div class="ex-meta-row"><span class="ex-meta-label">Shared convs</span><div class="ex-meta-chips">{}</div></div>"#,
            conv_chips.join(" ")
        ));
    }
    let meta_strip = if meta_rows.is_empty() {
        String::new()
    } else {
        format!(r#"<div class="ex-meta-strip">{meta_rows}</div>"#)
    };
    (meta_strip, first_auditor, direct_active_citers)
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal library excerpt verifier partial renderer"
)]
pub(super) fn render_library_excerpt_partial(
    ws: &Workspace,
    active_thread: &ThreadData,
    sid: &str,
    ex_slug: &str,
    ex_doc: &crate::model::ExcerptDoc,
    flash_html: String,
    tree_html: String,
    source_count: usize,
    excerpt_count: usize,
    mode: AccessMode,
    csrf_esc: &str,
) -> LibraryPartial {
    let lib = &ws.library;
    let sid_esc = escape_html(sid);
    let ex_esc = escape_html(ex_slug);
    let src = lib.index.sources.get(sid);
    let eff_page = ex_doc.frontmatter.effective_page_start();
    let page_frag = eff_page.map(|p| format!("#page={p}")).unwrap_or_default();
    let iframe_frag = eff_page
        .map(|p| format!("#page={p}&navpanes=0&pagemode=none"))
        .unwrap_or_else(|| "#navpanes=0&pagemode=none".to_string());
    let has_pdf_on_disk = src
        .and_then(|s| super::rail::resolve_source_pdf_on_disk(ws, sid, s))
        .is_some();
    let show_pdf_iframe = has_pdf_on_disk && !mode.static_omits_library_pdfs();
    let (pdf_source, pdf_page, pdf_iframe_url, pdf_tab_url, pdf_bar_title, pdf_empty_html) =
        if show_pdf_iframe {
            let pg = eff_page.map(|p| format!(" (page {p})")).unwrap_or_default();
            (
                Some(sid.to_string()),
                eff_page,
                Some(format!("/library/pdf/{sid}{iframe_frag}")),
                Some(format!("/library/pdf/{sid}{page_frag}")),
                format!("Original PDF{pg}"),
                String::new(),
            )
        } else if let Some(s) = src {
            (
                None,
                None,
                None,
                None,
                String::new(),
                super::rail::render_reference_right_pane(
                    ws,
                    active_thread,
                    sid,
                    s,
                    Some(&ex_doc.frontmatter),
                    mode,
                ),
            )
        } else {
            (
                None,
                None,
                None,
                None,
                String::new(),
                r#"<div style="padding:24px" class="muted">Source entry not found in <code>library/index.toml</code>.</div>"#.to_string(),
            )
        };

    let eff_status = lib.effective_excerpt_status(sid, ex_slug);
    let is_verified = eff_status.is_verified();
    let is_suspect = ex_doc.frontmatter.suspect;
    let default_thread_slug = ws
        .threads
        .keys()
        .next()
        .map(String::as_str)
        .unwrap_or(active_thread.slug.as_str());
    let hidden_t_val = if active_thread.slug != default_thread_slug {
        escape_html(&active_thread.slug)
    } else {
        String::new()
    };
    let copy_btn = if mode.is_static_export() {
        String::new()
    } else {
        let prompt_url = format!(
            "/library/{}/e/{}/context-prompt",
            crate::web::state::percent_encode_query(sid),
            crate::web::state::percent_encode_query(ex_slug),
        );
        format!(
            r#"<button type="button" data-copy-prompt-url="{}" data-copy-prompt-label="Copied excerpt">Copy excerpt</button>"#,
            escape_html(&prompt_url)
        )
    };
    let verify_label = if has_pdf_on_disk {
        "Verify excerpt against PDF"
    } else {
        "Verify excerpt"
    };
    let has_next_todo = !is_verified && lib.next_unverified_excerpt(sid, ex_slug).is_some();
    let (verify_btn, suspect_btn) = if mode.is_read_only() {
        (String::new(), String::new())
    } else {
        let title_esc = escape_html(&ex_doc.frontmatter.title);
        super::super::source_flags::render_excerpt_verify_and_suspect_btns(
            &sid_esc,
            &ex_esc,
            &title_esc,
            csrf_esc,
            &hidden_t_val,
            verify_label,
            (is_verified, has_next_todo, is_suspect),
        )
    };
    let edit_meta_btn = if mode.is_read_only() {
        String::new()
    } else if let Some(s) = src {
        super::super::source_flags::render_edit_source_btn(ws, sid, s, Some(ex_slug))
    } else {
        String::new()
    };

    let (meta_strip, first_auditor, direct_active_citers) =
        render_library_excerpt_meta_strip(ws, sid, ex_slug, ex_doc);
    let no_auditors = first_auditor.is_none();
    let erratum_btn = if mode.is_read_only() {
        String::new()
    } else {
        super::super::source_flags::render_excerpt_erratum_btn(
            &sid_esc,
            &ex_esc,
            &ex_doc.frontmatter,
            first_auditor.as_deref(),
        )
    };

    let rendered = render_markdown_in_workspace(&ex_doc.body, ws, &active_thread.slug);
    let is_stub = ex_doc.verbatim_body.trim().is_empty()
        || ex_doc
            .verbatim_body
            .to_ascii_lowercase()
            .contains("transcribe the exact theorem statement");
    let left_html = if mode.is_read_only() {
        format!(
            r#"<div class="ws-preview-col">{meta_strip}<div class="prose">{rendered}</div></div>"#
        )
    } else {
        let rewire_opt = if no_auditors && !is_stub && direct_active_citers > 0 {
            format!(
                r#"<label class="small muted" style="display:inline-flex;align-items:center;gap:4px;white-space:nowrap;cursor:pointer" title="Rewire {n} direct active citer(s) from this excerpt to the new audit claim"><input type="checkbox" form="ex-audit-form" name="rewire" value="1" data-no-dirty="1" />Rewire ({n})</label>"#,
                n = direct_active_citers,
            )
        } else {
            String::new()
        };
        let audit_btn = if no_auditors && !is_stub {
            r#"<button type="submit" form="ex-audit-form">Audit as claim</button>"#
        } else {
            ""
        };
        let save_verify_btn = if !is_verified {
            r#"<button type="submit" name="verify" value="1">Save &amp; Verify</button>"#
        } else {
            ""
        };
        let audit_form = if no_auditors && !is_stub {
            format!(
                r#"<form id="ex-audit-form" method="post" action="/library/{sid_esc}/e/{ex_esc}/audit" data-no-dirty="1" hidden>
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="hidden" name="thread" class="js-active-thread" value="{tslug}" />
</form>"#,
                tslug = escape_html(&active_thread.slug),
            )
        } else {
            String::new()
        };
        let raw_sha = crate::merkle::sha256_bytes(ex_doc.raw_text.as_bytes());
        format!(
            r##"<form method="post" action="/library/{sid_esc}/e/{ex_esc}/save" class="ws-editor-col" data-save-form="1" data-inline-save="1" style="min-height:0">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="hidden" name="expected_sha256" value="{raw_sha}" />
  <input type="hidden" name="t" class="js-active-thread" value="{hidden_t_val}" />
  {meta_strip}
  <div class="col-bar">
    <span style="flex:1 1 120px;min-width:0;overflow:hidden;text-overflow:ellipsis;white-space:nowrap">Cite as <code>{sid_esc}#{ex_esc}</code></span>
    <div class="ex-toolbar" style="display:flex;gap:6px;align-items:center;flex-shrink:0">{rewire_opt}{audit_btn}{save_verify_btn}<button type="submit" class="primary">Save</button></div>
  </div>
  <textarea name="raw_text" class="code-ed" style="min-height:240px" spellcheck="false"
    hx-post="/t/{tslug}/api/preview-excerpt"
    hx-trigger="input changed delay:250ms"
    hx-target="#ex-preview"
    hx-swap="innerHTML">{raw}</textarea>
  <div class="col-bar" style="border-top:1px solid var(--border)">
    <span>Live KaTeX preview</span>
    <span class="small muted"><code>## Notes</code> unhashed &amp; hidden from referees</span>
  </div>
  <div id="ex-preview" class="ws-preview-col prose" style="flex:1;overflow-y:auto">{rendered}</div>
</form>{audit_form}"##,
            tslug = escape_html(&active_thread.slug),
            raw = escape_html(&ex_doc.raw_text),
        )
    };

    let mut ex_glyph = excerpt_status_glyph(lib, sid, ex_slug, ex_doc);
    let has_erratum = ex_doc.frontmatter.has_erratum();
    if has_erratum && direct_active_citers > 0 {
        ex_glyph.tone = "err";
    }
    let ex_chip = render_status_chip(ex_glyph.tone, ex_glyph.header_code, false);
    let ex_receipt = lib.excerpt_receipts.get(sid).and_then(|m| m.get(ex_slug));
    let method_title = ex_receipt
        .map(|rec| {
            let by = rec
                .signed_by
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!(" · by {}", escape_html(s.trim())))
                .unwrap_or_default();
            format!(
                r#" title="Verification receipt: {}{by}""#,
                rec.method.label()
            )
        })
        .unwrap_or_default();
    let signed_by_meta = if is_verified {
        ex_receipt
            .filter(|rec| rec.method == crate::model::ExcerptVerifyMethod::HumanVerified)
            .and_then(|rec| rec.signed_by.as_deref())
            .filter(|s| !s.trim().is_empty())
            .map(|s| {
                format!(
                    r#"<span class="meta-sep">|</span><span class="mono t-sub">by {}</span>"#,
                    escape_html(s.trim())
                )
            })
            .unwrap_or_default()
    } else {
        String::new()
    };
    let suspect_note =
        super::super::source_flags::excerpt_header_status_note(is_suspect, has_erratum, eff_status);
    let pg_meta = ex_doc
        .frontmatter
        .display_locator()
        .map(|loc| {
            if let Some(u) = src.and_then(|s| excerpt_canonical_url(s, &ex_doc.frontmatter))
                && !has_pdf_on_disk
            {
                format!(
                    r#"<span class="meta-sep">|</span><a class="mono t-sub" href="{}" target="_blank" rel="noopener">{} &#8599;</a>"#,
                    escape_html(&u),
                    escape_html(&loc),
                )
            } else {
                format!(
                    r#"<span class="meta-sep">|</span><span class="mono t-sub">{}</span>"#,
                    escape_html(&loc)
                )
            }
        })
        .unwrap_or_default();

    let flag_note = src.map_or_else(String::new, |s| {
        super::super::source_flags::render_source_scan_flags_inline(&s.scan_flags)
    });
    let erratum_banner = super::super::source_flags::render_excerpt_erratum_banner(
        ws,
        &ex_doc.frontmatter,
        direct_active_citers,
    );
    let head_html = format!(
        r#"<div class="center-head lib-head lib-head-rule st-{tone}">
  <img class="lib-babel-head-art" src="/assets/babel.jpg" alt="" aria-hidden="true" />
  <div style="position:relative;z-index:1;min-width:0;flex:1">
    <div class="lib-breadcrumb mono">
      <a href="/library">Library</a><span>/</span><a href="/library/{sid_esc}">{sid_esc}</a><span>/</span><span class="lib-bc-cur">{ex_esc}</span>
    </div>
    <div class="lib-title-line">
      <h1>{title}</h1>
      <span{method_title}>{ex_chip}</span>
      {pg_meta}{signed_by_meta}{suspect_note}
    </div>
    {erratum_banner}{flag_note}
  </div>
  <div style="position:relative;z-index:1;display:flex;gap:8px;align-items:center;flex-wrap:wrap;justify-content:flex-end;flex-shrink:0">{copy_btn}{edit_meta_btn}{erratum_btn}{suspect_btn}{verify_btn}</div>
</div>
{flash_html}"#,
        tone = ex_glyph.tone,
        title = escape_html(&ex_doc.frontmatter.title),
    );
    let transcript_html = if show_pdf_iframe {
        src.and_then(|s| {
            super::rail::render_transcript_pane(
                ws,
                active_thread,
                sid,
                s,
                Some(&ex_doc.frontmatter),
            )
        })
    } else {
        None
    };
    LibraryPartial {
        title: format!("{} — Library — autocrank", ex_doc.frontmatter.title),
        mode: "excerpt",
        active_source: Some(sid.to_string()),
        active_excerpt: Some(ex_slug.to_string()),
        head_html,
        left_html,
        tree_html,
        source_count,
        excerpt_count,
        pdf_source,
        pdf_page,
        pdf_iframe_url,
        pdf_tab_url,
        pdf_bar_title,
        pdf_empty_html,
        transcript_html,
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal library source detail partial renderer"
)]
pub(super) fn render_library_source_partial(
    ws: &Workspace,
    active_thread: &ThreadData,
    sid: &str,
    flash_html: String,
    tree_html: String,
    source_count: usize,
    excerpt_count: usize,
    mode: AccessMode,
    csrf_esc: &str,
) -> LibraryPartial {
    let lib = &ws.library;
    let src = &lib.index.sources[sid];
    let sid_esc = escape_html(sid);
    let ex_total = lib.excerpts.get(sid).map_or(0, |m| m.len());
    let unverified_count = lib.excerpts.get(sid).map_or(0, |m| {
        m.keys()
            .filter(|slug| !lib.is_excerpt_verified(sid, slug))
            .count()
    });
    let (active_cites, bare_cites) =
        super::super::source_flags::source_active_citation_counts(ws, sid);
    let bcls = super::super::source_flags::library_source_prov_badge_class(
        src,
        ex_total,
        unverified_count,
        active_cites,
        bare_cites,
    );
    let has_pdf_on_disk = super::rail::resolve_source_pdf_on_disk(ws, sid, src).is_some();
    let show_pdf_iframe = has_pdf_on_disk && !mode.static_omits_library_pdfs();
    let (pdf_source, pdf_iframe_url, pdf_tab_url, pdf_empty_html) = if show_pdf_iframe {
        (
            Some(sid.to_string()),
            Some(format!("/library/pdf/{sid}#navpanes=0&pagemode=none")),
            Some(format!("/library/pdf/{sid}")),
            String::new(),
        )
    } else {
        (
            None,
            None,
            None,
            super::rail::render_reference_right_pane(ws, active_thread, sid, src, None, mode),
        )
    };
    let url_link = src
        .canonical_doi_url()
        .or_else(|| src.safe_web_url().map(str::to_string))
        .map(|u| {
            format!(
                r#" &middot; <a href="{u}" target="_blank" rel="noopener">Source URL</a>"#,
                u = escape_html(&u)
            )
        })
        .unwrap_or_default();
    let head_actions = if !mode.is_read_only() {
        let edit_btn = super::super::source_flags::render_edit_source_btn(ws, sid, src, None);
        let verify_form = if unverified_count > 0 {
            let src_t_val = escape_html(&active_thread.slug);
            let confirm_msg = escape_html(&format!(
                "Mark all {unverified_count} unverified excerpt(s) on {sid} as human-verified? Existing card receipts will stay valid."
            ));
            format!(
                r#"<form method="post" action="/library/{sid_esc}/excerpts/verify-all" style="display:inline" data-lib-dirty-guard="1" data-confirm-msg="{confirm_msg}">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    <input type="hidden" name="t" class="js-active-thread" value="{src_t_val}" />
    <button type="submit" class="primary">Verify all draft excerpts ({unverified_count})</button>
  </form>"#
            )
        } else {
            String::new()
        };
        format!(
            r#"<div style="position:relative;z-index:1;display:flex;gap:8px;align-items:center;flex-shrink:0">{edit_btn}{verify_form}</div>"#
        )
    } else {
        String::new()
    };
    let src_has_suspect = lib
        .excerpts
        .get(sid)
        .is_some_and(|m| m.values().any(|d| d.frontmatter.suspect));
    let src_head_tone = super::super::source_flags::library_source_head_tone(
        src,
        src_has_suspect,
        unverified_count,
        ex_total,
        active_cites,
        bare_cites,
    );
    let flag_note = super::super::source_flags::render_source_scan_flags_inline(&src.scan_flags);
    let head_html = format!(
        r#"<div class="center-head lib-head lib-head-rule st-{src_head_tone}">
  <img class="lib-babel-head-art" src="/assets/babel.jpg" alt="" aria-hidden="true" />
  <div style="position:relative;z-index:1;min-width:0;flex:1">
    <div class="lib-breadcrumb mono">
      <a href="/library">Library</a><span>/</span><span class="lib-bc-cur">{sid_esc}</span>
      <span class="meta-sep">|</span><span class="badge {bcls}">{prov}</span>{tex_tag}{url_link}
    </div>
    <h1>{cit}</h1>
    <div class="small muted" style="margin-top:2px">{note}</div>
    {flag_note}
  </div>
  {head_actions}
</div>
{flash_html}"#,
        prov = src.provenance.label(),
        tex_tag = if src.tex_dir.is_some() {
            " &middot; raw .tex indexed"
        } else if src.transcript.is_some() {
            " &middot; transcript tracked"
        } else if src.text_cache.is_some() {
            " &middot; PDF text indexed"
        } else {
            ""
        },
        cit = escape_html(&src.citation),
        note = escape_html(&src.ref_note),
    );
    let transcript_html = if show_pdf_iframe {
        super::rail::render_transcript_pane(ws, active_thread, sid, src, None)
    } else {
        None
    };
    LibraryPartial {
        title: format!("{} — Library — autocrank", src.citation),
        mode: "source",
        active_source: Some(sid.to_string()),
        active_excerpt: None,
        head_html,
        left_html: String::new(),
        tree_html,
        source_count,
        excerpt_count,
        pdf_source,
        pdf_page: None,
        pdf_iframe_url,
        pdf_tab_url,
        pdf_bar_title: if show_pdf_iframe {
            "Original PDF".to_string()
        } else {
            String::new()
        },
        pdf_empty_html,
        transcript_html,
    }
}
