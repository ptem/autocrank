use super::shell::{AccessMode, page_shell, render_status_chip};
use crate::graph::excerpt_status_glyph;
use crate::library::{SearchReport, TheoremSearchHit, parse_source_ref};
use crate::markdown::{escape_html, render_markdown_in_workspace, render_markdown_with_math};
use crate::workspace::{ThreadData, Workspace};
use std::collections::BTreeMap;

#[derive(serde::Serialize)]
pub struct LibraryPartial {
    pub title: String,
    pub mode: &'static str,
    pub active_source: Option<String>,
    pub active_excerpt: Option<String>,
    pub head_html: String,
    pub left_html: String,
    pub pdf_source: Option<String>,
    pub pdf_page: Option<u32>,
    pub pdf_iframe_url: Option<String>,
    pub pdf_tab_url: Option<String>,
    pub pdf_bar_title: String,
    pub pdf_empty_html: String,
}

/// Renders only the main Library pane slots (`#lib-head-slot`, `#lib-left-slot`, and PDF metadata)
/// so initial SSR and `X-Autocrank-Partial: 1` swaps share one single rendering path.
#[allow(clippy::too_many_arguments)]
pub fn render_library_partial(
    ws: &Workspace,
    active_thread: &ThreadData,
    selected_source: Option<&str>,
    selected_excerpt: Option<&str>,
    search_query: Option<&str>,
    search_report: Option<&SearchReport>,
    thm_query: Option<&str>,
    thm_hits: &[TheoremSearchHit],
    thm_error: Option<&str>,
    flash: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> LibraryPartial {
    let lib = &ws.library;
    let csrf_esc = escape_html(csrf_token);
    let q_val = search_query.unwrap_or("");
    let thm_val = thm_query.unwrap_or("");
    let flash_html = flash
        .map(|m| format!(r#"<div class="alert success">{}</div>"#, escape_html(m)))
        .unwrap_or_default();

    if !thm_val.trim().is_empty() {
        let err_html = thm_error
            .map(|e| {
                format!(
                    r#"<div class="alert error" style="margin-bottom:14px">{}</div>"#,
                    escape_html(e)
                )
            })
            .unwrap_or_default();
        let mut cards = String::new();
        for (idx, h) in thm_hits.iter().enumerate() {
            let aid_esc = escape_html(&h.arxiv_id);
            let existing_slug = lib.index.sources.iter().find_map(|(sid, s)| {
                if s.arxiv_id.as_deref() == Some(h.arxiv_id.as_str()) {
                    Some(sid.as_str())
                } else {
                    None
                }
            });
            let preview_btn = if h.arxiv_id.is_empty() {
                String::new()
            } else {
                format!(
                    r##"<button type="button" hx-get="/library/preview-arxiv?id={aid_esc}" hx-target="#thm-prev-{idx}" hx-swap="innerHTML">Preview</button>
<a href="https://arxiv.org/pdf/{aid_esc}.pdf" target="_blank" rel="noopener" class="small" style="padding:4px 6px">PDF &nearr;</a>"##
                )
            };
            let import_btn = if let Some(es) = existing_slug {
                format!(
                    r#"<a href="/library/{es}" class="badge success">In library &rarr;</a>"#,
                    es = escape_html(es)
                )
            } else if mode.is_read_only() || h.arxiv_id.is_empty() {
                String::new()
            } else {
                format!(
                    r#"<form method="post" action="/library/add-arxiv" style="display:inline">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="hidden" name="arxiv_id" value="{aid_esc}" />
  <button type="submit">Import</button>
</form>"#
                )
            };
            let thm_rendered = render_markdown_with_math(&h.theorem);
            cards.push_str(&format!(
                r#"<div style="padding:14px 0;border-top:1px solid var(--border)">
  <div style="display:flex;justify-content:space-between;align-items:flex-start;gap:10px;flex-wrap:wrap;margin-bottom:6px">
    <div style="min-width:0;flex:1">
      <strong>{tid}</strong> &middot; <a href="https://arxiv.org/abs/{aid_esc}" target="_blank" rel="noopener"><code>arXiv:{aid_esc}</code></a>
      <div class="small muted">{title}</div>
    </div>
    <div style="display:flex;align-items:center;gap:6px;flex-shrink:0">{preview_btn}{import_btn}</div>
  </div>
  <div class="prose" style="font-size:14.5px">{thm_rendered}</div>
  <div id="thm-prev-{idx}"></div>
</div>"#,
                tid = escape_html(if h.theorem_id.is_empty() { "Result" } else { &h.theorem_id }),
                title = escape_html(&h.title),
            ));
        }
        if cards.is_empty() && thm_error.is_none() {
            cards.push_str(
                r#"<div class="muted" style="padding:20px 0">No matching arXiv theorems returned.</div>"#,
            );
        }
        let left_html = format!(
            r#"<div style="padding:20px 24px">
  <div style="margin-bottom:12px">
    <h1 style="font-size:18px;margin:0">arXiv theorem matches for <code>{tv}</code></h1>
    <div class="small muted" style="margin-top:2px">Verbatim statements via free public <code>leansearch.net/thm/search</code> (no API key). Click <strong>Preview</strong> for abstract/authors or <strong>PDF &nearr;</strong> before importing into your local library.</div>
  </div>
  {err_html}
  {cards}
</div>"#,
            tv = escape_html(thm_val)
        );
        return LibraryPartial {
            title: format!("Library search: {thm_val} — autocrank"),
            mode: "other",
            active_source: None,
            active_excerpt: None,
            head_html: flash_html,
            left_html,
            pdf_source: None,
            pdf_page: None,
            pdf_iframe_url: None,
            pdf_tab_url: None,
            pdf_bar_title: String::new(),
            pdf_empty_html: String::new(),
        };
    }

    if !q_val.trim().is_empty() {
        let search_hits = search_report.map_or(&[][..], |r| r.hits.as_slice());
        let summary_html = search_report
            .and_then(SearchReport::format_summary)
            .map(|s| {
                format!(
                    r#"<div class="small muted" style="margin:-6px 0 12px">{}</div>"#,
                    escape_html(&s)
                )
            })
            .unwrap_or_default();
        let mut rows = String::new();
        for h in search_hits {
            let link = match &h.excerpt_slug {
                Some(ex) => format!(
                    "/library/{}/e/{}",
                    escape_html(&h.source_id),
                    escape_html(ex)
                ),
                None => format!("/library/{}", escape_html(&h.source_id)),
            };
            rows.push_str(&format!(
                r#"<tr>
  <td><span class="badge muted">{tier}</span></td>
  <td><a href="{link}"><code>{sid}</code></a></td>
  <td class="muted">{loc}</td>
  <td><code>{snip}</code></td>
</tr>"#,
                tier = h.tier,
                sid = escape_html(&h.source_id),
                loc = escape_html(&h.location),
                snip = escape_html(&h.snippet),
            ));
        }
        if rows.is_empty() && search_report.is_none_or(|r| r.total_matches == 0) {
            rows.push_str(r#"<tr><td colspan="4" class="muted" style="text-align:center;padding:24px">No matches across excerpts, arXiv .tex sources, or PDF caches.</td></tr>"#);
        }
        let left_html = format!(
            r#"<div style="padding:20px 24px">
  <h1 style="font-size:18px;margin:0 0 12px">Search results for <code>{qv}</code></h1>
  {summary_html}
  <div class="table-wrap">
    <table>
      <thead><tr><th>Tier</th><th>Source</th><th>Location</th><th>Match</th></tr></thead>
      <tbody>{rows}</tbody>
    </table>
  </div>
</div>"#,
            qv = escape_html(q_val)
        );
        return LibraryPartial {
            title: format!("Library search: {q_val} — autocrank"),
            mode: "other",
            active_source: None,
            active_excerpt: None,
            head_html: flash_html,
            left_html,
            pdf_source: None,
            pdf_page: None,
            pdf_iframe_url: None,
            pdf_tab_url: None,
            pdf_bar_title: String::new(),
            pdf_empty_html: String::new(),
        };
    }

    if let (Some(sid), Some(ex_slug)) = (selected_source, selected_excerpt) {
        if let Some(ex_doc) = lib.excerpts.get(sid).and_then(|m| m.get(ex_slug)) {
            let sid_esc = escape_html(sid);
            let ex_esc = escape_html(ex_slug);
            let src = lib.index.sources.get(sid);
            let eff_page = ex_doc.frontmatter.effective_page_start();
            let page_frag = eff_page.map(|p| format!("#page={p}")).unwrap_or_default();
            let iframe_frag = eff_page
                .map(|p| format!("#page={p}&navpanes=0&pagemode=none"))
                .unwrap_or_else(|| "#navpanes=0&pagemode=none".to_string());
            let has_local_pdf = src.and_then(|s| s.pdf_blob.as_ref()).is_some()
                && !mode.static_omits_library_pdfs();
            let (pdf_source, pdf_page, pdf_iframe_url, pdf_tab_url, pdf_bar_title, pdf_empty_html) =
                if has_local_pdf {
                    let pg = eff_page.map(|p| format!(" (page {p})")).unwrap_or_default();
                    (
                        Some(sid.to_string()),
                        eff_page,
                        Some(format!("/library/pdf/{sid}{iframe_frag}")),
                        Some(format!("/library/pdf/{sid}{page_frag}")),
                        format!("Original PDF{pg}"),
                        String::new(),
                    )
                } else if mode.static_omits_library_pdfs() {
                    let ext = src
                        .and_then(|s| {
                            s.url.clone().or_else(|| {
                                s.arxiv_id
                                    .as_ref()
                                    .map(|aid| format!("https://arxiv.org/pdf/{aid}.pdf"))
                            })
                        })
                        .map(|u| {
                            format!(
                                r#"<p style="margin-top:10px"><a href="{u}{page_frag}" target="_blank" rel="noopener">Open original PDF online</a></p>"#,
                                u = escape_html(&u)
                            )
                        })
                        .unwrap_or_default();
                    (
                        None,
                        None,
                        None,
                        None,
                        String::new(),
                        format!(
                            r#"<div style="padding:24px" class="muted"><div>Source PDF blob was omitted from this static bundle (re-export with <code>autocrank export --include-pdfs</code> to embed PDFs offline).</div>{ext}</div>"#
                        ),
                    )
                } else {
                    (
                        None,
                        None,
                        None,
                        None,
                        String::new(),
                        r#"<div style="padding:24px" class="muted">No local PDF blob cached for this source. Run <code>autocrank source fetch</code> or add a local PDF.</div>"#.to_string(),
                    )
                };

            let is_verified = lib.is_excerpt_verified(sid, ex_slug);
            let is_stale_rec = lib.is_excerpt_receipt_stale(sid, ex_slug);
            let is_suspect = ex_doc.frontmatter.suspect;
            let verify_btn = if mode.is_read_only() || is_verified {
                String::new()
            } else {
                format!(
                    r#"<form method="post" action="/library/{sid_esc}/e/{ex_esc}/verify" style="display:inline">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <button type="submit" class="primary">Verify excerpt against PDF</button>
</form>"#
                )
            };
            let suspect_btn = if mode.is_read_only() {
                String::new()
            } else {
                let (next_val, btn_lbl, btn_cls) = if is_suspect {
                    ("0", "Clear suspect", "btn-danger is-on")
                } else {
                    ("1", "Flag as suspect", "btn-danger")
                };
                format!(
                    r#"<form method="post" action="/library/{sid_esc}/e/{ex_esc}/suspect" style="display:inline">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="hidden" name="suspect" value="{next_val}" />
  <button type="submit" class="{btn_cls}">{btn_lbl}</button>
</form>"#
                )
            };

            let mut used_by_links: Vec<String> = Vec::new();
            let mut audited_by_links: Vec<String> = Vec::new();
            for (t_slug, td) in &ws.threads {
                for (c_id, cdoc) in &td.claims {
                    let cites_direct = cdoc.frontmatter.sources.iter().any(|raw| {
                        let (s, e) = crate::library::parse_source_ref(raw);
                        s == sid && e == Some(ex_slug)
                    });
                    if cites_direct {
                        used_by_links.push(format!(
                            r#"<a class="chip-hairline" href="/t/{t}/c/{c}" title="{title}">{t}/{c}</a>"#,
                            t = escape_html(t_slug),
                            c = escape_html(c_id),
                            title = escape_html(&cdoc.frontmatter.title),
                        ));
                    }
                    let audits_direct =
                        cdoc.frontmatter
                            .audited_excerpt
                            .as_deref()
                            .is_some_and(|raw| {
                                let (s, e) = crate::library::parse_source_ref(raw);
                                s == sid && e == Some(ex_slug)
                            });
                    if audits_direct {
                        audited_by_links.push(format!(
                            r#"<a class="chip-hairline" href="/t/{t}/c/{c}" title="{title}">{t}/{c}</a>"#,
                            t = escape_html(t_slug),
                            c = escape_html(c_id),
                            title = escape_html(&cdoc.frontmatter.title),
                        ));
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

            let rendered = render_markdown_in_workspace(&ex_doc.body, ws, &active_thread.slug);
            let left_html = if mode.is_read_only() {
                format!(
                    r#"<div class="ws-preview-col">{meta_strip}<div class="prose">{rendered}</div></div>"#
                )
            } else {
                format!(
                    r##"<form method="post" action="/library/{sid_esc}/e/{ex_esc}/save" class="ws-editor-col" style="min-height:0">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  {meta_strip}
  <div class="col-bar">
    <span>Cite as <code>{sid_esc}#{ex_esc}</code></span>
    <button type="submit" class="primary">Save</button>
  </div>
  <textarea name="raw_text" class="code-ed" style="min-height:240px" spellcheck="false"
    hx-post="/t/{tslug}/api/preview-md"
    hx-trigger="keyup changed delay:250ms"
    hx-target="#ex-preview"
    hx-swap="innerHTML">{raw}</textarea>
  <div class="col-bar" style="border-top:1px solid var(--border)">
    <span>Live KaTeX preview</span>
    <span class="small muted"><code>## Notes</code> unhashed &amp; hidden from referees</span>
  </div>
  <div id="ex-preview" class="ws-preview-col prose" style="flex:1;overflow-y:auto">{rendered}</div>
</form>"##,
                    tslug = escape_html(&active_thread.slug),
                    raw = escape_html(&ex_doc.raw_text),
                )
            };

            let ex_glyph = excerpt_status_glyph(lib, sid, ex_slug, ex_doc);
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
            let signed_by_meta = if !is_stale_rec {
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
            let suspect_note = if is_suspect {
                r#"<span class="meta-sep">|</span><span class="mono t-err">pauses frontier</span>"#
            } else if is_stale_rec {
                r#"<span class="meta-sep">|</span><span class="mono t-warn">modified after verify</span>"#
            } else {
                ""
            };
            let pg_meta = ex_doc
                .frontmatter
                .pages
                .as_deref()
                .filter(|p| !p.trim().is_empty())
                .map(|p| {
                    format!(
                        r#"<span class="meta-sep">|</span><span class="mono t-sub">p. {}</span>"#,
                        escape_html(p)
                    )
                })
                .unwrap_or_default();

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
  </div>
  <div style="position:relative;z-index:1;display:flex;gap:8px;align-items:center;flex-shrink:0">{suspect_btn}{verify_btn}</div>
</div>
{flash_html}"#,
                tone = ex_glyph.tone,
                title = escape_html(&ex_doc.frontmatter.title),
            );
            return LibraryPartial {
                title: format!("{} — Library — autocrank", ex_doc.frontmatter.title),
                mode: "excerpt",
                active_source: Some(sid.to_string()),
                active_excerpt: Some(ex_slug.to_string()),
                head_html,
                left_html,
                pdf_source,
                pdf_page,
                pdf_iframe_url,
                pdf_tab_url,
                pdf_bar_title,
                pdf_empty_html,
            };
        }
        return LibraryPartial {
            title: "Excerpt not found — Library — autocrank".into(),
            mode: "other",
            active_source: Some(sid.to_string()),
            active_excerpt: None,
            head_html: flash_html,
            left_html: r#"<div style="padding:28px" class="muted">Excerpt not found.</div>"#.into(),
            pdf_source: None,
            pdf_page: None,
            pdf_iframe_url: None,
            pdf_tab_url: None,
            pdf_bar_title: String::new(),
            pdf_empty_html: String::new(),
        };
    }

    if let Some(sid) = selected_source.filter(|s| lib.index.sources.contains_key(*s)) {
        let src = &lib.index.sources[sid];
        let sid_esc = escape_html(sid);
        let bcls = if src.provenance.is_tainted() {
            "warning"
        } else {
            "muted"
        };
        let has_local_pdf = src.pdf_blob.is_some() && !mode.static_omits_library_pdfs();
        let (pdf_source, pdf_iframe_url, pdf_tab_url, pdf_empty_html) = if has_local_pdf {
            (
                Some(sid.to_string()),
                Some(format!("/library/pdf/{sid}#navpanes=0&pagemode=none")),
                Some(format!("/library/pdf/{sid}")),
                String::new(),
            )
        } else if mode.static_omits_library_pdfs() {
            let ext = src
                .url
                .clone()
                .or_else(|| {
                    src.arxiv_id
                        .as_ref()
                        .map(|aid| format!("https://arxiv.org/pdf/{aid}.pdf"))
                })
                .map(|u| {
                    format!(
                        r#"<p style="margin-top:10px"><a href="{u}" target="_blank" rel="noopener">Open original PDF online</a></p>"#,
                        u = escape_html(&u)
                    )
                })
                .unwrap_or_default();
            (
                None,
                None,
                None,
                format!(
                    r#"<div style="padding:28px" class="muted"><div>Source PDF blob was omitted from this static bundle (re-export with <code>autocrank export --include-pdfs</code> to embed PDFs offline).</div>{ext}</div>"#
                ),
            )
        } else {
            (
                None,
                None,
                None,
                r#"<div style="padding:28px" class="muted">No PDF blob present locally. Run <code>autocrank source fetch</code> for arXiv entries.</div>"#.to_string(),
            )
        };
        let url_link = src
            .url
            .as_deref()
            .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
            .map(|u| {
                format!(
                    r#" &middot; <a href="{u}" target="_blank" rel="noopener">Source URL</a>"#,
                    u = escape_html(u)
                )
            })
            .unwrap_or_default();
        let unverified_count = lib.excerpts.get(sid).map_or(0, |m| {
            m.keys()
                .filter(|slug| !lib.is_excerpt_verified(sid, slug))
                .count()
        });
        let verify_all_btn = if !mode.is_read_only() && unverified_count > 0 {
            format!(
                r#"<div style="position:relative;z-index:1;display:flex;gap:8px;align-items:center">
  <form method="post" action="/library/{sid_esc}/excerpts/verify-all" style="display:inline"
        onsubmit="return confirm('Mark all {unverified_count} unverified excerpt(s) on {sid_esc} as human-verified? Existing card receipts will stay valid.')">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    <button type="submit" class="primary">Verify all draft excerpts ({unverified_count})</button>
  </form>
</div>"#
            )
        } else {
            String::new()
        };
        let src_has_suspect = lib
            .excerpts
            .get(sid)
            .is_some_and(|m| m.values().any(|d| d.frontmatter.suspect));
        let src_head_tone = if src_has_suspect {
            "err"
        } else if unverified_count > 0 || src.provenance.is_tainted() {
            "warn"
        } else {
            "ok"
        };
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
  </div>
  {verify_all_btn}
</div>
{flash_html}"#,
            prov = src.provenance.label(),
            tex_tag = if src.tex_dir.is_some() {
                " &middot; raw .tex indexed"
            } else if src.text_cache.is_some() {
                " &middot; PDF text indexed"
            } else {
                ""
            },
            cit = escape_html(&src.citation),
            note = escape_html(&src.ref_note),
        );
        return LibraryPartial {
            title: format!("{} — Library — autocrank", src.citation),
            mode: "source",
            active_source: Some(sid.to_string()),
            active_excerpt: None,
            head_html,
            left_html: String::new(),
            pdf_source,
            pdf_page: None,
            pdf_iframe_url,
            pdf_tab_url,
            pdf_bar_title: String::new(),
            pdf_empty_html,
        };
    }

    let landing_html = r#"<div class="lib-landing" style="padding:36px 28px;flex:1">
  <img class="lib-babel-art" src="/assets/babel.jpg" alt="" aria-hidden="true" />
  <div class="prose" style="margin:0 auto;position:relative;z-index:1">
    <h1>Reference library</h1>
    <p>Add arXiv papers (fetches metadata, PDF, and lossless raw <code>.tex</code> source) from the left rail, or register local/scanned PDFs with <code>autocrank source add ./book.pdf</code>.</p>
    <p>For scanned books or load-bearing theorems, add an excerpt under a source, transcribe the exact theorem statement on the left while viewing the PDF page on the right, click <strong>Verify excerpt</strong>, and cite it as <code>source#excerpt</code> in any claim.</p>
  </div>
</div>"#.to_string();
    LibraryPartial {
        title: "Library — autocrank".into(),
        mode: "other",
        active_source: None,
        active_excerpt: None,
        head_html: flash_html,
        left_html: landing_html,
        pdf_source: None,
        pdf_page: None,
        pdf_iframe_url: None,
        pdf_tab_url: None,
        pdf_bar_title: String::new(),
        pdf_empty_html: String::new(),
    }
}

/// Full-bleed 16:9 Library & Side-by-Side Excerpt Verifier.
#[allow(clippy::too_many_arguments)]
pub fn render_library_page(
    ws: &Workspace,
    active_thread: &ThreadData,
    selected_source: Option<&str>,
    selected_excerpt: Option<&str>,
    search_query: Option<&str>,
    search_report: Option<&SearchReport>,
    thm_query: Option<&str>,
    thm_hits: &[TheoremSearchHit],
    thm_error: Option<&str>,
    flash: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let lib = &ws.library;
    let csrf_esc = escape_html(csrf_token);
    let q_val = search_query.unwrap_or("");
    let thm_val = thm_query.unwrap_or("");

    // Precompute reverse citation counts across active cards for every source & excerpt
    let mut ex_use_counts: BTreeMap<(String, String), usize> = BTreeMap::new();
    let mut src_use_counts: BTreeMap<String, usize> = BTreeMap::new();
    for td in ws.threads.values() {
        for cdoc in td.claims.values() {
            if cdoc.frontmatter.lifecycle != crate::model::Lifecycle::Active {
                continue;
            }
            for raw in &cdoc.frontmatter.sources {
                let (s, e) = parse_source_ref(raw);
                *src_use_counts.entry(s.to_string()).or_default() += 1;
                if let Some(ex) = e {
                    *ex_use_counts
                        .entry((s.to_string(), ex.to_string()))
                        .or_default() += 1;
                }
            }
        }
    }

    let mut total_excerpts = 0usize;
    let mut tree_groups = String::new();
    let chev_svg = r#"<svg width="10" height="10" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="2" aria-hidden="true"><path d="M6 3.5L10.5 8L6 12.5"/></svg>"#;

    for (sid, src) in &lib.index.sources {
        let sid_esc = escape_html(sid);
        let ex_map = lib.excerpts.get(sid);
        let ex_total = ex_map.map_or(0, |m| m.len());
        total_excerpts += ex_total;

        let mut ver_ct = 0usize;
        let mut susp_ct = 0usize;
        let mut todo_ct = 0usize;
        let mut child_html = String::new();

        if let Some(map) = ex_map {
            for (ex_slug, doc) in map {
                let glyph = excerpt_status_glyph(lib, sid, ex_slug, doc);
                let bucket = if doc.frontmatter.suspect {
                    susp_ct += 1;
                    "suspect"
                } else if lib.is_excerpt_verified(sid, ex_slug) {
                    ver_ct += 1;
                    "clean"
                } else {
                    todo_ct += 1;
                    "todo"
                };
                let is_act = selected_source == Some(sid.as_str())
                    && selected_excerpt == Some(ex_slug.as_str());
                let act_cls = if is_act { " active" } else { "" };
                let uses = ex_use_counts
                    .get(&(sid.clone(), ex_slug.clone()))
                    .copied()
                    .unwrap_or(0);
                let uses_lbl = if uses == 1 {
                    "1 use".to_string()
                } else {
                    format!("{uses} uses")
                };
                let pg_html = doc
                    .frontmatter
                    .pages
                    .as_deref()
                    .filter(|p| !p.trim().is_empty())
                    .map(|p| {
                        format!(
                            r#"<span class="mono slot-sub">p. {}</span>"#,
                            escape_html(p)
                        )
                    })
                    .unwrap_or_default();
                let ctx_hint = if !doc.frontmatter.context.is_empty() {
                    format!("+{} ctx", doc.frontmatter.context.len())
                } else {
                    src.provenance.label().replace('_', " ")
                };
                let chip = render_status_chip(glyph.tone, glyph.quiet_code, false);
                let uses_tone = if glyph.tone == "err" {
                    "t-err"
                } else {
                    "t-sub"
                };

                child_html.push_str(&format!(
                    r#"<a href="/library/{sid_esc}/e/{es}" class="lib-ex-card st-{tone}{act_cls}" data-lib-ex="1" data-lib-source="{sid_esc}" data-lib-excerpt="{es}" data-bucket="{bucket}" title="{t_esc}">
  <div class="slot-top">
    <span class="slot-top-left"><span class="c-kind is-src">SRC</span>{pg_html}</span>
    <span class="slot-status-wrap">{chip}</span>
  </div>
  <div class="slot-title-1">{t_esc}</div>
  <div class="slot-foot">
    <span class="slot-foot-left mono t-sub">{ctx_esc}</span>
    <span class="slot-foot-right mono {uses_tone}">{uses_lbl}</span>
  </div>
</a>"#,
                    es = escape_html(ex_slug),
                    tone = glyph.tone,
                    t_esc = escape_html(&doc.frontmatter.title),
                    ctx_esc = escape_html(&ctx_hint),
                ));
            }
        }

        let add_ex_inline = if mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"<details class="lib-add-ex">
  <summary class="lib-add-ex-btn">+ New excerpt</summary>
  <form method="post" action="/library/{sid_esc}/excerpts/new" class="form-stack lib-add-ex-form">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    <input type="text" name="title" class="ctrl-sm" placeholder="e.g. Theorem 18.7" required />
    <div style="display:flex;gap:6px">
      <input type="number" name="page_start" min="1" class="ctrl-sm" placeholder="PDF page #" style="flex:1" />
      <button type="submit" class="primary ctrl-sm">Add</button>
    </div>
  </form>
</details>"#
            )
        };

        let (src_tone, src_code) = if susp_ct > 0 {
            ("err", format!("{susp_ct} SUSP"))
        } else if todo_ct > 0 {
            ("warn", format!("{ver_ct}/{ex_total} VER"))
        } else if ex_total > 0 {
            ("ok", String::new())
        } else if src.provenance.is_tainted() {
            ("warn", "0 EX".to_string())
        } else {
            ("mute", "0 EX".to_string())
        };
        let src_chip = render_status_chip(src_tone, &src_code, false);
        let blob_lbl = if src.tex_dir.is_some() {
            "TeX"
        } else if src.pdf_blob.is_some() {
            "PDF"
        } else {
            "REF"
        };
        let prov_short = src.provenance.label().replace('_', " ");
        let is_src_act = selected_source == Some(sid.as_str()) && selected_excerpt.is_none();
        let src_act_cls = if is_src_act { " active" } else { "" };
        let start_open =
            selected_source == Some(sid.as_str()) || susp_ct > 0 || lib.index.sources.len() <= 3;
        let open_cls = if start_open { "" } else { " is-closed" };
        let chev_cls = if start_open { " is-open" } else { "" };
        let cites = src_use_counts.get(sid).copied().unwrap_or(0);
        let foot_left = if cites > 0 {
            format!(
                "{ex_total} ex · {cites} {}",
                if cites == 1 { "cite" } else { "cites" }
            )
        } else {
            format!("{ex_total} ex")
        };
        let foot_right = if ex_total > 0 {
            format!("{ver_ct}/{ex_total} ver")
        } else {
            String::new()
        };

        tree_groups.push_str(&format!(
            r#"<div class="lib-src-group" data-lib-group="{sid_esc}" data-has-todo="{ht}" data-has-suspect="{hs}" data-has-clean="{hc}">
  <div class="lib-src-card st-{src_tone}{src_act_cls}" data-lib-source="{sid_esc}">
    <div class="slot-top">
      <span class="slot-top-left">
        <button type="button" class="chev-btn{chev_cls}" data-lib-toggle="{sid_esc}" aria-label="Toggle excerpts for {sid_esc}" aria-expanded="{exp}">{chev_svg}</button>
        <span class="c-kind is-src">{blob_lbl}</span>
        <span class="mono slot-sub truncate">{prov_esc}</span>
      </span>
      <span class="slot-status-wrap">{src_chip}</span>
    </div>
    <a href="/library/{sid_esc}" class="slot-title-2 lib-src-link" title="{cit_esc}">{cit_esc}</a>
    <div class="slot-foot lib-src-foot">
      <span class="slot-foot-left mono t-sub">{foot_left}</span>
      <span class="slot-foot-right mono t-sub">{foot_right}</span>
    </div>
  </div>
  <div class="ex-children{open_cls}" data-lib-children="{sid_esc}">{child_html}{add_ex_inline}</div>
</div>"#,
            ht = usize::from(todo_ct > 0),
            hs = usize::from(susp_ct > 0),
            hc = usize::from(ver_ct > 0),
            exp = if start_open { "true" } else { "false" },
            prov_esc = escape_html(&prov_short),
            cit_esc = escape_html(&src.citation),
        ));
    }
    if tree_groups.is_empty() {
        tree_groups.push_str(
            r#"<div class="small muted" style="padding:10px 6px">No sources registered yet. Add an arXiv ID below or run <code>autocrank source add ./book.pdf</code>.</div>"#,
        );
    }

    let add_arxiv_footer = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<div class="lib-bottom-add">
  <form method="post" action="/library/add-arxiv" class="quick-add" style="margin-top:0">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    <input type="text" name="arxiv_id" placeholder="Add arXiv ID or PDF URL..." required />
    <button type="submit" class="ctrl-sm" style="width:28px;padding:0" title="Import source">+</button>
  </form>
</div>"#
        )
    };

    let search_box = if mode.is_static_export() {
        String::new()
    } else {
        let is_arxiv = !thm_val.trim().is_empty() && !mode.is_read_only();
        let active_name = if is_arxiv { "thm" } else { "q" };
        let active_val = if is_arxiv { thm_val } else { q_val };
        let active_ph = if is_arxiv {
            "Search arXiv theorems (leansearch)..."
        } else {
            "Search excerpts, .tex, PDFs..."
        };
        let arxiv_btn = if mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"<button type="button" class="{cls}" data-lib-search-mode="arxiv">arXiv</button>"#,
                cls = if is_arxiv { "active" } else { "" }
            )
        };
        format!(
            r#"<div class="lib-search-box">
  <div class="lib-search-head">
    <div class="seg lib-search-seg" aria-label="Library search mode">
      <button type="button" class="{loc_cls}" data-lib-search-mode="local">Local</button>
      {arxiv_btn}
    </div>
  </div>
  <form method="get" action="/library" class="quick-add" style="margin-top:6px" id="lib-search-form">
    <input type="text" id="lib-search-input" name="{active_name}" value="{av}" placeholder="{active_ph}" />
    <button type="submit" class="ctrl-sm">Go</button>
  </form>
</div>"#,
            loc_cls = if is_arxiv { "" } else { "active" },
            av = escape_html(active_val),
        )
    };

    let lib_tree_script = r#"<script>
(function () {
  var tree = document.getElementById("lib-tree");
  var emptyMsg = document.getElementById("lib-filter-empty");
  var filterBtns = Array.from(document.querySelectorAll("[data-lib-filter]"));
  var curFilter = "all";
  var OPEN_KEY = "autocrank_lib_open";
  function readOpenMap() {
    try { return JSON.parse(sessionStorage.getItem(OPEN_KEY) || "{}") || {}; } catch (_) { return {}; }
  }
  function saveOpenMap(m) {
    try { sessionStorage.setItem(OPEN_KEY, JSON.stringify(m)); } catch (_) {}
  }
  function setGroupOpen(sid, open, persist) {
    var ch = document.querySelector('[data-lib-children="' + sid + '"]');
    var btn = document.querySelector('[data-lib-toggle="' + sid + '"]');
    if (ch) ch.classList.toggle("is-closed", !open);
    if (btn) {
      btn.classList.toggle("is-open", open);
      btn.setAttribute("aria-expanded", open ? "true" : "false");
    }
    if (persist) {
      var m = readOpenMap();
      m[sid] = open;
      saveOpenMap(m);
    }
  }
  // Restore persisted open/collapsed state except for actively selected or suspect groups
  var savedMap = readOpenMap();
  document.querySelectorAll("[data-lib-group]").forEach(function (g) {
    var sid = g.getAttribute("data-lib-group");
    var hasAct = !!g.querySelector(".active");
    if (!hasAct && typeof savedMap[sid] === "boolean") {
      setGroupOpen(sid, savedMap[sid], false);
    }
  });
  document.querySelectorAll("[data-lib-toggle]").forEach(function (btn) {
    btn.addEventListener("click", function (ev) {
      ev.preventDefault();
      ev.stopPropagation();
      var sid = btn.getAttribute("data-lib-toggle");
      var isOpen = btn.classList.contains("is-open");
      setGroupOpen(sid, !isOpen, true);
    });
  });
  function applyLibFilter(f) {
    curFilter = f;
    filterBtns.forEach(function (b) {
      b.classList.toggle("active", b.getAttribute("data-lib-filter") === f);
    });
    if (!tree) return;
    var visibleGroups = 0;
    tree.querySelectorAll("[data-lib-group]").forEach(function (g) {
      var sid = g.getAttribute("data-lib-group");
      var exs = Array.from(g.querySelectorAll("[data-lib-ex]"));
      if (f === "all") {
        g.hidden = false;
        exs.forEach(function (e) { e.hidden = false; });
        visibleGroups++;
        return;
      }
      var matched = 0;
      exs.forEach(function (e) {
        var ok = e.getAttribute("data-bucket") === f;
        e.hidden = !ok;
        if (ok) matched++;
      });
      g.hidden = matched === 0;
      if (matched > 0) {
        visibleGroups++;
        setGroupOpen(sid, true, false);
      }
    });
    if (emptyMsg) emptyMsg.hidden = visibleGroups > 0;
  }
  filterBtns.forEach(function (b) {
    b.addEventListener("click", function () {
      applyLibFilter(b.getAttribute("data-lib-filter") || "all");
    });
  });
  // Switch Local <-> arXiv search mode cleanly
  var searchInp = document.getElementById("lib-search-input");
  document.querySelectorAll("[data-lib-search-mode]").forEach(function (btn) {
    btn.addEventListener("click", function () {
      var m = btn.getAttribute("data-lib-search-mode");
      document.querySelectorAll("[data-lib-search-mode]").forEach(function (x) {
        x.classList.toggle("active", x === btn);
      });
      if (searchInp) {
        if (m === "arxiv") {
          searchInp.name = "thm";
          searchInp.placeholder = "Search arXiv theorems (leansearch)...";
        } else {
          searchInp.name = "q";
          searchInp.placeholder = "Search excerpts, .tex, PDFs...";
        }
        searchInp.focus();
      }
    });
  });
  window.autocrankSetLibActive = function (sid, ex) {
    if (!tree) return;
    tree.querySelectorAll(".lib-src-card.active, .lib-ex-card.active").forEach(function (el) {
      el.classList.remove("active");
    });
    if (!sid) return;
    setGroupOpen(sid, true, false);
    var target = null;
    if (ex) {
      tree.querySelectorAll(".lib-ex-card[data-lib-source]").forEach(function (el) {
        if (el.getAttribute("data-lib-source") === sid && el.getAttribute("data-lib-excerpt") === ex) {
          target = el;
        }
      });
    } else {
      tree.querySelectorAll(".lib-src-card[data-lib-source]").forEach(function (el) {
        if (el.getAttribute("data-lib-source") === sid) target = el;
      });
    }
    if (target) {
      target.classList.add("active");
      try { target.scrollIntoView({ block: "nearest" }); } catch (_) {}
    }
  };
})();
</script>"#;

    let left_rail = format!(
        r#"<aside class="left-rail lib-rail">
  {search_box}
  <div class="lib-filter-box">
    <div class="rail-head" style="margin-bottom:6px">
      <span>Library ({cnt} &middot; {total_excerpts} ex)</span>
      <span class="mono slot-sub">Grouped</span>
    </div>
    <div class="rail-filters" style="margin-bottom:0" role="group" aria-label="Filter library excerpts">
      <button type="button" class="active" data-lib-filter="all">All</button>
      <button type="button" data-lib-filter="todo">Todo</button>
      <button type="button" data-lib-filter="suspect">Susp</button>
      <button type="button" data-lib-filter="clean">Clean</button>
    </div>
  </div>
  <div class="lib-tree-scroll" id="lib-tree">
    {tree_groups}
    <div id="lib-filter-empty" class="small muted" style="padding:14px 6px;text-align:center" hidden>No matching excerpts.</div>
  </div>
  {add_arxiv_footer}
  {lib_tree_script}
</aside>"#,
        cnt = lib.index.sources.len(),
    );

    let partial = render_library_partial(
        ws,
        active_thread,
        selected_source,
        selected_excerpt,
        search_query,
        search_report,
        thm_query,
        thm_hits,
        thm_error,
        flash,
        mode,
        csrf_token,
    );
    let has_pdf = partial.pdf_iframe_url.is_some();
    let pdf_bar_hidden = if has_pdf && partial.mode == "excerpt" {
        ""
    } else {
        " hidden"
    };
    let pdf_stage_hidden = if has_pdf { "" } else { " hidden" };
    let pdf_empty_hidden = if has_pdf { " hidden" } else { "" };
    let pdf_tab_href = partial
        .pdf_tab_url
        .as_deref()
        .map(escape_html)
        .unwrap_or_else(|| "#".to_string());
    let pdf_tab_hidden = if partial.pdf_tab_url.is_some() {
        ""
    } else {
        " hidden"
    };
    let initial_iframe = partial
        .pdf_iframe_url
        .as_deref()
        .map(|u| {
            format!(
                r#"<iframe class="pdf-frame is-active" src="{}" title="Source PDF"></iframe>"#,
                escape_html(u)
            )
        })
        .unwrap_or_default();
    let main_html = format!(
        r#"<section class="center-pane" id="lib-pane" data-lib-mode="{lib_mode}">
  <div id="lib-head-slot">{head_html}</div>
  <div class="center-body lib-body-grid" id="lib-body">
    <div id="lib-left-slot">{left_html}</div>
    <div id="lib-pdf-slot">
      <div class="col-bar" id="lib-pdf-bar"{pdf_bar_hidden}>
        <span id="lib-pdf-title">{bar_title}</span>
        <a id="lib-pdf-open" href="{pdf_tab_href}" target="_blank"{pdf_tab_hidden}>Open PDF in tab</a>
      </div>
      <div class="pdf-stage" id="lib-pdf-stage" data-pdf-source="{ps}" data-pdf-page="{pp}" data-pdf-url="{pu}"{pdf_stage_hidden}>{initial_iframe}</div>
      <div id="lib-pdf-empty"{pdf_empty_hidden}>{empty_html}</div>
    </div>
  </div>
</section>"#,
        lib_mode = partial.mode,
        head_html = partial.head_html,
        left_html = partial.left_html,
        bar_title = escape_html(&partial.pdf_bar_title),
        ps = escape_html(partial.pdf_source.as_deref().unwrap_or("")),
        pp = partial.pdf_page.map(|p| p.to_string()).unwrap_or_default(),
        pu = escape_html(partial.pdf_iframe_url.as_deref().unwrap_or("")),
        empty_html = partial.pdf_empty_html,
    );

    let body_inner = format!(
        r#"<div class="shell-lib">{left_rail}<div class="sash" data-sash="lib" role="separator" aria-orientation="vertical" aria-label="Resize library sidebar" title="Drag to resize · <120px to collapse · double-click to reset ([)"><span class="sash-tip"></span></div>{main_html}</div>"#
    );
    page_shell(
        ws,
        active_thread,
        "library",
        "Library",
        mode,
        csrf_token,
        &body_inner,
    )
}
