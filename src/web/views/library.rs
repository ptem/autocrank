use super::shell::{AccessMode, page_shell};
use crate::library::{SearchHit, TheoremSearchHit};
use crate::markdown::{escape_html, render_markdown_in_workspace, render_markdown_with_math};
use crate::model::ExcerptStatus;
use crate::workspace::{ThreadData, Workspace};

/// Full-bleed 16:9 Library & Side-by-Side Excerpt Verifier.
#[allow(clippy::too_many_arguments)]
pub fn render_library_page(
    ws: &Workspace,
    active_thread: &ThreadData,
    selected_source: Option<&str>,
    selected_excerpt: Option<&str>,
    search_query: Option<&str>,
    search_hits: &[SearchHit],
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

    let mut src_items = String::new();
    for (sid, src) in &lib.index.sources {
        let is_act = selected_source == Some(sid.as_str());
        let act_cls = if is_act { " active" } else { "" };
        let bcls = if src.provenance.is_tainted() {
            "warning"
        } else {
            "muted"
        };
        let ex_count = lib.excerpts.get(sid).map_or(0, |m| m.len());
        src_items.push_str(&format!(
            r#"<a href="/library/{s}" class="rail-item{act_cls}">
  <div class="rail-item-title">{cit}</div>
  <div class="rail-item-meta">
    <span class="badge {bcls}">{prov}</span>
    <span class="muted tabular">{ex_count} ex</span>
  </div>
</a>"#,
            s = escape_html(sid),
            cit = escape_html(&src.citation),
            prov = src.provenance.label(),
        ));
    }
    if src_items.is_empty() {
        src_items.push_str(
            r#"<div class="small muted" style="padding:4px">No sources registered yet. Add an arXiv ID below or run <code>autocrank source add ./book.pdf</code>.</div>"#,
        );
    }

    let add_arxiv_form = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<form method="post" action="/library/add-arxiv" class="quick-add">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="text" name="arxiv_id" placeholder="arXiv ID or https://...pdf" required />
  <button type="submit">+</button>
</form>"#
        )
    };

    let mut ex_section = String::new();
    if let Some(sid) = selected_source.filter(|s| lib.index.sources.contains_key(*s)) {
        let sid_esc = escape_html(sid);
        let mut ex_items = String::new();
        if let Some(ex_map) = lib.excerpts.get(sid) {
            for (ex_slug, doc) in ex_map {
                let is_act = selected_excerpt == Some(ex_slug.as_str());
                let act_cls = if is_act { " active" } else { "" };
                let bcls = if doc.frontmatter.status == ExcerptStatus::Verified {
                    "success"
                } else {
                    "warning"
                };
                ex_items.push_str(&format!(
                    r#"<a href="/library/{sid_esc}/e/{es}" class="rail-item{act_cls}">
  <div class="rail-item-title">{t}</div>
  <div class="rail-item-meta">
    <span class="badge {bcls}">{st}</span>
    <span class="muted">{pg}</span>
  </div>
</a>"#,
                    es = escape_html(ex_slug),
                    t = escape_html(&doc.frontmatter.title),
                    st = doc.frontmatter.status.label(),
                    pg = doc
                        .frontmatter
                        .pages
                        .as_deref()
                        .map(|p| format!("p. {}", escape_html(p)))
                        .unwrap_or_default(),
                ));
            }
        }
        if ex_items.is_empty() {
            ex_items
                .push_str(r#"<div class="small muted" style="padding:4px">No excerpts yet.</div>"#);
        }
        let add_ex_form = if mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"<form method="post" action="/library/{sid_esc}/excerpts/new" class="form-stack" style="margin-top:8px">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="text" name="title" placeholder="New excerpt (e.g. Theorem 18.7)" required />
  <div style="display:flex;gap:6px">
    <input type="number" name="page_start" min="1" placeholder="PDF page #" style="flex:1" />
    <button type="submit" class="primary">Add</button>
  </div>
</form>"#
            )
        };
        ex_section = format!(
            r#"<div class="rail-section" style="border-bottom:0">
  <div class="rail-head"><span>Excerpts ({sid_esc})</span></div>
  <div class="rail-list">{ex_items}</div>
  {add_ex_form}
</div>"#
        );
    }

    let search_sections = if mode.is_static_export() {
        String::new()
    } else {
        let thm_section = if mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"
  <div class="rail-section">
    <div class="rail-head"><span>Find arXiv theorems (free)</span></div>
    <form method="get" action="/library" class="quick-add" style="margin-top:0">
      <input type="text" name="thm" value="{tv}" placeholder="Statement (via leansearch.net)..." />
      <button type="submit">Find</button>
    </form>
  </div>"#,
                tv = escape_html(thm_val),
            )
        };
        format!(
            r#"  <div class="rail-section">
    <div class="rail-head"><span>Local search (offline)</span></div>
    <form method="get" action="/library" class="quick-add" style="margin-top:0">
      <input type="text" name="q" value="{qv}" placeholder="Search excerpts, .tex, PDFs..." />
      <button type="submit">Go</button>
    </form>
  </div>{thm_section}"#,
            qv = escape_html(q_val),
        )
    };

    let left_rail = format!(
        r#"<aside class="left-rail">
{search_sections}
  <div class="rail-section">
    <div class="rail-head"><span>Library sources ({cnt})</span></div>
    <div class="rail-list">{src_items}</div>
    {add_arxiv_form}
  </div>
  {ex_section}
</aside>"#,
        cnt = lib.index.sources.len(),
    );

    let flash_html = flash
        .map(|m| format!(r#"<div class="alert success">{}</div>"#, escape_html(m)))
        .unwrap_or_default();

    // Main area: Live arXiv theorem search OR Local search OR Excerpt Verifier OR Source PDF
    let main_html = if !thm_val.trim().is_empty() {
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
            cards.push_str(r#"<div class="muted" style="padding:20px 0">No matching arXiv theorems returned.</div>"#);
        }
        format!(
            r#"<section class="center-pane" style="padding:20px 24px;overflow-y:auto">
  <div style="margin-bottom:12px">
    <h1 style="font-size:18px;margin:0">arXiv theorem matches for <code>{tv}</code></h1>
    <div class="small muted" style="margin-top:2px">Verbatim statements via free public <code>leansearch.net/thm/search</code> (no API key). Click <strong>Preview</strong> for abstract/authors or <strong>PDF &nearr;</strong> before importing into your local library.</div>
  </div>
  {err_html}
  {cards}
</section>"#,
            tv = escape_html(thm_val)
        )
    } else if !q_val.trim().is_empty() {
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
        if rows.is_empty() {
            rows.push_str(r#"<tr><td colspan="4" class="muted" style="text-align:center;padding:24px">No matches across excerpts, arXiv .tex sources, or PDF caches.</td></tr>"#);
        }
        format!(
            r#"<section class="center-pane" style="padding:20px 24px">
  <h1 style="font-size:18px;margin:0 0 12px">Search results for <code>{qv}</code></h1>
  <div class="table-wrap">
    <table>
      <thead><tr><th>Tier</th><th>Source</th><th>Location</th><th>Match</th></tr></thead>
      <tbody>{rows}</tbody>
    </table>
  </div>
</section>"#,
            qv = escape_html(q_val)
        )
    } else if let (Some(sid), Some(ex_slug)) = (selected_source, selected_excerpt) {
        if let Some(ex_doc) = lib.excerpts.get(sid).and_then(|m| m.get(ex_slug)) {
            let sid_esc = escape_html(sid);
            let ex_esc = escape_html(ex_slug);
            let src = lib.index.sources.get(sid);
            let page_frag = ex_doc
                .frontmatter
                .page_start
                .map(|p| format!("#page={p}"))
                .unwrap_or_default();
            let pdf_pane = if src.and_then(|s| s.pdf_blob.as_ref()).is_some()
                && !mode.static_omits_library_pdfs()
            {
                format!(
                    r#"<div style="display:flex;flex-direction:column;min-width:0;height:100%">
  <div class="col-bar">
    <span>Original PDF {pg}</span>
    <a href="/library/pdf/{sid_esc}{page_frag}" target="_blank">Open PDF in tab</a>
  </div>
  <iframe class="pdf-frame" style="flex:1;height:100%" src="/library/pdf/{sid_esc}{page_frag}" title="Source PDF"></iframe>
</div>"#,
                    pg = ex_doc
                        .frontmatter
                        .page_start
                        .map(|p| format!("(page {p})"))
                        .unwrap_or_default()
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
                format!(
                    r#"<div style="padding:24px" class="muted"><div>Source PDF blob was omitted from this static bundle (re-export with <code>autocrank export --include-pdfs</code> to embed PDFs offline).</div>{ext}</div>"#
                )
            } else {
                r#"<div style="padding:24px" class="muted">No local PDF blob cached for this source. Run <code>autocrank source fetch</code> or add a local PDF.</div>"#.to_string()
            };

            let verify_btn = if mode.is_read_only()
                || ex_doc.frontmatter.status == ExcerptStatus::Verified
            {
                String::new()
            } else {
                format!(
                    r#"<form method="post" action="/library/{sid_esc}/e/{ex_esc}/verify" style="display:inline">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <button type="submit" class="primary">Verify excerpt against PDF</button>
</form>"#
                )
            };

            let rendered = render_markdown_in_workspace(&ex_doc.body, ws, &active_thread.slug);
            let left_col = if mode.is_read_only() {
                format!(r#"<div class="ws-preview-col"><div class="prose">{rendered}</div></div>"#)
            } else {
                format!(
                    r##"<form method="post" action="/library/{sid_esc}/e/{ex_esc}/save" class="ws-editor-col" style="min-height:0">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <div class="col-bar">
    <span>Cite as <code>{sid_esc}#{ex_esc}</code></span>
    <button type="submit" class="primary">Save</button>
  </div>
  <textarea name="raw_text" class="code-ed" style="min-height:240px" spellcheck="false"
    hx-post="/t/{tslug}/api/preview-md"
    hx-trigger="keyup changed delay:250ms"
    hx-target="#ex-preview"
    hx-swap="innerHTML">{raw}</textarea>
  <div class="col-bar" style="border-top:1px solid var(--border)"><span>Live KaTeX preview</span></div>
  <div id="ex-preview" class="ws-preview-col prose" style="flex:1;overflow-y:auto">{rendered}</div>
</form>"##,
                    tslug = escape_html(&active_thread.slug),
                    raw = escape_html(&ex_doc.raw_text),
                )
            };

            let st_cls = if ex_doc.frontmatter.status == ExcerptStatus::Verified {
                "success"
            } else {
                "warning"
            };

            format!(
                r#"<section class="center-pane">
  <div class="center-head lib-head">
    <img class="lib-babel-head-art" src="/assets/babel.jpg" alt="" aria-hidden="true" />
    <div style="position:relative;z-index:1">
      <div style="display:flex;gap:8px;align-items:center;margin-bottom:2px">
        <span class="badge {st_cls}">{st_lbl}</span>
        <span class="small muted"><code>{sid_esc}#{ex_esc}</code></span>
      </div>
      <h1>{title}</h1>
    </div>
    <div style="position:relative;z-index:1;display:flex;gap:8px;align-items:center">{verify_btn}</div>
  </div>
  {flash_html}
  <div class="center-body">
    <div class="split-workspace">{left_col}{pdf_pane}</div>
  </div>
</section>"#,
                st_lbl = ex_doc.frontmatter.status.label(),
                title = escape_html(&ex_doc.frontmatter.title),
            )
        } else {
            r#"<section class="center-pane" style="padding:28px"><div class="muted">Excerpt not found.</div></section>"#.to_string()
        }
    } else if let Some(sid) = selected_source.filter(|s| lib.index.sources.contains_key(*s)) {
        let src = &lib.index.sources[sid];
        let sid_esc = escape_html(sid);
        let bcls = if src.provenance.is_tainted() {
            "warning"
        } else {
            "muted"
        };
        let pdf_view = if src.pdf_blob.is_some() && !mode.static_omits_library_pdfs() {
            format!(
                r#"<iframe class="pdf-frame" style="flex:1;height:100%" src="/library/pdf/{sid_esc}" title="Source PDF"></iframe>"#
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
            format!(
                r#"<div style="padding:28px" class="muted"><div>Source PDF blob was omitted from this static bundle (re-export with <code>autocrank export --include-pdfs</code> to embed PDFs offline).</div>{ext}</div>"#
            )
        } else {
            r#"<div style="padding:28px" class="muted">No PDF blob present locally. Run <code>autocrank source fetch</code> for arXiv entries.</div>"#.to_string()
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
        format!(
            r#"<section class="center-pane">
  <div class="center-head lib-head">
    <img class="lib-babel-head-art" src="/assets/babel.jpg" alt="" aria-hidden="true" />
    <div style="position:relative;z-index:1">
      <div style="display:flex;gap:8px;align-items:center;margin-bottom:2px">
        <span class="badge {bcls}">{prov}</span>
        <span class="small muted"><code>{sid_esc}</code>{tex_tag}{url_link}</span>
      </div>
      <h1>{cit}</h1>
      <div class="small muted" style="margin-top:2px">{note}</div>
    </div>
  </div>
  {flash_html}
  <div class="center-body">{pdf_view}</div>
</section>"#,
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
        )
    } else {
        r#"<section class="center-pane lib-landing" style="padding:36px 28px">
  <img class="lib-babel-art" src="/assets/babel.jpg" alt="" aria-hidden="true" />
  <div class="prose" style="margin:0 auto;position:relative;z-index:1">
    <h1>Reference library</h1>
    <p>Add arXiv papers (fetches metadata, PDF, and lossless raw <code>.tex</code> source) from the left rail, or register local/scanned PDFs with <code>autocrank source add ./book.pdf</code>.</p>
    <p>For scanned books or load-bearing theorems, add an excerpt under a source, transcribe the exact theorem statement on the left while viewing the PDF page on the right, click <strong>Verify excerpt</strong>, and cite it as <code>source#excerpt</code> in any claim.</p>
  </div>
</section>"#.to_string()
    };

    let body_inner = format!(r#"<div class="shell-lib">{left_rail}{main_html}</div>"#);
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
