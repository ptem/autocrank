use super::snapshot::{LibraryWorkspaceSnapshot, SourceDetailPayload};
use super::{LibraryBootMeta, LibraryViewOpts};
use crate::markdown::escape_html;
use crate::web::types::{AccessMode, PageChrome, json_for_script};
use crate::web::views::shell::page_shell;
use crate::web::views::source_flags::{
    render_excerpt_erratum_banner, render_source_scan_flags_inline,
};
use crate::workspace::{ThreadData, Workspace};

fn render_ssr_dialogs(mode: AccessMode, csrf_esc: &str, t_slug_esc: &str) -> String {
    let mut out = String::from(
        r#"<dialog id="lib-full-modal" class="lib-full-dialog" data-no-dirty="1" aria-labelledby="lib-fm-title"></dialog>
<dialog id="lib-modal" class="confirm-dialog lib-add-dialog" data-no-dirty="1" aria-labelledby="lib-modal-title"></dialog>
<div class="lib-menu-pop" id="lib-action-menu" role="menu" hidden></div>
<div class="lib-toast" id="lib-toast" role="status" aria-live="polite" hidden></div>"#,
    );
    if mode.is_read_only() {
        return out;
    }
    out.push_str(&format!(
        r#"
<dialog id="lib-add-dialog" class="confirm-dialog lib-add-dialog" data-no-dirty="1" aria-labelledby="lib-add-dialog-title">
  <div class="lib-add-dialog-head">
    <h2 id="lib-add-dialog-title">Add literature source</h2>
    <button type="button" id="lib-add-close" class="ctrl-xs ghost" aria-label="Close">&times;</button>
  </div>
  <div class="lib-dialog-tabs" role="tablist">
    <button type="button" class="ctrl-xs active" data-lib-add-tab="quick" role="tab" aria-selected="true">Quick import</button>
    <button type="button" class="ctrl-xs" data-lib-add-tab="manual" role="tab" aria-selected="false">Manual reference</button>
    <button type="button" class="ctrl-xs" data-lib-add-tab="bibtex" role="tab" aria-selected="false">Paste BibTeX</button>
    <button type="button" class="ctrl-xs" data-lib-add-tab="spool" role="tab" aria-selected="false">Add spool</button>
  </div>
  <div class="lib-add-dialog-body">
    <form method="post" action="/library/add-source" class="form-stack" data-lib-add-panel="quick" data-no-dirty="1" data-js-submit="1">
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="mode" value="quick" />
      <input type="hidden" name="t" class="js-active-thread" value="{t_slug_esc}" />
      <label>Identifier, URL, or single BibTeX entry
        <input type="text" name="target" id="lib-add-quick-input" placeholder="arXiv ID, DOI (10.xxxx/...), stacks:004Z, kerodon:0003, mathlib:Decl, PDF URL…" required />
      </label>
      <div class="small muted">Auto-detects arXiv IDs/URLs, DOIs, Stacks/Kerodon tags, Mathlib declarations, direct PDF URLs, and pasted BibTeX.</div>
      <div class="alert error" data-dlg-err="1" hidden></div>
      <div class="lib-dlg-actions">
        <button type="button" class="ctrl-sm ghost" data-lib-add-cancel="1">Cancel</button>
        <button type="submit" class="ctrl-sm primary">Import source</button>
      </div>
    </form>
    <form method="post" action="/library/add-source" class="form-stack" data-lib-add-panel="manual" data-no-dirty="1" data-js-submit="1" hidden>
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="mode" value="manual" />
      <input type="hidden" name="t" class="js-active-thread" value="{t_slug_esc}" />
      <label>Citation
        <input type="text" name="citation" placeholder="e.g. R. Hartshorne, Algebraic Geometry, GTM 52, Springer (1977)" required />
      </label>
      <div class="lib-dlg-grid-2">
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
      <div class="lib-dlg-grid-2">
        <label>DOI (optional)
          <input type="text" name="doi" placeholder="10.1007/978-1-4757-3849-0" />
        </label>
        <label>URL (optional)
          <input type="text" name="url" placeholder="example.org/..." />
        </label>
      </div>
      <div class="lib-dlg-grid-2">
        <label>Identifier (optional)
          <input type="text" name="identifier" placeholder="ISBN, tag, or module" />
        </label>
        <label>Note (optional)
          <input type="text" name="ref_note" placeholder="Edition, errata, or context" />
        </label>
      </div>
      <label class="lib-check-row">
        <input type="checkbox" name="unrefereed" value="1" />
        Mark as unrefereed preprint / draft (adds unrefereed caveat)
      </label>
      <div class="alert error" data-dlg-err="1" hidden></div>
      <div class="lib-dlg-actions">
        <button type="button" class="ctrl-sm ghost" data-lib-add-cancel="1">Cancel</button>
        <button type="submit" class="ctrl-sm primary">Add reference</button>
      </div>
    </form>
    <form method="post" action="/library/add-source" class="form-stack" data-lib-add-panel="bibtex" data-no-dirty="1" data-js-submit="1" hidden>
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="mode" value="bibtex" />
      <input type="hidden" name="t" class="js-active-thread" value="{t_slug_esc}" />
      <label>BibTeX entries (one or more)
        <textarea name="bibtex" rows="8" class="code-ed lib-dlg-ta" placeholder="@book{{Hartshorne1977,&#10;  author = {{Robin Hartshorne}},&#10;  title = {{Algebraic Geometry}},&#10;  publisher = {{Springer}},&#10;  year = {{1977}}&#10;}}" required></textarea>
      </label>
      <label class="lib-check-row">
        <input type="checkbox" name="unrefereed" value="1" />
        Mark imported entries as unrefereed preprints
      </label>
      <div class="alert error" data-dlg-err="1" hidden></div>
      <div class="lib-dlg-actions">
        <button type="button" class="ctrl-sm ghost" data-lib-add-cancel="1">Cancel</button>
        <button type="submit" class="ctrl-sm primary">Import BibTeX</button>
      </div>
    </form>
    <form method="post" action="/library/spools/add" class="form-stack" id="lib-add-spool-form" data-lib-add-panel="spool" data-no-dirty="1" data-js-submit="1" hidden>
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="t" class="js-active-thread" value="{t_slug_esc}" />
      <div class="small muted">Read-only reference packs (settled threads or corpora like the Stacks Project). Unlike individual Library sources, packs stay outside Git in your local cache while <code>spools.toml</code> tracks the mount for collaborators.</div>
      <div class="lib-spool-store" id="lib-add-spool-store" hidden>
        <div class="lib-spool-store-head">
          <span class="small muted">Cached on this machine</span>
          <span class="small subtle" id="lib-add-spool-store-cnt"></span>
        </div>
        <input type="search" class="ctrl-xs lib-spool-store-filter" id="lib-add-spool-store-filter" placeholder="Filter cached packs..." aria-label="Filter cached packs" hidden />
        <div class="lib-spool-store-list" id="lib-add-spool-store-list"></div>
      </div>
      <div class="lib-spool-dropzone" id="lib-add-spool-drop" role="button" tabindex="0">
        <input type="file" id="lib-add-spool-file" accept=".spool" hidden />
        <span class="small" id="lib-add-spool-drop-lbl">Drop a local <code>.spool</code> file here, or click to choose</span>
      </div>
      <label>Or paste an HTTPS URL or sha256 digest
        <input type="text" name="target" id="lib-add-spool-target" placeholder="https://.../pack.spool or sha256:..." />
      </label>
      <div class="lib-dlg-grid-2">
        <label>Short name (optional, e.g. stacks)
          <input type="text" name="mount_as" id="lib-add-spool-mount" placeholder="defaults to pack name" />
        </label>
        <label>Origin note (optional, saved in spools.toml)
          <input type="text" name="note" id="lib-add-spool-note" placeholder="Source or release note" />
        </label>
      </div>
      <div class="alert error" id="lib-add-spool-err" data-dlg-err="1" hidden></div>
      <div class="lib-dlg-actions">
        <button type="button" class="ctrl-sm ghost" data-lib-add-cancel="1">Cancel</button>
        <button type="submit" class="ctrl-sm primary">Add spool</button>
      </div>
    </form>
  </div>
  <div class="lib-add-dialog-foot" id="lib-add-dialog-foot">
    Local PDFs, slides, or transcripts: run <code>autocrank source add ./file.pdf [--scanned]</code> or <code>autocrank source attach-transcript &lt;id&gt; ./notes.md</code>.
  </div>
</dialog>
<dialog id="lib-edit-dialog" class="confirm-dialog lib-add-dialog" data-no-dirty="1" aria-labelledby="lib-edit-dialog-title">
  <div class="lib-add-dialog-head">
    <div class="lib-dlg-title-row">
      <h2 id="lib-edit-dialog-title">Edit source metadata</h2>
      <code id="lib-edit-src-id" class="mono small muted truncate"></code>
    </div>
    <button type="button" id="lib-edit-close" class="ctrl-xs ghost" aria-label="Close">&times;</button>
  </div>
  <div class="lib-add-dialog-body">
    <form id="lib-edit-form" method="post" action="" class="form-stack" data-no-dirty="1" data-js-submit="1">
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="t" class="js-active-thread" value="{t_slug_esc}" />
      <input type="hidden" name="excerpt" id="lib-edit-excerpt" value="" />
      <label>Citation
        <input type="text" name="citation" id="lib-edit-citation" required />
      </label>
      <div id="lib-edit-dependents-warn" class="lib-edit-warn" hidden></div>
      <div class="lib-dlg-grid-2">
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
      <div class="lib-dlg-grid-2">
        <label>URL (optional)
          <input type="text" name="url" id="lib-edit-url" placeholder="example.org/..." />
        </label>
        <label>Identifier (optional)
          <input type="text" name="identifier" id="lib-edit-identifier" placeholder="ISBN, tag, or module" />
        </label>
      </div>
      <label>Note (optional, unhashed)
        <input type="text" name="ref_note" id="lib-edit-note" placeholder="Edition, errata, or context" />
      </label>
      <div class="lib-dlg-actions">
        <button type="button" id="lib-edit-cancel" class="ctrl-sm ghost">Cancel</button>
        <button type="submit" class="ctrl-sm primary">Save metadata</button>
      </div>
    </form>
  </div>
  <div class="lib-add-dialog-foot">
    Provenance, PDF blobs, SHA-256, and attached transcripts stay intact; edit blobs or transcripts via CLI.
  </div>
</dialog>
<dialog id="lib-suspect-dialog" class="confirm-dialog lib-add-dialog" data-no-dirty="1" aria-labelledby="lib-suspect-dialog-title">
  <div class="lib-add-dialog-head">
    <div class="lib-dlg-title-row">
      <h2 id="lib-suspect-dialog-title">Flag excerpt as suspect</h2>
      <code id="lib-suspect-ex-ref" class="mono small muted truncate"></code>
    </div>
    <button type="button" id="lib-suspect-close" class="ctrl-xs ghost" aria-label="Close">&times;</button>
  </div>
  <div class="lib-add-dialog-body">
    <form id="lib-suspect-form" method="post" action="" class="form-stack" data-no-dirty="1" data-js-submit="1">
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="t" class="js-active-thread" value="{t_slug_esc}" />
      <input type="hidden" name="suspect" id="lib-suspect-val" value="1" />
      <div class="small muted" id="lib-suspect-desc">Pauses dependent Frontier and Cook runs until cleared and blocks verification signing. Does not alter verbatim text or Merkle hashes.</div>
      <label><span>Reason (optional, appended to unhashed <code>## Notes</code>)</span>
        <input type="text" name="reason" id="lib-suspect-reason" placeholder="e.g. missing char 0 hypothesis, or [? check p = 2 case]" />
      </label>
      <div class="lib-dlg-actions">
        <button type="button" id="lib-suspect-cancel" class="ctrl-sm ghost">Cancel</button>
        <button type="submit" id="lib-suspect-submit" class="ctrl-sm btn-danger">Flag as suspect</button>
      </div>
    </form>
  </div>
</dialog>
<dialog id="lib-erratum-dialog" class="confirm-dialog lib-add-dialog" data-no-dirty="1" aria-labelledby="lib-erratum-dialog-title">
  <div class="lib-add-dialog-head">
    <div class="lib-dlg-title-row">
      <h2 id="lib-erratum-dialog-title">Record confirmed erratum</h2>
      <code id="lib-erratum-ex-ref" class="mono small muted truncate"></code>
    </div>
    <button type="button" id="lib-erratum-close" class="ctrl-xs ghost" aria-label="Close">&times;</button>
  </div>
  <div class="lib-add-dialog-body">
    <form id="lib-erratum-form" method="post" action="" class="form-stack" data-no-dirty="1" data-js-submit="1">
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="t" class="js-active-thread" value="{t_slug_esc}" />
      <input type="hidden" name="action" id="lib-erratum-action" value="set" />
      <div class="small muted">Marks a confirmed error in the published statement while keeping PDF verification intact. Blocks active cards citing this excerpt directly until those cards are rewired.</div>
      <label>Erratum summary
        <input type="text" name="note" id="lib-erratum-note" placeholder="e.g. Missing (-1)^c sign factor in published Theorem 2" required />
      </label>
      <label><span>Superseded by card (optional, <code>&lt;thread&gt;/&lt;card&gt;</code>)</span>
        <input type="text" name="superseded_by" id="lib-erratum-sup" placeholder="e.g. spectral-gap/corrected-bound" />
      </label>
      <div class="lib-dlg-actions lib-dlg-actions-split">
        <button type="button" id="lib-erratum-clear" class="ctrl-sm btn-danger" hidden>Clear erratum</button>
        <div class="lib-dlg-actions-right">
          <button type="button" id="lib-erratum-cancel" class="ctrl-sm ghost">Cancel</button>
          <button type="submit" class="ctrl-sm primary">Save erratum</button>
        </div>
      </div>
    </form>
  </div>
</dialog>"#
    ));
    out
}

/// Render readable, semantically valid SSR initial content inside `#lib-workspace` (preserving
/// `<h1>`, scan-flag notes, reverse links, receipt attribution, and transcript preview before JS
/// hydrates the interactive 3-tab Open-Desk workbench).
fn truncate_ssr_html_top_level(html: &str, max_bytes: usize) -> &str {
    if html.len() <= max_bytes {
        return html;
    }
    let mut end = max_bytes;
    while end > 0 && !html.is_char_boundary(end) {
        end -= 1;
    }
    let b = html.as_bytes();
    let mut i = 0;
    let mut depth: usize = 0;
    let mut last_cut = 0;
    while i < end {
        if b[i] != b'<' {
            i += 1;
            continue;
        }
        if html[i..].starts_with("<!--") {
            let Some(rel) = html[i + 4..].find("-->") else {
                break;
            };
            i += 4 + rel + 3;
            continue;
        }
        let Some(rel_gt) = html[i..].find('>') else {
            break;
        };
        let tag_end = i + rel_gt + 1;
        if tag_end > end {
            break;
        }
        let inner = html[i + 1..i + rel_gt].trim();
        let is_close = inner.starts_with('/');
        let self_close = inner.ends_with('/');
        let name_src = if is_close { &inner[1..] } else { inner };
        let tag_name = name_src
            .split(|c: char| c.is_ascii_whitespace() || c == '/')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_void = matches!(
            tag_name.as_str(),
            "area"
                | "base"
                | "br"
                | "col"
                | "embed"
                | "hr"
                | "img"
                | "input"
                | "link"
                | "meta"
                | "param"
                | "source"
                | "track"
                | "wbr"
        );
        if is_close {
            depth = depth.saturating_sub(1);
            if depth == 0
                && matches!(
                    tag_name.as_str(),
                    "p" | "h1"
                        | "h2"
                        | "h3"
                        | "h4"
                        | "h5"
                        | "h6"
                        | "ul"
                        | "ol"
                        | "blockquote"
                        | "pre"
                        | "table"
                        | "div"
                )
            {
                last_cut = tag_end;
            }
        } else if !self_close && !is_void && !tag_name.is_empty() && !tag_name.starts_with('!') {
            depth += 1;
        } else if depth == 0 && tag_name == "hr" {
            last_cut = tag_end;
        }
        i = tag_end;
    }
    &html[..last_cut]
}

fn render_ssr_initial_content(
    ws: &Workspace,
    boot: &LibraryBootMeta,
    snapshot: &LibraryWorkspaceSnapshot,
    detail: Option<&SourceDetailPayload>,
    mode: AccessMode,
) -> String {
    let mut flash_html = String::new();
    if let Some(m) = boot
        .flash
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        flash_html.push_str(&format!(
            r#"<div class="alert success">{}</div>"#,
            escape_html(m)
        ));
    }
    if let Some(e) = boot
        .flash_err
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        flash_html.push_str(&format!(
            r#"<div class="alert error">{}</div>"#,
            escape_html(e)
        ));
    }

    if let Some(sid) = boot.selected_source.as_deref()
        && let Some(src) = snapshot.sources.iter().find(|s| s.id == sid)
    {
        let raw_src = ws.library.index.sources.get(sid);
        let flag_note = raw_src
            .map(|s| render_source_scan_flags_inline(&s.scan_flags))
            .unwrap_or_default();
        let transcript_block = detail
            .and_then(|d| d.transcript_html.as_deref())
            .map(|html| {
                // Full transcript_html is already embedded in `autocrank-library-data`; cap the
                // throwaway SSR fallback at a top-level closing block boundary so large
                // transcripts neither double HTML parse cost nor emit unclosed containers.
                let preview = truncate_ssr_html_top_level(html, 8192);
                format!(
                    r#"<section class="lib-ssr-transcript"><div class="lib-transcript-body prose">{preview}</div></section>"#
                )
            })
            .unwrap_or_default();

        if let Some(ex_slug) = boot.selected_excerpt.as_deref()
            && let Some(ex) = src.excerpts.iter().find(|e| e.slug == ex_slug)
        {
            let ex_doc = ws.library.excerpts.get(sid).and_then(|m| m.get(ex_slug));
            let erratum_banner = ex_doc
                .map(|d| render_excerpt_erratum_banner(ws, &d.frontmatter, ex.used_by.len()))
                .unwrap_or_default();
            let signed_by = ex
                .signed_by
                .as_deref()
                .map(|s| format!(r#" <span class="mono t-sub">by {}</span>"#, escape_html(s)))
                .unwrap_or_default();
            let loc = ex
                .display_locator
                .as_deref()
                .map(|l| format!(r#" <span class="mono t-sub">{}</span>"#, escape_html(l)))
                .unwrap_or_default();
            let used_by = if ex.used_by.is_empty() {
                String::new()
            } else {
                let links: Vec<String> = ex
                    .used_by
                    .iter()
                    .map(|c| {
                        format!(
                            r#"<a class="chip-hairline" href="{}" data-card-modal="{}">{}</a>"#,
                            escape_html(&c.href),
                            escape_html(&c.key),
                            escape_html(&c.key),
                        )
                    })
                    .collect();
                format!(
                    r#"<div class="lib-ssr-meta"><span>Used by ({})</span> {}</div>"#,
                    ex.used_by.len(),
                    links.join(" ")
                )
            };
            let audited_by = if ex.audited_by.is_empty() {
                String::new()
            } else {
                let links: Vec<String> = ex
                    .audited_by
                    .iter()
                    .map(|c| {
                        format!(
                            r#"<a class="chip-hairline" href="{}" data-card-modal="{}">{}</a>"#,
                            escape_html(&c.href),
                            escape_html(&c.key),
                            escape_html(&c.key),
                        )
                    })
                    .collect();
                format!(
                    r#"<div class="lib-ssr-meta"><span>Audited by ({})</span> {}</div>"#,
                    ex.audited_by.len(),
                    links.join(" ")
                )
            };
            let ext_link = ex
                .canonical_url
                .as_deref()
                .or(src.canonical_url.as_deref())
                .map(|u| {
                    format!(
                        r#" <a class="small" href="{}" target="_blank" rel="noopener">{} &#8599;</a>"#,
                        escape_html(u),
                        escape_html(u),
                    )
                })
                .unwrap_or_default();
            let stmt_html = detail
                .and_then(|d| d.excerpts.get(ex_slug))
                .map(|d| d.verbatim_html.as_str())
                .unwrap_or("");
            let copy_hint = if mode.is_static_export() {
                String::new()
            } else {
                let prompt_url = format!(
                    "/library/{}/e/{}/context-prompt",
                    crate::web::types::percent_encode_query(sid),
                    crate::web::types::percent_encode_query(ex_slug),
                );
                format!(
                    r#" <button type="button" class="ctrl-sm" data-copy-prompt-url="{}" data-copy-prompt-label="Copied excerpt">Copy excerpt</button>"#,
                    escape_html(&prompt_url)
                )
            };
            return format!(
                r#"{flash_html}<div class="lib-ssr-fallback">
  <div class="lib-ssr-head">
    <h1>{title}</h1>{loc}{signed_by}{copy_hint}{ext_link}
  </div>
  {erratum_banner}{flag_note}{used_by}{audited_by}
  <div class="prose">{stmt_html}</div>
  {transcript_block}
</div>"#,
                title = escape_html(&ex.title),
            );
        }

        let bib_block = src
            .bibtex
            .as_deref()
            .filter(|b| !b.trim().is_empty())
            .map(|b| {
                format!(
                    r#"<details><summary>BibTeX</summary><pre>{}</pre></details>"#,
                    escape_html(b.trim())
                )
            })
            .unwrap_or_default();
        return format!(
            r#"{flash_html}<div class="lib-ssr-fallback">
  <div class="lib-ssr-head"><h1>{cit}</h1><span class="mono t-sub">{prov}</span></div>
  {flag_note}
  {bib_block}
  {transcript_block}
</div>"#,
            cit = escape_html(&src.citation),
            prov = escape_html(&src.provenance),
        );
    }

    let n_src = snapshot.sources.len();
    let n_ex: usize = snapshot.sources.iter().map(|s| s.excerpts.len()).sum();
    format!(
        r#"{flash_html}<div class="lib-ssr-fallback">
  <div class="lib-ssr-head"><h1>Reference library</h1><span class="mono t-sub">{n_src} sources &middot; {n_ex} excerpts</span></div>
</div>"#
    )
}

fn build_boot_json_with_optional_snapshot(
    boot: &LibraryBootMeta,
    snapshot_json_escaped: Option<&str>,
) -> String {
    let mut meta_json = json_for_script(boot);
    if let Some(snap_raw) = snapshot_json_escaped
        && meta_json.ends_with('}')
    {
        meta_json.pop();
        let mut combined = String::with_capacity(meta_json.len() + snap_raw.len() + 14);
        combined.push_str(&meta_json);
        combined.push_str(",\"snapshot\":");
        combined.push_str(snap_raw);
        combined.push('}');
        return combined;
    }
    meta_json
}

pub(super) fn render_library_html(
    ws: &Workspace,
    active_thread: &ThreadData,
    opts: &LibraryViewOpts<'_>,
    boot: &LibraryBootMeta,
    snapshot: &LibraryWorkspaceSnapshot,
    snapshot_json_escaped: Option<&str>,
    chrome: PageChrome<'_>,
) -> String {
    let mode = chrome.mode;
    let csrf_esc = escape_html(chrome.csrf_token);
    let t_slug_esc = escape_html(&active_thread.slug);
    let n_sources = snapshot.sources.len();
    let n_spools = snapshot.spools.len();
    let n_pending: usize = snapshot
        .sources
        .iter()
        .flat_map(|s| s.excerpts.iter())
        .filter(|e| e.effective_status != "verified")
        .count();

    let tab = boot.initial_tab.as_str();
    let tab_cls = |k: &str| if tab == k { " is-active" } else { "" };
    let tab_sel = |k: &str| if tab == k { "true" } else { "false" };

    let add_btn = if mode.is_read_only() {
        String::new()
    } else {
        r#"<button type="button" class="ctrl-sm primary" id="lib-add-source-btn" data-lib-add-open="1">+ Add source</button>"#.to_string()
    };
    let search_q_val = escape_html(opts.search_query.unwrap_or(""));
    let ssr_fallback =
        render_ssr_initial_content(ws, boot, snapshot, boot.initial_detail.as_ref(), mode);
    let dialogs = render_ssr_dialogs(mode, &csrf_esc, &t_slug_esc);
    let boot_json = build_boot_json_with_optional_snapshot(boot, snapshot_json_escaped);
    let external_snapshot_script = if mode.is_static_export() && snapshot_json_escaped.is_none() {
        "\n<script src=\"/assets/library-snapshot.js\" defer></script>"
    } else {
        ""
    };

    let page_title = if let Some(sid) = boot.selected_source.as_deref() {
        if let Some(ex) = boot.selected_excerpt.as_deref()
            && let Some(doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex))
        {
            format!("{} \u{00b7} Library", doc.frontmatter.title)
        } else if let Some(src) = ws.library.index.sources.get(sid) {
            format!("{} \u{00b7} Library", src.citation)
        } else {
            "Library".to_string()
        }
    } else {
        "Library".to_string()
    };

    let body_inner = format!(
        r#"<div class="lib-app" id="lib-app" data-lib-root="1" data-read-only="{ro}" data-static-export="{se}">
  <div class="lib-header" id="lib-header">
    <div class="lib-header-left">
      <div class="ms-seg" id="lib-mode-tabs" role="tablist" aria-label="Library views">
        <button type="button" role="tab" aria-selected="{s_sel}" class="{s_cls}" data-lib-tab="sources" title="Sources (1)">Sources <span class="lib-cnt" id="lib-cnt-sources">{n_sources}</span></button>
        <button type="button" role="tab" aria-selected="{r_sel}" class="{r_cls}" data-lib-tab="reader" title="Excerpts (2)">Excerpts</button>
        <button type="button" role="tab" aria-selected="{v_sel}" class="{v_cls}" data-lib-tab="verify" title="Verify (3)">Verify <span class="lib-cnt" id="lib-cnt-verify">{n_pending}</span><span id="lib-verify-dot"></span></button>
        <button type="button" role="tab" aria-selected="{p_sel}" class="{p_cls}" data-lib-tab="spools" title="Spools (4)">Spools <span class="lib-cnt" id="lib-cnt-spools">{n_spools}</span></button>
      </div>
      <div id="lib-from-crumb"></div>
      <div id="lib-delta-host"></div>
    </div>
    <div class="lib-header-right">
      <div id="lib-reader-layout-host"></div>
      <div class="lib-search-wrap" id="lib-search-wrap">
        <input type="text" class="ctrl-sm" id="lib-search-input" value="{search_q_val}" placeholder="Search sources, excerpts, text…" aria-label="Search library" autocomplete="off" />
        <span class="lib-s-tail" id="lib-search-tail"><span class="lib-kbd" aria-hidden="true">/</span></span>
        <button type="button" class="lib-s-clear" id="lib-search-clear" hidden title="Clear search" aria-label="Clear search">&times;</button>
        <div class="lib-search-popover" id="lib-search-popover" hidden></div>
      </div>
      <div class="lib-pop-anchor" id="lib-issues-anchor">
        <button type="button" class="ctrl-sm" id="lib-issues-btn" aria-expanded="false" hidden>File issues</button>
        <div class="lib-issues-popover" id="lib-issues-popover" hidden></div>
      </div>
      <button type="button" class="ctrl-sm ghost" id="lib-shortcuts-btn" title="Keyboard shortcuts (?)" aria-label="Keyboard shortcuts">?</button>
      {add_btn}
    </div>
  </div>
  <div class="lib-workspace-outer" id="lib-workspace-outer">
    <main class="lib-workspace" id="lib-workspace">{ssr_fallback}</main>
  </div>
</div>
{dialogs}
<script type="application/json" id="autocrank-library-data">{boot_json}</script>{external_snapshot_script}
<script src="/assets/js/library.js" defer></script>
<script src="/assets/js/library-spools.js" defer></script>
<script src="/assets/js/library-reader.js" defer></script>"#,
        ro = if mode.is_read_only() { "1" } else { "0" },
        se = if mode.is_static_export() { "1" } else { "0" },
        s_sel = tab_sel("sources"),
        r_sel = tab_sel("reader"),
        v_sel = tab_sel("verify"),
        p_sel = tab_sel("spools"),
        s_cls = tab_cls("sources"),
        r_cls = tab_cls("reader"),
        v_cls = tab_cls("verify"),
        p_cls = tab_cls("spools"),
    );

    page_shell(
        ws,
        active_thread,
        "library",
        &page_title,
        chrome,
        &body_inner,
    )
}

#[cfg(test)]
mod tests {
    use super::truncate_ssr_html_top_level;

    #[test]
    fn ssr_html_truncation_respects_nesting_and_void_tags() {
        let html = "<p>Intro<br>line</p><hr><blockquote><p>Inside one</p><p>Inside two that overflows</p></blockquote>";
        let cut = truncate_ssr_html_top_level(html, 60);
        assert_eq!(cut, "<p>Intro<br>line</p><hr>");

        let list = "<p>Start</p><ul><li><p>Item 1</p></li><li><p>Item 2 overflow</p></li></ul>";
        assert_eq!(truncate_ssr_html_top_level(list, 48), "<p>Start</p>");
    }
}
