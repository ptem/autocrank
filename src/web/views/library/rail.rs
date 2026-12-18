use super::super::shell::AccessMode;
use super::super::ui::render_status_chip;
use crate::graph::excerpt_status_glyph;
use crate::library::{MAX_TRANSCRIPT_BYTES, SearchReport, excerpt_canonical_url, parse_source_ref};
use crate::markdown::{escape_html, render_markdown_in_workspace};
use crate::model::{ExcerptFrontmatter, LibrarySource};
use crate::workspace::{ThreadData, Workspace, safe_join};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

pub(super) fn resolve_source_pdf_on_disk(
    ws: &Workspace,
    sid: &str,
    src: &LibrarySource,
) -> Option<PathBuf> {
    crate::library::resolve_local_pdf_blob(&ws.root, sid, src).ok()
}

pub(super) fn resolve_source_transcript_on_disk(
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

pub(super) fn render_transcript_pane(
    ws: &Workspace,
    active_thread: &ThreadData,
    sid: &str,
    src: &LibrarySource,
    ex_fm: Option<&ExcerptFrontmatter>,
) -> Option<String> {
    let (tr_rel, tr_text) = resolve_source_transcript_on_disk(ws, sid, src)?;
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
    Some(format!(
        r#"<div class="lib-transcript-head">
  <span>Transcript &middot; <code>library/{rel}</code></span>
  {ext_link}
</div>
<div class="lib-transcript-body prose">{rendered}</div>"#,
        rel = escape_html(&tr_rel),
    ))
}

pub(super) fn render_reference_right_pane(
    ws: &Workspace,
    active_thread: &ThreadData,
    sid: &str,
    src: &LibrarySource,
    ex_fm: Option<&ExcerptFrontmatter>,
    mode: AccessMode,
) -> String {
    let sid_esc = escape_html(sid);
    if let Some(html) = render_transcript_pane(ws, active_thread, sid, src, ex_fm) {
        return html;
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

pub(super) fn render_library_tree(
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
                let uses = ex_use_counts
                    .get(&(sid.clone(), ex_slug.clone()))
                    .copied()
                    .unwrap_or(0);
                let mut glyph = excerpt_status_glyph(lib, sid, ex_slug, doc);
                let has_erratum = doc.frontmatter.has_erratum();
                if has_erratum && uses > 0 {
                    glyph.tone = "err";
                }
                let bucket = if doc.frontmatter.suspect || (has_erratum && uses > 0) {
                    susp_ct += 1;
                    "suspect"
                } else if has_erratum || lib.is_excerpt_verified(sid, ex_slug) {
                    ver_ct += 1;
                    "clean"
                } else {
                    todo_ct += 1;
                    "todo"
                };
                let is_act = selected_source == Some(sid.as_str())
                    && selected_excerpt == Some(ex_slug.as_str());
                let act_cls = if is_act { " active" } else { "" };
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

        let cites = src_use_counts.get(sid).copied().unwrap_or(0);
        let (src_tone, src_code) = super::super::source_flags::library_source_tree_status(
            src, susp_ct, todo_ct, ver_ct, ex_total, cites,
        );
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

pub(super) fn render_library_search_left(
    q_val: &str,
    search_report: Option<&SearchReport>,
) -> String {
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
    format!(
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
    )
}
