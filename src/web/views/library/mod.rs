mod excerpt;
mod rail;

use super::shell::{AccessMode, PageChrome, page_shell};
use crate::library::SearchReport;
use crate::markdown::escape_html;
use crate::workspace::{ThreadData, Workspace};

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
    pub transcript_html: Option<String>,
}

/// Renders only the main Library pane slots (`#lib-head-slot`, `#lib-left-slot`, `#lib-tree-groups`,
/// and PDF metadata) so initial SSR and `X-Autocrank-Partial: 1` swaps share one single rendering path.
#[expect(
    clippy::too_many_arguments,
    reason = "library SSR partial renderer accepting explicit workspace, selection, search, flash, and mode parameters"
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
    let (tree_html, source_count, excerpt_count) = rail::render_library_tree(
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
        return LibraryPartial {
            title: format!("Library search: {q_val} — autocrank"),
            mode: "other",
            active_source: None,
            active_excerpt: None,
            head_html: flash_html,
            left_html: rail::render_library_search_left(q_val, search_report),
            tree_html,
            source_count,
            excerpt_count,
            pdf_source: None,
            pdf_page: None,
            pdf_iframe_url: None,
            pdf_tab_url: None,
            pdf_bar_title: String::new(),
            pdf_empty_html: String::new(),
            transcript_html: None,
        };
    }

    if let (Some(sid), Some(ex_slug)) = (selected_source, selected_excerpt) {
        if let Some(ex_doc) = lib.excerpts.get(sid).and_then(|m| m.get(ex_slug)) {
            return excerpt::render_library_excerpt_partial(
                ws,
                active_thread,
                sid,
                ex_slug,
                ex_doc,
                flash_html,
                tree_html,
                source_count,
                excerpt_count,
                mode,
                &csrf_esc,
            );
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
            transcript_html: None,
        };
    }

    if let Some(sid) = selected_source.filter(|s| lib.index.sources.contains_key(*s)) {
        return excerpt::render_library_source_partial(
            ws,
            active_thread,
            sid,
            flash_html,
            tree_html,
            source_count,
            excerpt_count,
            mode,
            &csrf_esc,
        );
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
        transcript_html: None,
    }
}

/// Full-bleed 16:9 Library & Side-by-Side Excerpt Verifier.
#[expect(
    clippy::too_many_arguments,
    reason = "library SSR page renderer accepting explicit workspace, selection, search, flash, and chrome parameters"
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
</dialog>{erratum_dialog}"#,
            erratum_dialog =
                super::source_flags::render_library_erratum_dialog(&csrf_esc, &t_slug_esc),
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
</aside>"#,
    );
    let has_pdf = partial.pdf_iframe_url.is_some();
    let has_transcript = partial.transcript_html.is_some();
    let hid = |show: bool| if show { "" } else { " hidden" };
    let pdf_bar_hidden = hid(has_pdf);
    let seg_hidden = hid(has_pdf && has_transcript);
    let pdf_stage_hidden = if has_pdf {
        r#" data-pdf-ready="0""#
    } else {
        " hidden"
    };
    let pdf_empty_hidden = hid(!has_pdf);
    let pdf_tab_href = partial
        .pdf_tab_url
        .as_deref()
        .map(escape_html)
        .unwrap_or_else(|| "#".into());
    let pdf_tab_hidden = hid(partial.pdf_tab_url.is_some());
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
    let transcript_html = partial.transcript_html.as_deref().unwrap_or("");
    let main_html = format!(
        r#"<main class="center-pane" id="lib-pane" data-lib-mode="{lib_mode}">
  <div id="lib-head-slot">{head_html}</div>
  <div class="center-body lib-body-grid" id="lib-body">
    <div id="lib-left-slot">{left_html}</div>
    <div id="lib-pdf-slot">
      <div class="col-bar" id="lib-pdf-bar"{pdf_bar_hidden}>
        <span id="lib-pdf-title">{bar_title}</span>
        <div class="lib-pdf-bar-acts">
          <div class="seg" id="lib-right-seg" role="group" aria-label="Right pane view"{seg_hidden}>
            <button type="button" class="active" data-lib-right-mode="pdf">PDF</button>
            <button type="button" data-lib-right-mode="transcript">Transcript</button>
          </div>
          <a id="lib-pdf-open" href="{pdf_tab_href}" target="_blank"{pdf_tab_hidden}>Open PDF in tab</a>
        </div>
      </div>
      <div class="pdf-stage" id="lib-pdf-stage" data-pdf-source="{ps}" data-pdf-page="{pp}" data-pdf-url="{pu}"{pdf_stage_hidden}>{initial_iframe}</div>
      <div id="lib-transcript-pane" class="lib-transcript-pane" hidden>{transcript_html}</div>
      <div id="lib-pdf-empty"{pdf_empty_hidden}>{empty_html}</div>
    </div>
  </div>
</main>"#,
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
        r#"<div class="shell-lib">{left_rail}<div class="sash" data-sash="lib" role="separator" aria-orientation="vertical" aria-label="Resize library sidebar" title="Drag to resize · <120px to collapse · double-click to reset ([)"><span class="sash-tip"></span></div>{main_html}</div>{lib_dialogs}<script src="/assets/js/library.js" defer></script>"#
    );
    page_shell(ws, active_thread, "library", "Library", chrome, &body_inner)
}
