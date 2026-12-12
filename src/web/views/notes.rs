use super::shell::{PageChrome, page_shell, render_left_rail};
use crate::drivers::{DriversFile, runnable_drivers};
use crate::manuscript::{
    ManuscriptVerdict, load_manuscript_receipt, run_manuscript_prechecks_in_thread,
};
use crate::markdown::{escape_html, render_markdown_in_workspace};
use crate::merkle::{WorkspaceEvaluation, sha256_file};
use crate::workspace::{ThreadData, Workspace};

/// Note / Scratch editor inside the exact same 16:9 left-rail shell.
#[expect(
    clippy::too_many_arguments,
    reason = "notes workbench SSR renderer; consolidate into view context struct later"
)]
#[expect(
    clippy::too_many_lines,
    reason = "legacy view monolith; shrinks once inline JS moves to assets/js in P2-21"
)]
pub fn render_notes_workbench(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    drivers: &DriversFile,
    selected_file: Option<&str>,
    flash: Option<&str>,
    flash_err: Option<&str>,
    active_job: Option<&str>,
    chrome: PageChrome<'_>,
) -> String {
    let mode = chrome.mode;
    let csrf_token = chrome.csrf_token;
    let active_note = selected_file
        .and_then(|f| td.notes.iter().find(|n| n.slug == f))
        .or_else(|| td.notes.first());
    let active_slug = active_note.map(|n| n.slug.as_str());
    let left_rail = render_left_rail(
        ws,
        td,
        ws_eval,
        None,
        active_slug,
        "all",
        false,
        mode,
        csrf_token,
    );
    let slug = escape_html(&td.slug);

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

    let note_refresh_href = match active_slug {
        Some(f) => format!(
            "/t/{slug}/notes?file={}",
            crate::web::state::percent_encode_query(f)
        ),
        None => format!("/t/{slug}/notes"),
    };
    let job_stream_html = active_job
        .map(|jid| {
            let stream_url_js = crate::web::state::json_for_script(&format!(
                "/api/jobs/{}/stream",
                crate::web::state::percent_encode_query(jid)
            ));
            format!(
                r#"<div class="rail-block">
  <div class="rr-head-row">
    <h2>Live job output</h2>
    <span style="display:inline-flex;align-items:center;gap:8px">
      <span id="note-job-status" class="small muted">Running…</span>
      <a id="note-job-refresh" class="btn ctrl-sm" href="{refresh_href}" hidden>Refresh</a>
    </span>
  </div>
  <pre id="note-job-log" class="log-out" style="max-height:220px;border:1px solid var(--border);border-radius:4px">Streaming...</pre>
  <script>
    (function () {{
      var pre = document.getElementById("note-job-log");
      var st = document.getElementById("note-job-status");
      var refBtn = document.getElementById("note-job-refresh");
      var firstMsg = true;
      var es = new EventSource({stream_url_js});
      es.onmessage = function (e) {{
        if (firstMsg) {{ pre.textContent = ""; firstMsg = false; }}
        pre.textContent += e.data + "\n";
        pre.scrollTop = pre.scrollHeight;
        if (e.data.indexOf("[done]") === 0) {{
          if (st) st.textContent = "Finished";
          if (refBtn) refBtn.hidden = false;
          es.close();
        }} else if (e.data.indexOf("[error]") === 0) {{
          if (st) st.textContent = "Failed";
          if (refBtn) refBtn.hidden = false;
          es.close();
        }}
      }};
      es.onerror = function () {{
        es.close();
        if (firstMsg) pre.textContent = "Stream unavailable or expired.\n";
        if (st && st.textContent === "Running…") st.textContent = "Stream closed";
        if (refBtn) refBtn.hidden = false;
      }};
    }})();
  </script>
</div>"#,
                refresh_href = escape_html(&note_refresh_href),
            )
        })
        .unwrap_or_default();

    let (title_str, center_main) = if let Some(note) = active_note {
        let f_esc = escape_html(&note.slug);
        let raw_sha = crate::merkle::sha256_bytes(note.raw_text.as_bytes());
        if note.is_manuscript() {
            let is_typ = note.is_typ();
            let compile_label = if is_typ {
                "Compile Typst"
            } else {
                "Compile TeX"
            };
            let save_label = if is_typ { "Save .typ" } else { "Save .tex" };
            let iframe_title = if is_typ {
                "Typst PDF preview"
            } else {
                "LaTeX PDF preview"
            };
            let pdf_rel = format!(
                "notes/{}",
                std::path::Path::new(&note.slug)
                    .with_extension("pdf")
                    .to_string_lossy()
            );
            let pdf_esc = escape_html(&pdf_rel);
            let compile_btn = if mode.is_read_only() {
                String::new()
            } else {
                let src_rel = format!("notes/{}", note.slug);
                let vals_json = serde_json::to_string(&serde_json::json!({ "source": src_rel }))
                    .unwrap_or_default();
                let vals_esc = escape_html(&vals_json);
                format!(
                    r##"<button type="button" hx-post="/t/{slug}/compile-pdf" hx-vals="{vals_esc}" hx-target="#note-pdf-msg">{compile_label}</button>"##
                )
            };
            let editor_col = if mode.is_read_only() {
                format!(
                    r#"<div class="ws-editor-col"><pre class="log-out">{}</pre></div>"#,
                    escape_html(&note.raw_text)
                )
            } else {
                format!(
                    r#"<form method="post" action="/t/{slug}/notes/save" class="ws-editor-col">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="file" value="{f_esc}" />
  <input type="hidden" name="expected_sha256" value="{raw_sha}" />
  <div class="col-bar">
    <span><code>notes/{f_esc}</code></span>
    <div style="display:flex;gap:6px">{compile_btn}<button type="submit" class="primary">{save_label}</button></div>
  </div>
  <textarea name="raw_text" class="code-ed" spellcheck="false">{raw}</textarea>
</form>"#,
                    csrf = escape_html(csrf_token),
                    raw = escape_html(&note.raw_text)
                )
            };
            let pdf_exists = td.dir.join(&pdf_rel).is_file();
            let pdf_view = if pdf_exists {
                format!(
                    r#"<iframe class="pdf-frame" style="flex:1;height:100%" src="/t/{slug}/pdf/{pdf_esc}#navpanes=0&amp;pagemode=none" title="{iframe_title}"></iframe>"#
                )
            } else {
                format!(
                    r#"<div style="flex:1;display:flex;align-items:center;justify-content:center;padding:32px;background:var(--bg)">
  <div style="max-width:420px;text-align:center">
    <div style="font-weight:600;margin-bottom:6px">No compiled PDF yet</div>
    <div class="small muted">Click <strong>{compile_label}</strong> to build <code>{pdf_esc}</code> (requires <code>pdflatex</code> or <code>typst</code> in PATH, e.g. inside <code>nix develop</code>).</div>
  </div>
</div>"#
                )
            };
            (
                note.slug.clone(),
                format!(
                    r#"<div class="split-workspace">
  {editor_col}
  <div style="display:flex;flex-direction:column;min-width:0">
    <div class="col-bar"><span>PDF preview</span><span id="note-pdf-msg" class="small"></span></div>
    {pdf_view}
  </div>
</div>"#
                ),
            )
        } else {
            let rendered = render_markdown_in_workspace(&note.raw_text, ws, &td.slug);
            let body = if mode.is_read_only() {
                format!(
                    r#"<div id="split-ws" class="split-workspace" data-view-mode="preview" data-readonly="1">
  <div class="ws-preview-col"><div class="prose">{rendered}</div></div>
</div>"#
                )
            } else {
                format!(
                    r##"<form method="post" action="/t/{slug}/notes/save" id="split-ws" class="split-workspace" data-view-mode="split" data-keep-editor="1">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="file" value="{f_esc}" />
  <input type="hidden" name="expected_sha256" value="{raw_sha}" />
  <div class="ws-editor-col">
    <div class="col-bar"><span><code>notes/{f_esc}</code></span><button type="submit" class="primary">Save</button></div>
    <textarea name="raw_text" class="code-ed" spellcheck="false"
      hx-post="/t/{slug}/api/preview-md"
      hx-trigger="keyup changed delay:250ms"
      hx-target="#note-preview-body"
      hx-swap="innerHTML">{raw}</textarea>
  </div>
  <div class="ws-preview-col"><div id="note-preview-body" class="prose">{rendered}</div></div>
</form>"##,
                    csrf = escape_html(csrf_token),
                    raw = escape_html(&note.raw_text),
                )
            };
            (note.slug.clone(), body)
        }
    } else {
        (
            "Notes".to_string(),
            r#"<div style="padding:28px" class="muted">No notes in this thread yet.</div>"#
                .to_string(),
        )
    };

    let manuscript_block = if let Some(note) = active_note.filter(|n| n.is_manuscript()) {
        let rel_path = format!("notes/{}", note.slug);
        let cur_hash = sha256_file(&td.dir.join(&rel_path));
        let pre = run_manuscript_prechecks_in_thread(&note.raw_text, Some(td));
        let mut status_html = String::new();
        if pre.has_blockers() {
            let blist: String = pre
                .blockers
                .iter()
                .map(|b| {
                    format!(
                        "<li><code>{}</code>: {}</li>",
                        escape_html(&b.code),
                        escape_html(&b.message)
                    )
                })
                .collect();
            status_html.push_str(&format!(
                r#"<div class="alert inline error" style="margin-bottom:8px"><strong>Pre-check blockers:</strong><ul style="margin:4px 0 0 16px;padding:0">{blist}</ul></div>"#
            ));
        } else if !pre.warnings.is_empty() {
            let wlist: String = pre
                .warnings
                .iter()
                .map(|w| format!("<li>{}</li>", escape_html(&w.message)))
                .collect();
            status_html.push_str(&format!(
                r#"<div class="alert inline warning" style="margin-bottom:8px"><strong>Pre-check warnings:</strong><ul style="margin:4px 0 0 16px;padding:0">{wlist}</ul></div>"#
            ));
        }

        if let Some(rec) = load_manuscript_receipt(&ws.root, &td.slug, &rel_path) {
            let fresh = cur_hash
                .as_deref()
                .is_some_and(|h| !h.is_empty() && rec.file_hash == h);
            let bcls = if !fresh {
                "warning"
            } else {
                match rec.verdict {
                    ManuscriptVerdict::Pass => "success",
                    ManuscriptVerdict::NeedsRevision => "warning",
                    ManuscriptVerdict::Fail => "error",
                }
            };
            let lbl = if fresh {
                rec.verdict.to_string()
            } else {
                format!("Stale ({})", rec.verdict)
            };
            status_html.push_str(&format!(
                r#"<div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:6px">
  <span class="badge {bcls}">{lbl}</span>
  <span class="small muted">{rev}</span>
</div>"#,
                rev = escape_html(&rec.reviewer)
            ));
            if !rec.must_fix.is_empty() {
                let items: String = rec
                    .must_fix
                    .iter()
                    .map(|m| format!("<li>{}</li>", escape_html(m)))
                    .collect();
                status_html.push_str(&format!(
                    r#"<div class="small" style="color:var(--error);margin-bottom:6px"><strong>Must fix ({})</strong><ul style="margin:3px 0 0 16px;padding:0">{items}</ul></div>"#,
                    rec.must_fix.len()
                ));
            }
            if !rec.ignorable.is_empty() {
                let items: String = rec
                    .ignorable
                    .iter()
                    .map(|m| format!("<li>{}</li>", escape_html(m)))
                    .collect();
                status_html.push_str(&format!(
                    r#"<details style="margin-bottom:6px"><summary class="small muted" style="cursor:pointer">Ignorable notes ({})</summary><ul class="small muted" style="margin:4px 0 0 16px;padding:0">{items}</ul></details>"#,
                    rec.ignorable.len()
                ));
            }
        } else {
            status_html.push_str(r#"<div class="small muted" style="margin-bottom:8px">No whole-manuscript seam audit yet.</div>"#);
        }

        let verify_form = if mode.is_read_only() {
            String::new()
        } else {
            let runnable = runnable_drivers(drivers);
            if runnable.is_empty() {
                format!(
                    r#"<div class="small muted" style="margin-top:8px">No runnable CLI or API driver detected. Run <code>autocrank manuscript verify {slug} notes/{f} --driver &lt;driver&gt;</code> or check <code>autocrank doctor</code>.</div>"#,
                    f = escape_html(&note.slug),
                )
            } else {
                let eff = crate::settings::load_effective_settings(ws);
                let default_ref = eff.default_referee_driver.as_deref().unwrap_or("");
                let opts: String = runnable
                    .iter()
                    .map(|(name, _)| {
                        let sel = if *name == default_ref {
                            " selected"
                        } else {
                            ""
                        };
                        format!(
                            r#"<option value="{n}"{sel}>{n}</option>"#,
                            n = escape_html(name)
                        )
                    })
                    .collect();
                format!(
                    r#"<form method="post" action="/t/{slug}/manuscript/verify" style="display:flex;gap:6px;margin-top:8px">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="file" value="{f}" />
  <select name="driver" style="flex:1;min-width:0">{opts}</select>
  <button type="submit" class="primary">Verify seams</button>
</form>"#,
                    csrf = escape_html(csrf_token),
                    f = escape_html(&note.slug),
                )
            }
        };

        format!(
            r#"<div class="rail-block">
  <h2>Manuscript seam audit</h2>
  <div class="small muted" style="margin-bottom:8px">Standalone whole-document check (no claim-card side context).</div>
  {status_html}
  {verify_form}
</div>"#
        )
    } else {
        String::new()
    };

    let promote_block = if mode.is_read_only() {
        String::new()
    } else {
        let active_note_slug = active_note.map(|n| n.slug.as_str()).unwrap_or("");
        format!(
            r#"<div class="rail-block">
  <h2>Promote to card</h2>
  <form id="note-promote-form" method="post" action="/t/{slug}/cards/new" class="form-stack" data-no-dirty="1">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="hidden" name="seed_body" id="note-promote-seed" value="" />
    <input type="hidden" name="source_note" value="{note_slug}" />
    <select name="kind" aria-label="Card kind">
      <option value="claim">Claim (theorem / lemma)</option>
      <option value="definition">Definition (setup / construction)</option>
      <option value="example">Example (worked case / script)</option>
      <option value="dead_end">Dead end (failed approach / obstruction)</option>
    </select>
    <input type="text" name="title" placeholder="Card title..." required />
    <div id="note-promote-hint" class="small muted" style="display:flex;align-items:center;justify-content:space-between;gap:6px">
      <span id="note-promote-label" class="truncate" style="min-width:0">Highlight text in editor to seed card body.</span>
      <button type="button" id="note-promote-clear" class="ctrl-sm" style="flex:0 0 auto" hidden>Clear</button>
    </div>
    <button type="submit" class="primary">Create card</button>
  </form>
  <script>
  (function () {{
    var form = document.getElementById("note-promote-form");
    var seedEl = document.getElementById("note-promote-seed");
    var lbl = document.getElementById("note-promote-label");
    var clr = document.getElementById("note-promote-clear");
    if (!form || !seedEl || !lbl) return;
    var editor = document.querySelector('.split-workspace textarea[name="raw_text"]');
    var defaultText = editor ? "Highlight text in editor to seed card body." : "Creates a new blank card in this thread.";
    lbl.textContent = defaultText;
    function setCaptured(text) {{
      seedEl.value = text;
      if (text) {{
        var lines = text.split(/\r?\n/).length;
        lbl.textContent = "Seeding " + lines + (lines === 1 ? " line" : " lines") + " (" + text.length + " chars)";
        lbl.title = text.slice(0, 240);
        if (clr) clr.hidden = false;
      }} else {{
        lbl.textContent = defaultText;
        lbl.title = "";
        if (clr) clr.hidden = true;
      }}
    }}
    if (editor) {{
      function captureFromEditor() {{
        var s = editor.selectionStart;
        var e = editor.selectionEnd;
        if (typeof s === "number" && typeof e === "number" && e > s) {{
          var picked = editor.value.slice(s, e).trim();
          if (picked.length > 0) setCaptured(picked);
        }}
      }}
      editor.addEventListener("select", captureFromEditor);
      editor.addEventListener("mouseup", captureFromEditor);
      editor.addEventListener("keyup", captureFromEditor);
    }}
    if (clr) {{
      clr.addEventListener("click", function () {{ setCaptured(""); }});
    }}
    form.addEventListener("submit", function (ev) {{
      if (window.AUTOCRANK_DIRTY) {{
        if (!confirm("You have unsaved edits in this note. Creating a card will navigate away and discard unsaved note edits. Continue?")) {{
          ev.preventDefault();
          ev.stopImmediatePropagation();
        }}
      }}
    }}, true);
  }})();
  </script>
</div>"#,
            csrf = escape_html(csrf_token),
            note_slug = escape_html(active_note_slug),
        )
    };

    let note_view_toggle = if active_note.is_some_and(|n| !n.is_manuscript())
        && !mode.is_read_only()
    {
        r#"<div style="display:flex;align-items:center;gap:8px;flex-wrap:wrap">
  <div class="seg" role="group" aria-label="Editor view mode">
    <button type="button" data-mode-btn="split" class="active" onclick="setViewMode('split')">Split</button>
    <button type="button" data-mode-btn="preview" onclick="setViewMode('preview')">Preview</button>
    <button type="button" data-mode-btn="edit" onclick="setViewMode('edit')">Edit</button>
  </div>
</div>"#
    } else {
        ""
    };

    let body_inner = format!(
        r#"<div class="shell-3col">
  {left_rail}
  <div class="sash" data-sash="left" role="separator" aria-orientation="vertical" aria-label="Resize cards sidebar" title="Drag to resize · <120px to collapse · double-click to reset ([)"><span class="sash-tip"></span></div>
  <section class="center-pane">
    <div class="center-head">
      <div class="center-head-row">
        <h1>{title_esc}</h1>
        {note_view_toggle}
      </div>
      <div class="center-meta-strip">
        <span class="c-kind">NOTE</span>
        <span class="meta-sep">|</span>
        <span class="small muted">Outside Merkle state machine</span>
      </div>
    </div>
    <div id="sync-banner" class="sync-banner">
      <span>Workspace changed on disk while editing.</span>
      <button type="button" onclick="reloadPreservingScroll()">Reload</button>
    </div>
    {flash_html}
    <div class="center-body">{center_main}</div>
  </section>
  <div class="sash right-sash" data-sash="right" role="separator" aria-orientation="vertical" aria-label="Resize notes sidebar" title="Drag to resize · <120px to collapse · double-click to reset (])"><span class="sash-tip"></span></div>
  <aside class="right-rail rr-pad">
    {job_stream_html}
    {manuscript_block}
    {promote_block}
    <div class="rail-block">
      <h2>About notes</h2>
      <div class="small muted">Use <code>notes/*.md</code> for scratch thoughts and reading summaries, or <code>notes/*.tex</code> for full LaTeX proofs linked via <code>proof_file</code>.</div>
    </div>
  </aside>
</div>"#,
        title_esc = escape_html(&title_str)
    );

    page_shell(
        ws,
        td,
        "workbench",
        &format!("{} — {}", title_str, td.slug),
        chrome,
        &body_inner,
    )
}
