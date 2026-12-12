use super::shell::{AccessMode, PageChrome, page_shell, render_status_chip};
use crate::graph::excerpt_status_glyph;
use crate::library::{MAX_TRANSCRIPT_BYTES, SearchReport, excerpt_canonical_url, parse_source_ref};
use crate::markdown::{escape_html, render_markdown_in_workspace};
use crate::merkle::source_citation_blast_radius;
use crate::model::{ExcerptFrontmatter, LibrarySource};
use crate::workspace::{ThreadData, Workspace, safe_join};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

fn resolve_source_pdf_on_disk(ws: &Workspace, sid: &str, src: &LibrarySource) -> Option<PathBuf> {
    crate::library::resolve_local_pdf_blob(&ws.root, sid, src).ok()
}

fn resolve_source_transcript_on_disk(
    ws: &Workspace,
    sid: &str,
    src: &LibrarySource,
) -> Option<(String, String)> {
    let lib_dir = ws.root.join("library");
    let tr_dir = lib_dir.join("transcripts");
    let default_rel = format!("transcripts/{sid}.md");
    let rel = src.transcript.as_deref().unwrap_or(&default_rel);
    let p = safe_join(&lib_dir, rel).ok()?;
    if !p.starts_with(&tr_dir) || !p.is_file() {
        return None;
    }
    if fs::metadata(&p).is_ok_and(|m| m.len() as usize > MAX_TRANSCRIPT_BYTES) {
        return None;
    }
    let text = fs::read_to_string(&p).ok()?;
    Some((rel.to_string(), text))
}

fn render_reference_right_pane(
    ws: &Workspace,
    active_thread: &ThreadData,
    sid: &str,
    src: &LibrarySource,
    ex_fm: Option<&ExcerptFrontmatter>,
    mode: AccessMode,
) -> String {
    let sid_esc = escape_html(sid);
    if let Some((tr_rel, tr_text)) = resolve_source_transcript_on_disk(ws, sid, src) {
        let rendered = render_markdown_in_workspace(&tr_text, ws, &active_thread.slug);
        let ext_link = ex_fm
            .and_then(|fm| excerpt_canonical_url(src, fm))
            .or_else(|| {
                src.canonical_doi_url()
                    .or_else(|| src.safe_web_url().map(str::to_string))
            })
            .map(|u| {
                format!(
                    r#"<a href="{}" target="_blank" rel="noopener">Open external source &#8599;</a>"#,
                    escape_html(&u)
                )
            })
            .unwrap_or_default();
        return format!(
            r#"<div class="lib-transcript-head">
  <span>Transcript &middot; <code>library/{rel}</code></span>
  {ext_link}
</div>
<div class="lib-transcript-body prose">{rendered}</div>"#,
            rel = escape_html(&tr_rel),
        );
    }

    let kind_lbl = src.effective_kind().label();
    let prov_lbl = src.provenance.label();
    let mut links = Vec::new();
    let ex_url = ex_fm.and_then(|fm| excerpt_canonical_url(src, fm));
    let doi_url = src.canonical_doi_url();
    let web_url = src.safe_web_url().map(str::to_string);
    if let Some(ref u) = ex_url {
        let lbl = ex_fm
            .and_then(|fm| fm.display_locator())
            .map(|l| format!("Open {l} online"))
            .unwrap_or_else(|| "Open reference online".to_string());
        links.push(format!(
            r#"<a class="btn ctrl-sm" href="{}" target="_blank" rel="noopener">{} &#8599;</a>"#,
            escape_html(u),
            escape_html(&lbl),
        ));
    }
    if let Some(ref du) = doi_url
        && ex_url.as_deref() != Some(du.as_str())
    {
        links.push(format!(
            r#"<a class="btn ctrl-sm" href="{}" target="_blank" rel="noopener">DOI {} &#8599;</a>"#,
            escape_html(du),
            escape_html(src.doi.as_deref().unwrap_or("")),
        ));
    }
    if let Some(ref wu) = web_url
        && ex_url.as_deref() != Some(wu.as_str())
        && doi_url.as_deref() != Some(wu.as_str())
    {
        links.push(format!(
            r#"<a class="btn ctrl-sm" href="{}" target="_blank" rel="noopener">Source URL &#8599;</a>"#,
            escape_html(wu),
        ));
    }
    let links_html = if links.is_empty() {
        String::new()
    } else {
        format!(
            r#"<div style="display:flex;flex-wrap:wrap;gap:8px;align-items:center">{}</div>"#,
            links.join("")
        )
    };

    let id_html = src
        .identifier
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|s| {
            format!(
                r#"<span>&middot;</span><span class="mono">{}</span>"#,
                escape_html(s)
            )
        })
        .unwrap_or_default();
    let note_html = if src.ref_note.trim().is_empty() {
        String::new()
    } else {
        format!(
            r#"<div class="small muted">{}</div>"#,
            escape_html(src.ref_note.trim())
        )
    };
    let bib_html = src
        .bibtex
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .map(|b| {
            format!(
                r#"<details class="lib-ref-block">
  <summary class="small" style="cursor:pointer;font-weight:500">BibTeX record</summary>
  <pre class="lib-ref-cli">{}</pre>
</details>"#,
                escape_html(b.trim())
            )
        })
        .unwrap_or_default();

    let pdf_status_html = if src.expects_pdf_blob() && mode.static_omits_library_pdfs() {
        let dl = src
            .downloadable_pdf_url()
            .map(str::to_string)
            .or_else(|| {
                src.arxiv_id
                    .as_ref()
                    .map(|aid| format!("https://arxiv.org/pdf/{aid}.pdf"))
            })
            .map(|u| {
                let frag = ex_fm
                    .and_then(|fm| fm.effective_page_start())
                    .map(|p| format!("#page={p}"))
                    .unwrap_or_default();
                format!(
                    r#"<div style="margin-top:6px"><a href="{}{frag}" target="_blank" rel="noopener">Open original PDF online &#8599;</a></div>"#,
                    escape_html(&u)
                )
            })
            .unwrap_or_default();
        format!(
            r#"<div class="lib-ref-block small muted">Source PDF blob was omitted from this static bundle (re-export with <code>autocrank export --include-pdfs</code> to embed PDFs offline).{dl}</div>"#
        )
    } else if src.expects_pdf_blob() && !mode.is_read_only() {
        format!(
            r#"<div class="lib-ref-block">
  <div class="small muted">PDF blob is not cached locally yet. Hydrate or attach it from your terminal:</div>
  <pre class="lib-ref-cli">autocrank source fetch
autocrank source attach {sid_esc} /path/to/file.pdf</pre>
</div>"#
        )
    } else if !mode.is_read_only() {
        format!(
            r#"<div class="lib-ref-block">
  <div class="small muted">Attach a local PDF (optional, git-ignored) or a tracked Markdown transcript (<code>library/transcripts/{sid_esc}.md</code>) via CLI:</div>
  <pre class="lib-ref-cli">autocrank source attach {sid_esc} /path/to/file.pdf
autocrank source attach-transcript {sid_esc} /path/to/transcript.md</pre>
</div>"#
        )
    } else {
        String::new()
    };

    format!(
        r#"<div class="lib-ref-pane">
  <div class="lib-ref-meta">
    <span class="badge muted">{kind_lbl}</span>
    <span class="mono">{prov_lbl}</span>
    {id_html}
  </div>
  <h2>{cit}</h2>
  {note_html}
  {links_html}
  {bib_html}
  {pdf_status_html}
</div>"#,
        cit = escape_html(&src.citation),
    )
}

#[derive(serde::Serialize)]
pub struct LibraryPartial {
    pub title: String,
    pub mode: &'static str,
    pub active_source: Option<String>,
    pub active_excerpt: Option<String>,
    pub head_html: String,
    pub left_html: String,
    pub tree_html: String,
    pub source_count: usize,
    pub excerpt_count: usize,
    pub pdf_source: Option<String>,
    pub pdf_page: Option<u32>,
    pub pdf_iframe_url: Option<String>,
    pub pdf_tab_url: Option<String>,
    pub pdf_bar_title: String,
    pub pdf_empty_html: String,
}

fn render_edit_source_btn(
    ws: &Workspace,
    sid: &str,
    src: &LibrarySource,
    active_excerpt: Option<&str>,
) -> String {
    let sid_esc = escape_html(sid);
    let (direct_cites, total_blast, _) = source_citation_blast_radius(ws, sid);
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

fn render_library_tree(
    ws: &Workspace,
    active_thread: &ThreadData,
    selected_source: Option<&str>,
    selected_excerpt: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> (String, usize, usize) {
    let lib = &ws.library;
    let csrf_esc = escape_html(csrf_token);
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
                    .display_locator()
                    .map(|loc| {
                        let esc = escape_html(&loc);
                        format!(
                            r#"<span class="mono slot-sub truncate" title="{esc}">{esc}</span>"#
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

        let loc_placeholder = if src.expects_pdf_blob() {
            "PDF page # or locator"
        } else {
            "Locator (Tag, §, decl...)"
        };
        let add_ex_inline = if mode.is_read_only() {
            String::new()
        } else {
            let ex_t_val = escape_html(&active_thread.slug);
            format!(
                r#"<details class="lib-add-ex">
  <summary class="lib-add-ex-btn">+ New excerpt</summary>
  <form method="post" action="/library/{sid_esc}/excerpts/new" class="form-stack lib-add-ex-form" data-no-dirty="1" data-lib-dirty-guard="1">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    <input type="hidden" name="t" class="js-active-thread" value="{ex_t_val}" />
    <input type="text" name="title" class="ctrl-sm" placeholder="e.g. Theorem 18.7" required />
    <div style="display:flex;gap:6px">
      <input type="text" name="locator" class="ctrl-sm" placeholder="{loc_placeholder}" style="flex:1;min-width:0" />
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
        } else if ex_total > 0 && src.provenance.is_caveat_source() {
            ("warn", "CAVEAT".to_string())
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
        } else if src.effective_pdf_blob(sid).is_some() {
            "PDF"
        } else if src.transcript.is_some() {
            "TXT"
        } else {
            src.effective_kind().short_badge()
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
            r#"<div class="small muted" style="padding:10px 6px">No sources registered yet. Click <strong>+ Add source</strong> above or run <code>autocrank source add ./book.pdf</code>.</div>"#,
        );
    }
    (tree_groups, lib.index.sources.len(), total_excerpts)
}

/// Renders only the main Library pane slots (`#lib-head-slot`, `#lib-left-slot`, `#lib-tree-groups`,
/// and PDF metadata) so initial SSR and `X-Autocrank-Partial: 1` swaps share one single rendering path.
#[expect(
    clippy::too_many_arguments,
    reason = "library SSR partial renderer; consolidate into view context struct later"
)]
#[expect(
    clippy::too_many_lines,
    reason = "legacy view monolith; split incrementally"
)]
pub fn render_library_partial(
    ws: &Workspace,
    active_thread: &ThreadData,
    selected_source: Option<&str>,
    selected_excerpt: Option<&str>,
    search_query: Option<&str>,
    search_report: Option<&SearchReport>,
    flash: Option<&str>,
    flash_err: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> LibraryPartial {
    let lib = &ws.library;
    let csrf_esc = escape_html(csrf_token);
    let q_val = search_query.unwrap_or("");
    let (tree_html, source_count, excerpt_count) = render_library_tree(
        ws,
        active_thread,
        selected_source,
        selected_excerpt,
        mode,
        csrf_token,
    );
    let mut flash_html = String::new();
    if let Some(m) = flash.map(str::trim).filter(|s| !s.is_empty()) {
        flash_html.push_str(&format!(
            r#"<div class="alert success">{}</div>"#,
            escape_html(m)
        ));
    }
    if let Some(e) = flash_err.map(str::trim).filter(|s| !s.is_empty()) {
        flash_html.push_str(&format!(
            r#"<div class="alert error">{}</div>"#,
            escape_html(e)
        ));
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
            tree_html,
            source_count,
            excerpt_count,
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
            let has_pdf_on_disk = src
                .and_then(|s| resolve_source_pdf_on_disk(ws, sid, s))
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
                        render_reference_right_pane(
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
            let verify_btn = if mode.is_read_only() || is_verified {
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
            let suspect_btn = if mode.is_read_only() {
                String::new()
            } else if is_suspect {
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
                    r#"<button type="button" class="btn-danger" data-lib-suspect-open="1" data-src-id="{sid_esc}" data-ex-slug="{ex_esc}" data-ex-title="{title_esc}">Flag as suspect</button>"#,
                    title_esc = escape_html(&ex_doc.frontmatter.title),
                )
            };
            let edit_meta_btn = if mode.is_read_only() {
                String::new()
            } else if let Some(s) = src {
                render_edit_source_btn(ws, sid, s, Some(ex_slug))
            } else {
                String::new()
            };

            let mut used_by_links: Vec<String> = Vec::new();
            let mut audited_by_links: Vec<String> = Vec::new();
            let mut direct_active_citers: usize = 0;
            for (t_slug, td) in &ws.threads {
                for (c_id, cdoc) in &td.claims {
                    let cites_direct = cdoc.frontmatter.sources.iter().any(|raw| {
                        let (s, e) = crate::library::parse_source_ref(raw);
                        s == sid && e == Some(ex_slug)
                    });
                    if cites_direct {
                        if cdoc.frontmatter.lifecycle == crate::model::Lifecycle::Active
                            && cdoc.frontmatter.kind != crate::model::CardKind::DeadEnd
                        {
                            direct_active_citers += 1;
                        }
                        used_by_links.push(format!(
                            r#"<a class="chip-hairline" href="/t/{t}/c/{c}" title="{title}">{t}/{c}</a>"#,
                            t = escape_html(t_slug),
                            c = escape_html(c_id),
                            title = escape_html(&cdoc.frontmatter.title),
                        ));
                    }
                    let audits_direct = cdoc.frontmatter.lifecycle
                        == crate::model::Lifecycle::Active
                        && cdoc
                            .frontmatter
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
                let rewire_opt = if audited_by_links.is_empty()
                    && !is_stub
                    && direct_active_citers > 0
                {
                    format!(
                        r#"<label class="small muted" style="display:inline-flex;align-items:center;gap:4px;white-space:nowrap;cursor:pointer" title="Rewire {n} direct active citer(s) from this excerpt to the new audit claim"><input type="checkbox" form="ex-audit-form" name="rewire" value="1" data-no-dirty="1" />Rewire ({n})</label>"#,
                        n = direct_active_citers,
                    )
                } else {
                    String::new()
                };
                let audit_btn = if audited_by_links.is_empty() && !is_stub {
                    r#"<button type="submit" form="ex-audit-form" onclick="return !window.AUTOCRANK_DIRTY || confirm('Unsaved edits in the excerpt will not be included in the new audit card. Continue?')">Audit as claim</button>"#
                } else {
                    ""
                };
                let save_verify_btn = if !is_verified {
                    r#"<button type="submit" name="verify" value="1">Save &amp; Verify</button>"#
                } else {
                    ""
                };
                let audit_form = if audited_by_links.is_empty() && !is_stub {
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
                    r##"<form method="post" action="/library/{sid_esc}/e/{ex_esc}/save" class="ws-editor-col" style="min-height:0">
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
    hx-trigger="keyup changed delay:250ms"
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
            let suspect_note = if is_suspect {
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
            };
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
  <div style="position:relative;z-index:1;display:flex;gap:8px;align-items:center;flex-wrap:wrap;justify-content:flex-end;flex-shrink:0">{copy_btn}{edit_meta_btn}{suspect_btn}{verify_btn}</div>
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
                tree_html,
                source_count,
                excerpt_count,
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
            tree_html,
            source_count,
            excerpt_count,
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
        let has_pdf_on_disk = resolve_source_pdf_on_disk(ws, sid, src).is_some();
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
                render_reference_right_pane(ws, active_thread, sid, src, None, mode),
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
        let ex_total = lib.excerpts.get(sid).map_or(0, |m| m.len());
        let unverified_count = lib.excerpts.get(sid).map_or(0, |m| {
            m.keys()
                .filter(|slug| !lib.is_excerpt_verified(sid, slug))
                .count()
        });
        let head_actions = if !mode.is_read_only() {
            let edit_btn = render_edit_source_btn(ws, sid, src, None);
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
        let src_head_tone = if src_has_suspect {
            "err"
        } else if unverified_count > 0
            || src.provenance.is_caveat_source()
            || (ex_total == 0 && src.provenance.is_tainted())
        {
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
        return LibraryPartial {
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
            pdf_bar_title: String::new(),
            pdf_empty_html,
        };
    }

    let landing_cta = if mode.is_read_only() {
        String::new()
    } else {
        r#"<p style="margin-top:16px"><button type="button" class="primary" data-lib-add-open="1">+ Add source</button></p>"#.to_string()
    };
    let landing_html = format!(
        r#"<div class="lib-landing" style="padding:36px 28px;flex:1">
  <img class="lib-babel-art" src="/assets/babel.jpg" alt="" aria-hidden="true" />
  <div class="prose" style="margin:0 auto;position:relative;z-index:1">
    <h1>Reference library</h1>
    <p>Add arXiv papers, DOIs (<code>10.xxxx/...</code>), Stacks Project tags (<code>stacks:004Z</code>), Kerodon tags (<code>kerodon:0003</code>), Mathlib declarations (<code>mathlib:Nat.prime_def_lt</code>), BibTeX entries, or manual book citations via <strong>+ Add source</strong> in the Library header.</p>
    <p>For local PDFs, scanned notes, or transcripts, use the CLI: <code>autocrank source add ./book.pdf [--scanned]</code>, <code>autocrank source attach &lt;id&gt; ./file.pdf</code>, or <code>autocrank source attach-transcript &lt;id&gt; ./notes.md</code>.</p>
    <p>Pin load-bearing theorem statements as excerpts under their source, verify them against the source PDF or reference, and cite them as <code>source#excerpt</code> in any card.</p>
    {landing_cta}
  </div>
</div>"#
    );
    LibraryPartial {
        title: "Library — autocrank".into(),
        mode: "other",
        active_source: None,
        active_excerpt: None,
        head_html: flash_html,
        left_html: landing_html,
        tree_html,
        source_count,
        excerpt_count,
        pdf_source: None,
        pdf_page: None,
        pdf_iframe_url: None,
        pdf_tab_url: None,
        pdf_bar_title: String::new(),
        pdf_empty_html: String::new(),
    }
}

/// Full-bleed 16:9 Library & Side-by-Side Excerpt Verifier.
#[expect(
    clippy::too_many_arguments,
    reason = "library SSR page renderer; consolidate into view context struct later"
)]
#[expect(
    clippy::too_many_lines,
    reason = "legacy view monolith; shrinks once inline JS moves to assets/js in P2-21"
)]
pub fn render_library_page(
    ws: &Workspace,
    active_thread: &ThreadData,
    selected_source: Option<&str>,
    selected_excerpt: Option<&str>,
    search_query: Option<&str>,
    search_report: Option<&SearchReport>,
    flash: Option<&str>,
    flash_err: Option<&str>,
    chrome: PageChrome<'_>,
) -> String {
    let mode = chrome.mode;
    let csrf_token = chrome.csrf_token;
    let csrf_esc = escape_html(csrf_token);
    let q_val = search_query.unwrap_or("");
    let partial = render_library_partial(
        ws,
        active_thread,
        selected_source,
        selected_excerpt,
        search_query,
        search_report,
        flash,
        flash_err,
        mode,
        csrf_token,
    );
    let cnt = partial.source_count;
    let total_excerpts = partial.excerpt_count;
    let tree_groups = &partial.tree_html;

    let t_slug_esc = escape_html(&active_thread.slug);
    let add_header_btn = if mode.is_read_only() {
        String::new()
    } else {
        r#"<button type="button" class="ctrl-sm" style="flex:0 0 auto;white-space:nowrap" data-lib-add-open="1">+ Add source</button>"#.to_string()
    };
    let lib_dialogs = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<dialog id="lib-add-dialog" class="confirm-dialog lib-add-dialog" aria-labelledby="lib-add-dialog-title">
  <div class="lib-add-dialog-head">
    <h2 id="lib-add-dialog-title">Add literature source</h2>
    <button type="button" id="lib-add-close" class="ctrl-sm">Close</button>
  </div>
  <div class="lib-dialog-tabs" role="tablist">
    <button type="button" class="ctrl-sm active" data-lib-add-tab="quick" role="tab" aria-selected="true">Quick import</button>
    <button type="button" class="ctrl-sm" data-lib-add-tab="manual" role="tab" aria-selected="false">Manual reference</button>
    <button type="button" class="ctrl-sm" data-lib-add-tab="bibtex" role="tab" aria-selected="false">Paste BibTeX</button>
  </div>
  <div class="lib-add-dialog-body">
    <form method="post" action="/library/add-source" class="form-stack" data-lib-add-panel="quick" data-no-dirty="1" data-lib-dirty-guard="1">
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="mode" value="quick" />
      <input type="hidden" name="t" class="js-active-thread" value="{t_slug_esc}" />
      <label>Identifier, URL, or single BibTeX entry
        <input type="text" name="target" id="lib-add-quick-input" placeholder="arXiv ID, DOI (10.xxxx/...), stacks:004Z, kerodon:0003, mathlib:Decl, PDF URL..." required />
      </label>
      <div class="small muted">Auto-detects arXiv IDs/URLs, DOIs, Stacks/Kerodon tags, Mathlib declarations, direct PDF URLs, and pasted BibTeX.</div>
      <div style="display:flex;justify-content:flex-end;gap:8px;margin-top:4px">
        <button type="submit" class="primary">Import source</button>
      </div>
    </form>
    <form method="post" action="/library/add-source" class="form-stack" data-lib-add-panel="manual" data-no-dirty="1" data-lib-dirty-guard="1" hidden>
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="mode" value="manual" />
      <input type="hidden" name="t" class="js-active-thread" value="{t_slug_esc}" />
      <label>Citation
        <input type="text" name="citation" placeholder="e.g. R. Hartshorne, Algebraic Geometry, GTM 52, Springer (1977)" required />
      </label>
      <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px">
        <label>Kind
          <select name="kind">
            <option value="book">book</option>
            <option value="paper">paper</option>
            <option value="reference" selected>reference</option>
            <option value="notes">notes</option>
            <option value="formal">formal</option>
          </select>
        </label>
        <label>Source ID (optional)
          <input type="text" name="id" placeholder="auto-generated slug" />
        </label>
      </div>
      <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px">
        <label>DOI (optional)
          <input type="text" name="doi" placeholder="10.1007/978-1-4757-3849-0" />
        </label>
        <label>URL (optional)
          <input type="text" name="url" placeholder="https://..." />
        </label>
      </div>
      <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px">
        <label>Identifier (optional)
          <input type="text" name="identifier" placeholder="ISBN, tag, or module" />
        </label>
        <label>Note (optional)
          <input type="text" name="ref_note" placeholder="Edition, errata, or context" />
        </label>
      </div>
      <label class="lib-check-row">
        <input type="checkbox" name="unrefereed" value="1" />
        Mark as unrefereed preprint / draft (carries caveat taint)
      </label>
      <div style="display:flex;justify-content:flex-end;gap:8px;margin-top:4px">
        <button type="submit" class="primary">Add reference</button>
      </div>
    </form>
    <form method="post" action="/library/add-source" class="form-stack" data-lib-add-panel="bibtex" data-no-dirty="1" data-lib-dirty-guard="1" hidden>
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="mode" value="bibtex" />
      <input type="hidden" name="t" class="js-active-thread" value="{t_slug_esc}" />
      <label>BibTeX entries (one or more)
        <textarea name="bibtex" rows="8" class="code-ed" style="border:1px solid var(--border);border-radius:var(--radius);padding:10px;min-height:160px" placeholder="@book{{Hartshorne1977,&#10;  author = {{Robin Hartshorne}},&#10;  title = {{Algebraic Geometry}},&#10;  publisher = {{Springer}},&#10;  year = {{1977}}&#10;}}" required></textarea>
      </label>
      <label class="lib-check-row">
        <input type="checkbox" name="unrefereed" value="1" />
        Mark imported entries as unrefereed preprints
      </label>
      <div style="display:flex;justify-content:flex-end;gap:8px;margin-top:4px">
        <button type="submit" class="primary">Import BibTeX</button>
      </div>
    </form>
  </div>
  <div class="lib-add-dialog-foot">
    Local PDFs, slides, or transcripts: run <code>autocrank source add ./file.pdf [--scanned]</code> or <code>autocrank source attach-transcript &lt;id&gt; ./notes.md</code>.
  </div>
</dialog>
<dialog id="lib-edit-dialog" class="confirm-dialog lib-add-dialog" aria-labelledby="lib-edit-dialog-title">
  <div class="lib-add-dialog-head">
    <div style="display:flex;align-items:baseline;gap:8px;min-width:0">
      <h2 id="lib-edit-dialog-title">Edit source metadata</h2>
      <code id="lib-edit-src-id" class="mono small muted truncate"></code>
    </div>
    <button type="button" id="lib-edit-close" class="ctrl-sm">Close</button>
  </div>
  <div class="lib-add-dialog-body">
    <form id="lib-edit-form" method="post" action="" class="form-stack" data-no-dirty="1" data-lib-dirty-guard="1">
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="t" class="js-active-thread" value="{t_slug_esc}" />
      <input type="hidden" name="excerpt" id="lib-edit-excerpt" value="" />
      <label>Citation
        <input type="text" name="citation" id="lib-edit-citation" required />
      </label>
      <div id="lib-edit-blast-warn" class="lib-edit-warn" hidden></div>
      <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px">
        <label>Kind
          <select name="kind" id="lib-edit-kind">
            <option value="book">book</option>
            <option value="paper">paper</option>
            <option value="reference">reference</option>
            <option value="notes">notes</option>
            <option value="formal">formal</option>
            <option value="pdf">pdf</option>
            <option value="arxiv">arxiv</option>
          </select>
        </label>
        <label>DOI (optional)
          <input type="text" name="doi" id="lib-edit-doi" placeholder="10.1007/978-1-4757-3849-0" />
        </label>
      </div>
      <div style="display:grid;grid-template-columns:1fr 1fr;gap:8px">
        <label>URL (optional)
          <input type="text" name="url" id="lib-edit-url" placeholder="https://..." />
        </label>
        <label>Identifier (optional)
          <input type="text" name="identifier" id="lib-edit-identifier" placeholder="ISBN, tag, or module" />
        </label>
      </div>
      <label>Note (optional, unhashed)
        <input type="text" name="ref_note" id="lib-edit-note" placeholder="Edition, errata, or context" />
      </label>
      <div style="display:flex;justify-content:flex-end;gap:8px;margin-top:4px">
        <button type="button" id="lib-edit-cancel">Cancel</button>
        <button type="submit" class="primary">Save metadata</button>
      </div>
    </form>
  </div>
  <div class="lib-add-dialog-foot">
    Provenance, PDF blobs, SHA-256, and attached transcripts stay intact; edit blobs or transcripts via CLI.
  </div>
</dialog>
<dialog id="lib-suspect-dialog" class="confirm-dialog lib-add-dialog" aria-labelledby="lib-suspect-dialog-title">
  <div class="lib-add-dialog-head">
    <div style="display:flex;align-items:baseline;gap:8px;min-width:0">
      <h2 id="lib-suspect-dialog-title">Flag excerpt as suspect</h2>
      <code id="lib-suspect-ex-ref" class="mono small muted truncate"></code>
    </div>
    <button type="button" id="lib-suspect-close" class="ctrl-sm">Close</button>
  </div>
  <div class="lib-add-dialog-body">
    <form id="lib-suspect-form" method="post" action="" class="form-stack" data-no-dirty="1" data-lib-dirty-guard="1">
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="t" class="js-active-thread" value="{t_slug_esc}" />
      <input type="hidden" name="suspect" value="1" />
      <div class="small muted">Pauses downstream Frontier and Cook runs until cleared. Does not alter verbatim text or Merkle hashes.</div>
      <label>Reason (optional, appended to unhashed <code>## Notes</code>)
        <input type="text" name="reason" id="lib-suspect-reason" placeholder="e.g. missing char 0 hypothesis, or [? check p = 2 case]" />
      </label>
      <div style="display:flex;justify-content:flex-end;gap:8px;margin-top:4px">
        <button type="button" id="lib-suspect-cancel">Cancel</button>
        <button type="submit" class="btn-danger">Flag as suspect</button>
      </div>
    </form>
  </div>
</dialog>
<script>
(function () {{
  var addDlg = document.getElementById("lib-add-dialog");
  var addClose = document.getElementById("lib-add-close");
  var editDlg = document.getElementById("lib-edit-dialog");
  var editClose = document.getElementById("lib-edit-close");
  var editCancel = document.getElementById("lib-edit-cancel");
  var editForm = document.getElementById("lib-edit-form");
  var editCit = document.getElementById("lib-edit-citation");
  var editWarn = document.getElementById("lib-edit-blast-warn");
  var editEx = document.getElementById("lib-edit-excerpt");
  var suspDlg = document.getElementById("lib-suspect-dialog");
  var suspClose = document.getElementById("lib-suspect-close");
  var suspCancel = document.getElementById("lib-suspect-cancel");
  var suspForm = document.getElementById("lib-suspect-form");
  var suspRef = document.getElementById("lib-suspect-ex-ref");
  var suspReason = document.getElementById("lib-suspect-reason");
  var editOrigCit = "";
  var editDirect = 0;
  var editTotal = 0;

  function looksLikeBibtex(raw) {{
    if (!raw) return false;
    var lines = String(raw).replace(/^\uFEFF/, "").split(/\r?\n/);
    for (var i = 0; i < lines.length; i++) {{
      var t = lines[i].trim();
      if (!t || t.charAt(0) === "%") continue;
      return /^@\s*[A-Za-z]+\s*[{{(]/.test(t);
    }}
    return false;
  }}

  function activateAddTab(name) {{
    if (!addDlg) return;
    addDlg.querySelectorAll("[data-lib-add-tab]").forEach(function (b) {{
      var on = b.getAttribute("data-lib-add-tab") === name;
      b.classList.toggle("active", on);
      b.setAttribute("aria-selected", on ? "true" : "false");
    }});
    addDlg.querySelectorAll("[data-lib-add-panel]").forEach(function (p) {{
      var on = p.getAttribute("data-lib-add-panel") === name;
      p.hidden = !on;
      if (on) {{
        var first = p.querySelector("input[type='text'], textarea");
        if (first) setTimeout(function () {{ try {{ first.focus(); }} catch (_) {{}} }}, 0);
      }}
    }});
  }}

  function updateEditBlastWarn() {{
    if (!editWarn || !editCit) return;
    var changed = editCit.value.trim() !== editOrigCit.trim();
    if (changed && editTotal > 0) {{
      editWarn.textContent = "Changing citation recomputes Merkle hashes and can stale receipts on "
        + editTotal + " active card(s) (" + editDirect + " direct).";
      editWarn.hidden = false;
    }} else {{
      editWarn.textContent = "";
      editWarn.hidden = true;
    }}
  }}

  if (addDlg) {{
    if (addClose) addClose.addEventListener("click", function () {{ addDlg.close(); }});
    addDlg.addEventListener("click", function (ev) {{ if (ev.target === addDlg) addDlg.close(); }});
    addDlg.querySelectorAll("[data-lib-add-tab]").forEach(function (t) {{
      t.addEventListener("click", function () {{
        activateAddTab(t.getAttribute("data-lib-add-tab") || "quick");
      }});
    }});
    var quickInput = document.getElementById("lib-add-quick-input");
    var bibArea = addDlg.querySelector('form[data-lib-add-panel="bibtex"] textarea[name="bibtex"]');
    if (quickInput && bibArea) {{
      quickInput.addEventListener("paste", function (ev) {{
        var cd = ev.clipboardData || window.clipboardData;
        var text = cd ? cd.getData("text/plain") : "";
        if (looksLikeBibtex(text)) {{
          ev.preventDefault();
          bibArea.value = text.replace(/^\uFEFF/, "").trim();
          activateAddTab("bibtex");
        }}
      }});
    }}
  }}

  if (editDlg) {{
    if (editClose) editClose.addEventListener("click", function () {{ editDlg.close(); }});
    if (editCancel) editCancel.addEventListener("click", function () {{ editDlg.close(); }});
    editDlg.addEventListener("click", function (ev) {{ if (ev.target === editDlg) editDlg.close(); }});
    if (editCit) editCit.addEventListener("input", updateEditBlastWarn);
  }}

  if (suspDlg) {{
    if (suspClose) suspClose.addEventListener("click", function () {{ suspDlg.close(); }});
    if (suspCancel) suspCancel.addEventListener("click", function () {{ suspDlg.close(); }});
    suspDlg.addEventListener("click", function (ev) {{ if (ev.target === suspDlg) suspDlg.close(); }});
  }}

  document.addEventListener("click", function (ev) {{
    var addBtn = ev.target && ev.target.closest ? ev.target.closest("[data-lib-add-open]") : null;
    if (addBtn && addDlg) {{
      activateAddTab("quick");
      if (typeof addDlg.showModal === "function") addDlg.showModal();
      var qi = document.getElementById("lib-add-quick-input");
      if (qi) setTimeout(function () {{ try {{ qi.focus(); }} catch (_) {{}} }}, 0);
      return;
    }}
    var suspBtn = ev.target && ev.target.closest ? ev.target.closest("[data-lib-suspect-open]") : null;
    if (suspBtn && suspDlg && suspForm) {{
      var ssid = suspBtn.getAttribute("data-src-id") || "";
      var sex = suspBtn.getAttribute("data-ex-slug") || "";
      suspForm.action = "/library/" + encodeURIComponent(ssid) + "/e/" + encodeURIComponent(sex) + "/suspect";
      if (suspRef) suspRef.textContent = ssid + '#' + sex;
      if (suspReason) suspReason.value = "";
      if (typeof window.autocrankSyncLibraryThread === "function") {{
        window.autocrankSyncLibraryThread();
      }}
      if (typeof suspDlg.showModal === "function") suspDlg.showModal();
      if (suspReason) setTimeout(function () {{ try {{ suspReason.focus(); }} catch (_) {{}} }}, 0);
      return;
    }}
    var editBtn = ev.target && ev.target.closest ? ev.target.closest("[data-lib-edit-open]") : null;
    if (editBtn && editDlg && editForm) {{
      var sid = editBtn.getAttribute("data-src-id") || "";
      editForm.action = "/library/" + encodeURIComponent(sid) + "/edit";
      var idEl = document.getElementById("lib-edit-src-id");
      if (idEl) idEl.textContent = sid;
      if (editEx) editEx.value = editBtn.getAttribute("data-src-excerpt") || "";
      editOrigCit = editBtn.getAttribute("data-src-citation") || "";
      editDirect = parseInt(editBtn.getAttribute("data-src-direct") || "0", 10) || 0;
      editTotal = parseInt(editBtn.getAttribute("data-src-total") || "0", 10) || 0;
      if (editCit) editCit.value = editOrigCit;
      var kEl = document.getElementById("lib-edit-kind");
      if (kEl) kEl.value = editBtn.getAttribute("data-src-kind") || "reference";
      var dEl = document.getElementById("lib-edit-doi");
      if (dEl) dEl.value = editBtn.getAttribute("data-src-doi") || "";
      var uEl = document.getElementById("lib-edit-url");
      if (uEl) uEl.value = editBtn.getAttribute("data-src-url") || "";
      var iEl = document.getElementById("lib-edit-identifier");
      if (iEl) iEl.value = editBtn.getAttribute("data-src-identifier") || "";
      var nEl = document.getElementById("lib-edit-note");
      if (nEl) nEl.value = editBtn.getAttribute("data-src-note") || "";
      updateEditBlastWarn();
      if (typeof window.autocrankSyncLibraryThread === "function") {{
        window.autocrankSyncLibraryThread();
      }}
      if (typeof editDlg.showModal === "function") editDlg.showModal();
      if (editCit) setTimeout(function () {{ try {{ editCit.focus(); }} catch (_) {{}} }}, 0);
    }}
  }});

  document.addEventListener("submit", function (ev) {{
    var form = ev.target;
    if (!form || !form.getAttribute || form.getAttribute("data-lib-dirty-guard") !== "1") return;
    if (window.AUTOCRANK_DIRTY) {{
      if (!confirm("You have unsaved edits on this page. Submitting will discard them. Continue?")) {{
        ev.preventDefault();
        ev.stopImmediatePropagation();
        return;
      }}
    }}
    if (form === editForm && editCit && editTotal > 0 && editCit.value.trim() !== editOrigCit.trim()) {{
      if (!confirm("Changing citation recomputes Merkle hashes and can stale receipts on "
        + editTotal + " active card(s) (" + editDirect + " direct). Continue?")) {{
        ev.preventDefault();
        ev.stopImmediatePropagation();
      }}
    }}
  }}, true);
}})();
</script>"#
        )
    };

    let search_box = if mode.is_static_export() {
        String::new()
    } else {
        format!(
            r#"<div class="lib-search-box">
  <form method="get" action="/library" class="quick-add" id="lib-search-form">
    <input type="hidden" name="t" class="js-active-thread" value="{t_slug_esc}" />
    <input type="text" id="lib-search-input" name="q" value="{av}" placeholder="Search excerpts, .tex, PDFs..." />
    <button type="submit" class="ctrl-sm">Go</button>
  </form>
</div>"#,
            av = escape_html(q_val),
        )
    };

    let lib_tree_script = r#"<script>
(function () {
  var tree = document.getElementById("lib-tree");
  var groupsWrap = document.getElementById("lib-tree-groups");
  var filterBtns = Array.from(document.querySelectorAll("[data-lib-filter]"));
  var curFilter = "all";
  var OPEN_KEY = "autocrank_lib_open";
  var FILTER_KEY = "autocrank_lib_filter";
  function readOpenMap() {
    try { return JSON.parse(sessionStorage.getItem(OPEN_KEY) || "{}") || {}; } catch (_) { return {}; }
  }
  function saveOpenMap(m) {
    try { sessionStorage.setItem(OPEN_KEY, JSON.stringify(m)); } catch (_) {}
  }
  function captureDomOpenMap() {
    var m = readOpenMap();
    if (!tree) return m;
    tree.querySelectorAll("[data-lib-toggle]").forEach(function (btn) {
      var sid = btn.getAttribute("data-lib-toggle");
      if (sid) m[sid] = btn.classList.contains("is-open");
    });
    return m;
  }
  function setGroupOpen(sid, open, persist) {
    if (!tree) return;
    var ch = tree.querySelector('[data-lib-children="' + sid + '"]');
    var btn = tree.querySelector('[data-lib-toggle="' + sid + '"]');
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
  function restoreGroupStates(openMap, forceOpenActive) {
    if (!tree) return;
    tree.querySelectorAll("[data-lib-group]").forEach(function (g) {
      var sid = g.getAttribute("data-lib-group");
      var hasAct = !!g.querySelector(".active");
      if (typeof openMap[sid] === "boolean") {
        if (!forceOpenActive || !hasAct) {
          setGroupOpen(sid, openMap[sid], false);
        }
      }
    });
  }
  // Restore persisted open/collapsed state except for actively selected or suspect groups
  restoreGroupStates(readOpenMap(), true);
  if (tree) {
    tree.addEventListener("click", function (ev) {
      var btn = ev.target && ev.target.closest ? ev.target.closest("[data-lib-toggle]") : null;
      if (!btn || !tree.contains(btn)) return;
      ev.preventDefault();
      ev.stopPropagation();
      var sid = btn.getAttribute("data-lib-toggle");
      var isOpen = btn.classList.contains("is-open");
      setGroupOpen(sid, !isOpen, true);
    });
  }
  function applyLibFilter(f, persist) {
    curFilter = f;
    if (persist !== false) {
      try { sessionStorage.setItem(FILTER_KEY, f); } catch (_) {}
    }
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
    var emptyMsg = document.getElementById("lib-filter-empty");
    if (emptyMsg) emptyMsg.hidden = visibleGroups > 0;
  }
  filterBtns.forEach(function (b) {
    b.addEventListener("click", function () {
      applyLibFilter(b.getAttribute("data-lib-filter") || "all", true);
    });
  });
  try {
    var savedFilter = sessionStorage.getItem(FILTER_KEY);
    if (savedFilter && savedFilter !== "all" && filterBtns.some(function (b) { return b.getAttribute("data-lib-filter") === savedFilter; })) {
      applyLibFilter(savedFilter, false);
      var activeCard = tree ? tree.querySelector(".lib-ex-card.active, .lib-src-card.active") : null;
      var activeGroup = activeCard ? activeCard.closest("[data-lib-group]") : null;
      var activeHidden = !!(activeCard && (activeCard.hidden || (activeGroup && activeGroup.hidden)));
      var anyVisible = tree ? !!tree.querySelector("[data-lib-group]:not([hidden])") : true;
      var justActed = /[?&]msg=/.test(location.search);
      if (!anyVisible || (activeHidden && !justActed)) {
        applyLibFilter("all", true);
      }
    }
  } catch (_) {}
  window.autocrankSetLibActive = function (sid, ex, opts) {
    if (!tree) return;
    var preserve = !!(opts && opts.preserveScroll);
    tree.querySelectorAll(".lib-src-card.active, .lib-ex-card.active").forEach(function (el) {
      el.classList.remove("active");
    });
    if (!sid) return;
    if (!preserve) {
      setGroupOpen(sid, true, false);
    }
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
      if (!preserve) {
        var targetGroup = target.closest("[data-lib-group]");
        if (target.hidden || (targetGroup && targetGroup.hidden)) {
          applyLibFilter("all", true);
          setGroupOpen(sid, true, false);
        }
      }
      target.classList.add("active");
      if (!preserve) {
        try { target.scrollIntoView({ block: "nearest" }); } catch (_) {}
      }
    }
  };
  window.autocrankRefreshLibTree = function (treeHtml, srcCount, exCount, activeSrc, activeEx, opts) {
    if (!tree || !groupsWrap || typeof treeHtml !== "string") return;
    var preserve = !!(opts && opts.preserveScroll);
    var prevScroll = tree.scrollTop;
    var domOpenMap = captureDomOpenMap();
    groupsWrap.innerHTML = treeHtml;
    var titleEl = document.querySelector(".lib-rail-title");
    if (titleEl && typeof srcCount === "number" && typeof exCount === "number") {
      titleEl.textContent = "Library (" + srcCount + " · " + exCount + " ex)";
      titleEl.title = "Library (" + srcCount + " sources · " + exCount + " excerpts)";
    }
    restoreGroupStates(domOpenMap, !preserve);
    if (curFilter && curFilter !== "all") {
      applyLibFilter(curFilter, false);
    }
    window.autocrankSetLibActive(activeSrc, activeEx, opts);
    tree.scrollTop = prevScroll;
  };
})();
</script>"#;

    let left_rail = format!(
        r#"<aside class="left-rail lib-rail">
  {search_box}
  <div class="lib-filter-box">
    <div class="rail-head" style="margin-bottom:6px">
      <span class="lib-rail-title" title="Library ({cnt} sources &middot; {total_excerpts} excerpts)">Library ({cnt} &middot; {total_excerpts} ex)</span>
      {add_header_btn}
    </div>
    <div class="rail-filters" style="margin-bottom:0" role="group" aria-label="Filter library excerpts">
      <button type="button" class="active" data-lib-filter="all">All</button>
      <button type="button" data-lib-filter="todo">Todo</button>
      <button type="button" data-lib-filter="suspect">Susp</button>
      <button type="button" data-lib-filter="clean">Clean</button>
    </div>
  </div>
  <div class="lib-tree-scroll" id="lib-tree">
    <div id="lib-tree-groups">{tree_groups}</div>
    <div id="lib-filter-empty" class="small muted" style="padding:14px 6px;text-align:center" hidden>No matching excerpts.</div>
  </div>
  {lib_tree_script}
</aside>"#,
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
        r#"<div class="shell-lib">{left_rail}<div class="sash" data-sash="lib" role="separator" aria-orientation="vertical" aria-label="Resize library sidebar" title="Drag to resize · <120px to collapse · double-click to reset ([)"><span class="sash-tip"></span></div>{main_html}</div>{lib_dialogs}"#
    );
    page_shell(ws, active_thread, "library", "Library", chrome, &body_inner)
}
