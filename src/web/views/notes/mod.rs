mod crystallize_modal;
mod side_bench;

use super::shell::{AccessMode, PageChrome, page_shell};
use crate::crystallize::{
    CrystallizeOpts, TrailStatus, load_staged_plan, parse_trail_meta, preview_plan,
};
use crate::drivers::{DriversFile, runnable_drivers};
use crate::manuscript::{
    ManuscriptVerdict, load_manuscript_receipt, run_manuscript_prechecks_for_path,
};
use crate::markdown::{
    NoteRenderMode, NoteRenderOpts, escape_html, render_note_markdown_with_opts,
};
use crate::merkle::{WorkspaceEvaluation, sha256_bytes, sha256_file};
use crate::model::NoteDoc;
use crate::web::types::{
    LabStagedBanner, LabTouchpointKind, json_for_script, percent_encode_query,
};
use crate::web::urls;
use crate::workspace::{ThreadData, Workspace};
use crate::workspace_ops::extract_open_questions_from_markdown;
use crystallize_modal::render_lab_modals;
use side_bench::{
    SideBenchCtx, collect_lab_assets, collect_lab_scripts, collect_lab_touchpoints,
    render_side_bench,
};
pub(crate) use side_bench::{
    collect_lab_assets_public, collect_lab_scripts_public, collect_runnable_scripts_set,
    render_lab_touchpoints_fragment,
};

pub struct NotesViewReq<'a> {
    pub ws: &'a Workspace,
    pub td: &'a ThreadData,
    pub ws_eval: &'a WorkspaceEvaluation,
    pub drivers: &'a DriversFile,
    pub selected_file: Option<&'a str>,
    pub flash: Option<&'a str>,
    pub flash_err: Option<&'a str>,
    pub active_job: Option<&'a str>,
    pub chrome: PageChrome<'a>,
}

struct TrailRow {
    slug: String,
    title: String,
    status: TrailStatus,
    open_q: usize,
    is_scratch: bool,
    is_explore: bool,
}

fn is_explore_note(slug: &str) -> bool {
    slug.starts_with("explore-")
        && std::path::Path::new(slug)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
}

fn classify_notes(
    td: &ThreadData,
    mode: AccessMode,
) -> (Vec<TrailRow>, Vec<TrailRow>, Vec<&NoteDoc>) {
    let mut active_trails = Vec::new();
    let mut folded_trails = Vec::new();
    let mut other_notes = Vec::new();
    for n in &td.notes {
        if mode.static_omits_notes() && !n.is_manuscript() {
            continue;
        }
        if n.slug == "scratch.md" {
            active_trails.push(TrailRow {
                slug: n.slug.clone(),
                title: "Scratchpad".to_string(),
                status: TrailStatus::Active,
                open_q: extract_open_questions_from_markdown(&n.raw_text).len(),
                is_scratch: true,
                is_explore: false,
            });
        } else if is_explore_note(&n.slug) {
            let meta = parse_trail_meta(&n.slug, &n.raw_text);
            let row = TrailRow {
                slug: n.slug.clone(),
                title: meta.title,
                status: meta.status,
                open_q: extract_open_questions_from_markdown(&n.raw_text).len(),
                is_scratch: false,
                is_explore: true,
            };
            if row.status == TrailStatus::Active {
                active_trails.push(row);
            } else {
                folded_trails.push(row);
            }
        } else {
            other_notes.push(n);
        }
    }
    active_trails.sort_by(|a, b| b.is_scratch.cmp(&a.is_scratch).then(a.slug.cmp(&b.slug)));
    folded_trails.sort_by(|a, b| a.slug.cmp(&b.slug));
    (active_trails, folded_trails, other_notes)
}

fn render_trail_rail_item(thread: &str, row: &TrailRow, active_slug: Option<&str>) -> String {
    let act = if active_slug == Some(row.slug.as_str()) {
        " active"
    } else {
        ""
    };
    let href = escape_html(&urls::thread_notes_url(thread, Some(&row.slug)));
    let q_badge = if row.open_q > 0 {
        format!(
            r#"<span class="lab-q-count mono small" title="{} open question(s)">?{}</span>"#,
            row.open_q, row.open_q
        )
    } else {
        String::new()
    };
    let st_tag = if row.status != TrailStatus::Active {
        format!(
            r#"<span class="small muted">{}</span>"#,
            row.status.as_str()
        )
    } else {
        String::new()
    };
    let sub = if row.is_scratch {
        r#"<div class="lab-rail-sub small muted truncate">Quick thoughts &amp; sketches</div>"#
            .to_string()
    } else if row.is_explore && row.title != row.slug {
        format!(
            r#"<div class="lab-rail-sub mono small muted truncate">{}</div>"#,
            escape_html(&row.slug)
        )
    } else {
        String::new()
    };
    let search_key = escape_html(&format!("{} {}", row.title, row.slug).to_ascii_lowercase());
    format!(
        r#"<a href="{href}" class="rail-item lab-rail-item{act}" data-rail-search="{search_key}">
  <div class="lab-rail-row">
    <span class="rail-item-title truncate">{title}</span>
    <span class="lab-rail-badges">{q_badge}{st_tag}</span>
  </div>{sub}
</a>"#,
        title = escape_html(&row.title),
    )
}

fn render_lab_left_rail(
    td: &ThreadData,
    active_slug: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> (String, String) {
    let (active_trails, folded_trails, other_notes) = classify_notes(td, mode);
    let mut inbox_html = String::new();
    let mut trails_html = String::new();
    let mut active_trail_cnt = 0usize;
    for r in &active_trails {
        let item_html = render_trail_rail_item(&td.slug, r, active_slug);
        if r.is_scratch {
            inbox_html.push_str(&item_html);
        } else {
            active_trail_cnt += 1;
            trails_html.push_str(&item_html);
        }
    }
    if trails_html.is_empty() {
        trails_html.push_str(
            r#"<div class="small muted" style="padding:4px 6px">No active trails yet.</div>"#,
        );
    }
    let folded_html = if folded_trails.is_empty() {
        String::new()
    } else {
        let mut inner = String::new();
        for r in &folded_trails {
            inner.push_str(&render_trail_rail_item(&td.slug, r, active_slug));
        }
        format!(
            r#"<details class="lab-folded-trails" data-rail-group="archived">
  <summary class="small muted">Completed / Pruned ({})</summary>
  <div class="rail-list">{inner}</div>
</details>"#,
            folded_trails.len()
        )
    };

    let mut docs_html = String::new();
    let mut drafts_html = String::new();
    let mut docs_cnt = 0usize;
    let mut drafts_cnt = 0usize;
    for n in &other_notes {
        let act = if active_slug == Some(n.slug.as_str()) {
            " active"
        } else {
            ""
        };
        let href = escape_html(&urls::thread_notes_url(&td.slug, Some(&n.slug)));
        let search_key = escape_html(&n.slug.to_ascii_lowercase());
        if n.is_manuscript() {
            let ext = if n.is_typ() { "typ" } else { "tex" };
            drafts_cnt += 1;
            drafts_html.push_str(&format!(
                r#"<a href="{href}" class="rail-item lab-rail-item{act}" data-rail-search="{search_key}">
  <div class="lab-rail-row">
    <span class="rail-item-title truncate">{f}</span>
    <span class="mono small muted">{ext}</span>
  </div>
</a>"#,
                f = escape_html(&n.slug),
            ));
        } else {
            docs_cnt += 1;
            docs_html.push_str(&format!(
                r#"<a href="{href}" class="rail-item lab-rail-item{act}" data-rail-search="{search_key}">
  <div class="lab-rail-row">
    <span class="rail-item-title truncate">{f}</span>
  </div>
</a>"#,
                f = escape_html(&n.slug),
            ));
        }
    }
    let docs_group = if docs_cnt > 0 {
        let open = if other_notes
            .iter()
            .any(|n| !n.is_manuscript() && active_slug == Some(n.slug.as_str()))
        {
            " open"
        } else {
            ""
        };
        format!(
            r#"<details class="lab-folded-trails" data-rail-group="docs"{open}>
  <summary class="small muted">Thread docs ({docs_cnt})</summary>
  <div class="rail-list">{docs_html}</div>
</details>"#
        )
    } else {
        String::new()
    };
    let drafts_group = if drafts_cnt > 0 {
        let open = if other_notes
            .iter()
            .any(|n| n.is_manuscript() && active_slug == Some(n.slug.as_str()))
        {
            " open"
        } else {
            ""
        };
        format!(
            r#"<details class="lab-folded-trails" data-rail-group="drafts"{open}>
  <summary class="small muted">Drafts ({drafts_cnt})</summary>
  <div class="rail-list">{drafts_html}</div>
</details>"#
        )
    } else {
        String::new()
    };

    let slug_esc = escape_html(&td.slug);
    let new_note_form = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<form method="post" action="/t/{slug_esc}/notes/new" class="quick-add lab-quick-new" data-no-dirty="1">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="text" name="name" aria-label="New note file name" placeholder="New file (.md, .tex, .typ)..." required />
  <button type="submit" title="Create file">+</button>
</form>"#,
            csrf = escape_html(csrf_token)
        )
    };
    let new_trail_btn = if mode.is_read_only() {
        String::new()
    } else {
        r#"<button type="button" class="lab-mini-btn" data-lab-open-spawn="1" title="Start a new exploration trail">+ Trail</button>"#.to_string()
    };
    let inbox_block = if inbox_html.is_empty() {
        String::new()
    } else {
        format!(
            r#"<div class="rail-section lab-rail-inbox">
    <div class="rail-head"><span>Inbox</span></div>
    <div class="rail-list">{inbox_html}</div>
  </div>"#
        )
    };

    let rail = format!(
        r#"<aside class="left-rail lab-left-rail">
  <div class="lab-rail-top">
    <input type="search" id="lab-rail-filter" class="lab-rail-filter" placeholder="Filter notes..." aria-label="Filter notes" />
    {new_trail_btn}
  </div>
  <div class="lab-rail-scroll">
    {inbox_block}
    <div class="rail-section">
      <div class="rail-head"><span>Active trails ({active_trail_cnt})</span></div>
      <div class="rail-list">{trails_html}</div>
      {folded_html}
    </div>
    <div class="rail-section" style="border-bottom:0">
      {docs_group}
      {drafts_group}
      {new_note_form}
    </div>
  </div>
</aside>"#,
    );

    let active_label = active_slug.unwrap_or("notes");
    let pop = format!(
        r#"<details class="lab-rail-pop">
  <summary class="lab-pop-btn" aria-label="Switch note"><span class="truncate">{lbl}</span><span aria-hidden="true">&#9662;</span></summary>
  <div class="lab-pop-menu">
    <div class="lab-group-lbl">Inbox &amp; Trails</div>
    {inbox_html}{trails_html}{folded_html}
    {docs_group}{drafts_group}
  </div>
</details>"#,
        lbl = escape_html(active_label),
    );
    (rail, pop)
}

fn render_manuscript_note_main(
    ws: &Workspace,
    td: &ThreadData,
    note: &NoteDoc,
    slug: &str,
    mode: AccessMode,
    csrf_token: &str,
) -> (String, String) {
    let f_esc = escape_html(&note.slug);
    let raw_sha = sha256_bytes(note.raw_text.as_bytes());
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
        let src_rel = escape_html(&format!("notes/{}", note.slug));
        format!(
            r##"<button type="button" data-compile-pdf-url="/t/{slug}/compile-pdf" data-compile-pdf-source="{src_rel}" data-compile-pdf-btn="1" data-compile-warn-dirty="1">{compile_label}</button>"##
        )
    };
    let has_conv_macros = !mode.is_read_only()
        && ws
            .effective_conventions(&td.slug)
            .into_iter()
            .any(|(k, (cv, _, _))| {
                if is_typ {
                    cv.effective_typst_macro(&k).is_some()
                } else {
                    cv.effective_tex_macro(&k).is_some()
                }
            });
    let macros_btn = if has_conv_macros {
        let hint = if is_typ {
            r##"Insert #import "_autocrank_macros.typ": * (refreshed from conventions.toml on compile)"##
        } else {
            r#"Insert \input{_autocrank_macros} (refreshed from conventions.toml on compile)"#
        };
        format!(
            r#"<button type="button" data-lab-insert-macros="1" title="{}">Macros</button>"#,
            escape_html(hint)
        )
    } else {
        String::new()
    };
    let ed_mode = if is_typ { "typst" } else { "tex" };
    let editor_col = if mode.is_read_only() {
        format!(
            r#"<div class="ws-editor-col"><pre class="log-out">{}</pre></div>"#,
            escape_html(&note.raw_text)
        )
    } else {
        format!(
            r#"<form method="post" action="/t/{slug}/notes/save" class="ws-editor-col" data-save-form="1" data-dirty-scope="notes">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="file" value="{f_esc}" />
  <input type="hidden" id="lab-expected-sha" name="expected_sha256" value="{raw_sha}" />
  <div class="col-bar">
    <span><code>notes/{f_esc}</code></span>
    <div style="display:flex;gap:6px">{macros_btn}{compile_btn}<button type="submit" class="primary">{save_label}</button></div>
  </div>
  <textarea name="raw_text" id="lab-editor" class="code-ed" data-editor-mode="{ed_mode}" spellcheck="false">{raw}</textarea>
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
            r#"<div class="note-pdf-empty" style="flex:1;display:flex;align-items:center;justify-content:center;padding:32px;background:var(--bg)">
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
  <div id="note-pdf-wrap" data-pdf-title="{iframe_title}" style="display:flex;flex-direction:column;min-width:0">
    <div class="col-bar"><span>PDF preview</span><span id="note-pdf-msg" class="small"></span></div>
    {pdf_view}
  </div>
</div>"#
        ),
    )
}

struct MarkdownMainCtx<'a> {
    ws: &'a Workspace,
    td: &'a ThreadData,
    ws_eval: &'a WorkspaceEvaluation,
    note: &'a NoteDoc,
    slug: &'a str,
    mode: AccessMode,
    csrf_token: &'a str,
    runnable_scripts: &'a std::collections::BTreeSet<String>,
    triage_ref: Option<&'a str>,
}

fn render_markdown_note_main(ctx: MarkdownMainCtx<'_>) -> (String, String) {
    let MarkdownMainCtx {
        ws,
        td,
        ws_eval,
        note,
        slug,
        mode,
        csrf_token,
        runnable_scripts,
        triage_ref,
    } = ctx;
    let f_esc = escape_html(&note.slug);
    let raw_sha = sha256_bytes(note.raw_text.as_bytes());
    let render_mode = if mode.is_static_export() {
        NoteRenderMode::StaticExport
    } else if mode.is_read_only() {
        NoteRenderMode::ReadOnly
    } else {
        NoteRenderMode::LocalEdit
    };
    let rendered = render_note_markdown_with_opts(
        &note.raw_text,
        ws,
        &td.slug,
        NoteRenderOpts {
            eval: Some(ws_eval),
            mode: render_mode,
            runnable_scripts: Some(runnable_scripts),
        },
    );
    let is_scratch = note.slug == "scratch.md";
    let is_explore = is_explore_note(&note.slug);
    let trail_meta = parse_trail_meta(&note.slug, &note.raw_text);
    let title = if is_scratch {
        "Scratchpad".to_string()
    } else if is_explore {
        trail_meta.title.clone()
    } else {
        note.slug.clone()
    };
    let title_esc = escape_html(&title);

    let goal_block = if is_explore {
        let hunch_val = escape_html(trail_meta.hunch.as_deref().unwrap_or(""));
        if mode.is_read_only() {
            if hunch_val.is_empty() {
                String::new()
            } else {
                format!(r#"<div class="lab-goal-ro muted">Goal: {hunch_val}</div>"#)
            }
        } else {
            format!(
                r#"<div class="lab-goal-row">
      <label class="lab-goal-lbl" for="lab-goal-inp">Goal:</label>
      <input type="text" id="lab-goal-inp" class="lab-goal-inp" value="{hunch_val}" placeholder="What are you testing or trying to understand?" data-no-dirty="1" />
      <span id="lab-goal-saved" class="lab-goal-saved small muted"></span>
    </div>"#
            )
        }
    } else if is_scratch {
        r#"<div class="small muted">Loose ideas, quick sketches, and imported notes or plots. Turn anything promising into a trail or claim whenever it earns structure.</div>"#.to_string()
    } else {
        String::new()
    };

    let triage_link = triage_ref
        .map(|tr| {
            let clean = tr.strip_prefix("notes/").unwrap_or(tr);
            let href = escape_html(&urls::thread_notes_url(&td.slug, Some(clean)));
            format!(
                r#"<div class="lab-head-meta-row"><a class="lab-meta-link" href="{href}">Triage report ({}) &nearr;</a></div>"#,
                escape_html(clean)
            )
        })
        .unwrap_or_default();

    let quick_jot = if is_scratch && !mode.is_read_only() {
        r#"<div id="lab-quick-jot" class="lab-jot-box">
      <input type="text" id="lab-quick-jot-inp" class="lab-jot-inp" aria-label="Quick jot thought or open question" placeholder="Jot a quick thought, equation, or - [?] question (Enter to add)..." data-no-dirty="1" />
      <button type="button" id="lab-quick-jot-btn" class="lab-mini-btn primary">Add note</button>
    </div>"#
    } else {
        ""
    };

    let steer_box = if !is_scratch && !mode.is_read_only() {
        r#"<div id="lab-steer-row" class="lab-jot-box lab-steer-box">
      <span class="lab-q-mark" aria-hidden="true">?</span>
      <input type="text" id="lab-steer-inp" class="lab-jot-inp" placeholder="Ask a question or leave a steering note..." data-no-dirty="1" />
      <button type="button" id="lab-steer-btn" class="lab-mini-btn">Post</button>
    </div>"#
    } else {
        ""
    };

    let doc_prop_head = format!(
        r#"<div class="lab-doc-prop-head">
      <h1 class="lab-doc-h1">{title_esc}</h1>
      {goal_block}
      {triage_link}
    </div>
    {quick_jot}"#
    );

    let body = if mode.is_read_only() {
        format!(
            r#"<div id="split-ws" class="split-workspace" data-view-mode="preview" data-readonly="1">
  <div class="ws-preview-col"><div class="lab-doc-spine">{doc_prop_head}<div id="note-preview-body" class="prose">{rendered}</div></div></div>
</div>"#
        )
    } else {
        let raw_toml_btn = if is_explore {
            r#"<button type="button" class="lab-mini-btn" id="lab-raw-toml-btn" title="Jump to +++ trail frontmatter">Frontmatter</button>"#
        } else {
            ""
        };
        format!(
            r##"<form method="post" action="/t/{slug}/notes/save" id="split-ws" class="split-workspace" data-view-mode="preview" data-save-form="1" data-dirty-scope="notes">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="file" value="{f_esc}" />
  <input type="hidden" name="expected_sha256" id="lab-expected-sha" value="{raw_sha}" />
  <div class="ws-editor-col">
    <div class="col-bar lab-ed-bar">
      <div class="lab-ed-tools">
        <button type="button" class="lab-mini-btn" data-lab-insert="link" title="Insert [[card]] or [[source#excerpt]]">[[ Link</button>
        <button type="button" class="lab-mini-btn" data-lab-insert="spool" title="Cite mounted spool item (@mount/id) or adopt spool symbol inside $...$">@ Spool</button>
        <button type="button" class="lab-mini-btn" data-lab-insert="macro" title="Insert convention or KaTeX macro">\ Macro</button>
        <button type="button" class="lab-mini-btn" data-lab-insert="slash" title="Insert math, figure, or script block">/ Block</button>
        <button type="button" class="lab-mini-btn" data-lab-insert="math" title="Insert display math block">$$ Math</button>
        <button type="button" class="lab-mini-btn" data-lab-insert="question" title="Insert open question bullet">- [?]</button>
        <span id="lab-sel-hint" class="small muted truncate"></span>
      </div>
      <div class="lab-ed-right">
        {raw_toml_btn}
        <button type="submit" class="primary" id="lab-save-btn">Save</button>
      </div>
    </div>
    <div class="lab-ed-area-wrap" id="lab-ed-area-wrap">
      <textarea name="raw_text" id="lab-editor" class="code-ed" spellcheck="false"
        data-preview-url="/t/{slug}/api/preview-md">{raw}</textarea>
    </div>
    <div id="lab-err-bar" class="lab-err-bar" role="status" hidden>
      <span id="lab-err-loc" class="lab-err-loc mono"></span>
      <span id="lab-err-msg" class="lab-err-msg truncate"></span>
      <button type="button" id="lab-err-jump" class="lab-mini-btn">Jump</button>
    </div>
  </div>
  <div class="ws-preview-col">
    <div class="lab-doc-spine">
      {doc_prop_head}
      <div id="note-preview-body" class="prose">{rendered}</div>
      {steer_box}
    </div>
  </div>
</form>"##,
            csrf = escape_html(csrf_token),
            raw = escape_html(&note.raw_text),
        )
    };
    (title, body)
}

fn render_manuscript_audit_block(
    ws: &Workspace,
    td: &ThreadData,
    drivers: &DriversFile,
    note: &NoteDoc,
    slug: &str,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let rel_path = format!("notes/{}", note.slug);
    let cur_hash = sha256_file(&td.dir.join(&rel_path));
    let pre = run_manuscript_prechecks_for_path(&note.raw_text, &rel_path, Some(ws), Some(td));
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
    }
    if let Some(sb) = pre.seam_budget_blocker() {
        let adjust = if !mode.is_read_only() && !mode.is_static_export() {
            r#" <a href="/settings?section=drivers" data-settings-open="drivers">Adjust cap</a>"#
        } else {
            ""
        };
        status_html.push_str(&format!(
            r#"<div class="alert inline error" style="margin-bottom:8px"><strong>Seam audit gate:</strong> <code>{}</code>: {}{adjust}</div>"#,
            escape_html(&sb.code),
            escape_html(&sb.message),
        ));
    }
    if !pre.warnings.is_empty() {
        let wlist: String = pre
            .warnings
            .iter()
            .map(|w| format!("<li>{}</li>", escape_html(&w.message)))
            .collect();
        status_html.push_str(&format!(
            r#"<div class="alert inline warning" style="margin-bottom:8px"><strong>Pre-check warnings:</strong><ul style="margin:4px 0 0 16px;padding:0">{wlist}</ul></div>"#
        ));
    }
    status_html.push_str(&render_manuscript_receipt_html(ws, td, &rel_path, cur_hash));
    let verify_form = render_manuscript_verify_form(ws, drivers, note, slug, mode, csrf_token);
    format!(
        r#"<div class="rail-block">
  <h2>Manuscript audit</h2>
  <div class="small muted" style="margin-bottom:8px">Standalone whole-document check (no claim-card side context).</div>
  {status_html}
  {verify_form}
</div>"#
    )
}

fn render_manuscript_receipt_html(
    ws: &Workspace,
    td: &ThreadData,
    rel_path: &str,
    cur_hash: Option<String>,
) -> String {
    let Some(rec) = load_manuscript_receipt(&ws.root, &td.slug, rel_path) else {
        return r#"<div class="small muted" style="margin-bottom:8px">No whole-manuscript audit yet.</div>"#.to_string();
    };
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
    let mut out = format!(
        r#"<div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:6px">
  <span class="badge {bcls}">{lbl}</span>
  <span class="small muted">{rev}</span>
</div>"#,
        rev = escape_html(&rec.reviewer)
    );
    if !rec.must_fix.is_empty() {
        let items: String = rec
            .must_fix
            .iter()
            .map(|m| format!("<li>{}</li>", escape_html(m)))
            .collect();
        out.push_str(&format!(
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
        out.push_str(&format!(
            r#"<details style="margin-bottom:6px"><summary class="small muted" style="cursor:pointer">Ignorable notes ({})</summary><ul class="small muted" style="margin:4px 0 0 16px;padding:0">{items}</ul></details>"#,
            rec.ignorable.len()
        ));
    }
    out
}

fn render_manuscript_verify_form(
    ws: &Workspace,
    drivers: &DriversFile,
    note: &NoteDoc,
    slug: &str,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    if mode.is_read_only() {
        return String::new();
    }
    let runnable = runnable_drivers(drivers);
    if runnable.is_empty() {
        return format!(
            r#"<div class="small muted" style="margin-top:8px">No runnable CLI or API driver detected. Run <code>autocrank manuscript verify {slug} notes/{f} --driver &lt;driver&gt;</code> or check <code>autocrank doctor</code>.</div>"#,
            f = escape_html(&note.slug),
        );
    }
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
  <button type="submit" class="primary">Run manuscript audit</button>
</form>"#,
        csrf = escape_html(csrf_token),
        f = escape_html(&note.slug),
    )
}

fn extract_sections_meta(raw: &str) -> Vec<serde_json::Value> {
    let lines: Vec<&str> = raw.lines().collect();
    let mut sections = Vec::new();
    let mut in_fence = false;
    let mut start_idx = 0usize;
    if lines.first().is_some_and(|l| l.trim() == "+++") {
        for (i, line) in lines.iter().enumerate().skip(1) {
            if line.trim() == "+++" {
                start_idx = i + 1;
                break;
            }
        }
    }
    let mut headings: Vec<(usize, String)> = Vec::new();
    for (idx, line) in lines.iter().enumerate().skip(start_idx) {
        let t = line.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence && let Some(h) = t.strip_prefix("## ").or_else(|| t.strip_prefix("### ")) {
            let clean = h.trim();
            if !clean.is_empty() {
                headings.push((idx, clean.to_string()));
            }
        }
    }
    for (pos, (line_idx, heading)) in headings.iter().enumerate() {
        let end_idx = headings
            .get(pos + 1)
            .map(|(next_i, _)| *next_i)
            .unwrap_or(lines.len());
        let snippet = lines[*line_idx + 1..end_idx].join("\n").trim().to_string();
        sections.push(serde_json::json!({
            "heading": heading,
            "line_start": line_idx + 1,
            "line_end": end_idx,
            "snippet": snippet,
        }));
    }
    sections
}

fn load_staged_banner(ws: &Workspace, td: &ThreadData, file_name: &str) -> Option<LabStagedBanner> {
    let plan = load_staged_plan(&ws.root, &td.slug, file_name).ok()??;
    let plan_json = serde_json::to_string(&plan).ok()?;
    let preview_json = preview_plan(ws, &plan, CrystallizeOpts::default())
        .ok()
        .and_then(|p| serde_json::to_string(&p).ok());
    Some(LabStagedBanner {
        row_count: plan.rows.len(),
        plan_json,
        preview_json,
    })
}

struct HeaderControlsCtx<'a> {
    note: Option<&'a NoteDoc>,
    is_explore: bool,
    trail_status: TrailStatus,
    mode: AccessMode,
    fig_cnt: usize,
    scr_cnt: usize,
    tp_cnt: usize,
    warn_cnt: usize,
}

fn render_lab_header_controls(ctx: HeaderControlsCtx<'_>) -> String {
    let Some(note) = ctx.note else {
        return String::new();
    };
    if note.is_manuscript() {
        return String::new();
    }
    let mut parts = Vec::new();
    if ctx.is_explore {
        if ctx.mode.is_read_only() {
            parts.push(format!(
                r#"<span class="lab-status-txt mono small muted">{}</span>"#,
                ctx.trail_status.as_str()
            ));
        } else {
            parts.push(format!(
                r#"<button type="button" id="lab-status-btn" class="lab-ctrl-btn" data-trail-status="{st}" title="Click to cycle trail status (active / succeeded / pruned)">{st}</button>"#,
                st = ctx.trail_status.as_str()
            ));
        }
    }
    if !ctx.mode.is_read_only() {
        if note.slug == "scratch.md" {
            parts.push(
                r#"<button type="button" class="lab-ctrl-btn" data-lab-open-spawn="1">Turn into trail</button>"#
                    .to_string(),
            );
        }
        parts.push(
            r#"<div class="seg" role="group" aria-label="Editor view mode">
  <button type="button" data-mode-btn="preview" class="active">Read</button>
  <button type="button" data-mode-btn="split">Split</button>
  <button type="button" data-mode-btn="edit">Raw</button>
</div>"#
                .to_string(),
        );
    }
    if !ctx.mode.is_static_export() {
        parts.push(
            r#"<div class="lab-ctx-menu-wrap">
  <button type="button" id="lab-copy-brief-btn" class="lab-ctrl-btn" data-lab-copy-brief="1" title="Copy context for your coding agent">Copy context</button>
  <button type="button" class="lab-ctrl-btn lab-ctx-caret" id="lab-ctx-menu-btn" aria-haspopup="menu" aria-expanded="false" title="Choose context scope">&#9662;</button>
  <div id="lab-ctx-menu" class="lab-ctx-menu" role="menu" hidden>
    <button type="button" class="lab-ctx-item" role="menuitem" data-lab-copy-mode="closure">Full context (conventions, cards, dead ends)</button>
    <button type="button" class="lab-ctx-item" role="menuitem" data-lab-copy-mode="questions">Open [?] questions only</button>
    <button type="button" class="lab-ctx-item" role="menuitem" data-lab-copy-mode="brief">Short file-anchored brief</button>
    <button type="button" class="lab-ctx-item" role="menuitem" data-lab-copy-mode="path">Copy relative file path</button>
  </div>
</div>"#
                .to_string(),
        );
    }
    if !ctx.mode.is_read_only() {
        parts.push(
            r#"<button type="button" id="lab-open-single-btn" class="primary lab-ctrl-btn" data-lab-open-single="1">+ Card</button>"#
                .to_string(),
        );
    }
    parts.push(r#"<span class="lab-bar-vsep" aria-hidden="true"></span>"#.to_string());
    let fig_cnt = if ctx.fig_cnt > 0 {
        format!(
            r#" <span class="mono muted" id="lab-bar-fig-cnt">({})</span>"#,
            ctx.fig_cnt
        )
    } else {
        r#" <span class="mono muted" id="lab-bar-fig-cnt"></span>"#.to_string()
    };
    let scr_cnt = if ctx.scr_cnt > 0 {
        format!(
            r#" <span class="mono muted" id="lab-bar-scr-cnt">({})</span>"#,
            ctx.scr_cnt
        )
    } else {
        r#" <span class="mono muted" id="lab-bar-scr-cnt"></span>"#.to_string()
    };
    let lnk_cnt = if ctx.warn_cnt > 0 {
        format!(
            r#" <span class="mono muted" id="lab-bar-lnk-cnt">({} <span class="lab-bar-flag">&middot; {} flagged</span>)</span>"#,
            ctx.tp_cnt, ctx.warn_cnt
        )
    } else if ctx.tp_cnt > 0 {
        format!(
            r#" <span class="mono muted" id="lab-bar-lnk-cnt">({})</span>"#,
            ctx.tp_cnt
        )
    } else {
        r#" <span class="mono muted" id="lab-bar-lnk-cnt"></span>"#.to_string()
    };
    parts.push(format!(
        r#"<button type="button" class="lab-drawer-btn" data-open-bench="outline">Outline</button>
<button type="button" class="lab-drawer-btn" data-open-bench="figure">Figures{fig_cnt}</button>
<button type="button" class="lab-drawer-btn" data-open-bench="script">Scripts{scr_cnt}</button>
<button type="button" class="lab-drawer-btn" data-open-bench="touchpoints">Links{lnk_cnt}</button>
<button type="button" id="lab-bench-toggle" class="lab-drawer-btn" data-lab-toggle-bench="1" title="Toggle side panel (])" hidden>]</button>"#
    ));
    format!(r#"<div class="lab-head-controls">{}</div>"#, parts.join(""))
}

/// Research Lab workbench (`/t/{thread}/notes`) inside the shared 3-column shell.
pub fn render_notes_workbench(req: NotesViewReq<'_>) -> String {
    let ws = req.ws;
    let td = req.td;
    let ws_eval = req.ws_eval;
    let drivers = req.drivers;
    let mode = req.chrome.mode;
    let csrf_token = req.chrome.csrf_token;

    let active_note = req
        .selected_file
        .and_then(|f| td.notes.iter().find(|n| n.slug == f))
        .or_else(|| td.notes.iter().find(|n| n.slug == "scratch.md"))
        .or_else(|| td.notes.first());
    let active_slug = active_note.map(|n| n.slug.as_str());
    let active_file = active_slug.unwrap_or("scratch.md");
    let slug = escape_html(&td.slug);

    let (left_rail, rail_popover) = render_lab_left_rail(td, active_slug, mode, csrf_token);

    let mut flash_html = String::new();
    if let Some(m) = req.flash.map(str::trim).filter(|s| !s.is_empty()) {
        flash_html.push_str(&format!(
            r#"<div class="alert success">{}</div>"#,
            escape_html(m)
        ));
    }
    if let Some(e) = req.flash_err.map(str::trim).filter(|s| !s.is_empty()) {
        flash_html.push_str(&format!(
            r#"<div class="alert error">{}</div>"#,
            escape_html(e)
        ));
    }

    let note_refresh_href = escape_html(&urls::thread_notes_url(&td.slug, active_slug));
    let job_stream_html = req
        .active_job
        .map(|jid| {
            let stream_url = escape_html(&format!(
                "/api/jobs/{}/stream",
                percent_encode_query(jid)
            ));
            format!(
                r#"<div class="rail-block">
  <div class="rr-head-row">
    <h2>Live job output</h2>
    <span style="display:inline-flex;align-items:center;gap:8px">
      <span id="note-job-status" class="small muted">Running…</span>
      <a id="note-job-refresh" class="btn ctrl-sm" href="{note_refresh_href}" hidden>Refresh</a>
    </span>
  </div>
  <pre id="note-job-log" class="log-out" style="max-height:220px;border:1px solid var(--border);border-radius:4px" data-job-stream-url="{stream_url}" data-job-clear-placeholder="1">Streaming...</pre>
</div>"#
            )
        })
        .unwrap_or_default();

    let note_raw = active_note.map(|n| n.raw_text.as_str()).unwrap_or("");
    let is_explore = is_explore_note(active_file);
    let trail_meta = parse_trail_meta(active_file, note_raw);
    let assets = if mode.static_omits_notes() {
        Vec::new()
    } else {
        collect_lab_assets(ws, td, note_raw)
    };
    let scripts = if mode.static_omits_notes() {
        Vec::new()
    } else {
        collect_lab_scripts(ws, td)
    };
    let runnable_set: std::collections::BTreeSet<String> = scripts
        .iter()
        .filter(|s| s.runnable)
        .map(|s| s.rel.clone())
        .collect();
    let touchpoints = if mode.static_omits_notes() {
        Vec::new()
    } else {
        collect_lab_touchpoints(ws, td, ws_eval, note_raw)
    };
    let staged = if mode.is_read_only() {
        None
    } else {
        load_staged_banner(ws, td, active_file)
    };
    let staged_triage_ref = staged
        .as_ref()
        .and_then(|b| serde_json::from_str::<serde_json::Value>(&b.plan_json).ok())
        .and_then(|v| {
            v.get("triage_ref")
                .and_then(|t| t.as_str())
                .map(str::to_string)
        });

    let is_markdown_note = active_note.is_some_and(|n| !n.is_manuscript());
    let (title_str, center_main) = match active_note {
        None => (
            "Lab".to_string(),
            r#"<div style="padding:28px" class="muted">No notes in this thread yet.</div>"#
                .to_string(),
        ),
        Some(n) if n.is_manuscript() => {
            render_manuscript_note_main(ws, td, n, &slug, mode, csrf_token)
        }
        Some(n) => render_markdown_note_main(MarkdownMainCtx {
            ws,
            td,
            ws_eval,
            note: n,
            slug: &slug,
            mode,
            csrf_token,
            runnable_scripts: &runnable_set,
            triage_ref: staged_triage_ref.as_deref(),
        }),
    };

    let manuscript_block = active_note
        .filter(|n| n.is_manuscript())
        .map(|note| render_manuscript_audit_block(ws, td, drivers, note, &slug, mode, csrf_token))
        .unwrap_or_default();

    let side_bench = render_side_bench(SideBenchCtx {
        td,
        active_note,
        assets: &assets,
        scripts: &scripts,
        touchpoints: &touchpoints,
        mode,
        job_stream_html: &job_stream_html,
        manuscript_block: &manuscript_block,
    });

    let warn_cnt = touchpoints
        .iter()
        .filter(|t| t.kind == LabTouchpointKind::Warning)
        .count();
    let staged_hidden = if staged.is_some() { "" } else { " hidden" };
    let staged_cnt = staged.as_ref().map_or(0, |b| b.row_count);
    let suspect_hidden = if warn_cnt > 0 { "" } else { " hidden" };
    let soundness_hidden = if staged.is_some() || warn_cnt > 0 {
        ""
    } else {
        " hidden"
    };
    let staged_word = if staged_cnt == 1 {
        "suggested update"
    } else {
        "suggested updates"
    };
    let warn_word = if warn_cnt == 1 {
        "cited item needs"
    } else {
        "cited items need"
    };
    let soundness_strip = format!(
        r#"<div id="lab-soundness-strip" class="lab-soundness-strip" role="status"{soundness_hidden}>
  <div id="lab-staged-banner" class="lab-soundness-slot"{staged_hidden}>
    <span class="lab-dot warn" aria-hidden="true"></span>
    <span><strong id="lab-staged-count">{staged_cnt}</strong> {staged_word} ready to review</span>
    <div class="lab-banner-actions">
      <button type="button" class="lab-mini-btn tinted" id="lab-review-plan-btn">Review updates</button>
      <button type="button" class="lab-mini-btn" id="lab-dismiss-plan-btn">Dismiss</button>
    </div>
  </div>
  <div id="lab-suspect-slot" class="lab-soundness-slot"{suspect_hidden}>
    <span class="lab-dot warn" aria-hidden="true"></span>
    <span><strong id="lab-suspect-count">{warn_cnt}</strong> {warn_word} a check in this note</span>
    <div class="lab-banner-actions">
      <button type="button" class="lab-mini-btn" data-open-bench="touchpoints">Inspect flagged</button>
    </div>
  </div>
</div>
<div id="lab-sync-strip" class="lab-sync-strip" role="status" hidden>
  <span class="lab-dot info" aria-hidden="true"></span>
  <span id="lab-sync-msg">Updated on disk by external tool</span>
  <div class="lab-banner-actions">
    <button type="button" class="lab-mini-btn" id="lab-sync-reload-btn">Reload view</button>
    <button type="button" class="lab-mini-btn" id="lab-sync-dismiss-btn">Dismiss</button>
  </div>
</div>"#
    );

    let head_controls = render_lab_header_controls(HeaderControlsCtx {
        note: active_note,
        is_explore,
        trail_status: trail_meta.status,
        mode,
        fig_cnt: assets.len(),
        scr_cnt: scripts.len(),
        tp_cnt: touchpoints.len(),
        warn_cnt,
    });
    let modals = render_lab_modals(td, active_file, &scripts, mode);

    let scripts_json: Vec<serde_json::Value> = scripts
        .iter()
        .map(|s| {
            serde_json::json!({
                "rel": s.rel,
                "ext": s.ext,
                "preview": s.preview,
                "run_cmd": s.run_cmd,
                "runnable": s.runnable,
            })
        })
        .collect();
    let figures_json: Vec<serde_json::Value> = assets
        .iter()
        .map(|a| {
            serde_json::json!({
                "rel": a.rel,
                "ext": a.ext,
                "mtime_ms": a.mtime_ms,
                "size": a.size_bytes,
                "rev_count": a.rev_count,
                "can_revert": a.can_revert,
            })
        })
        .collect();
    let meta_payload = serde_json::json!({
        "thread": td.slug,
        "file": active_file,
        "is_manuscript": active_note.is_some_and(NoteDoc::is_manuscript),
        "is_explore": is_explore,
        "trail_status": trail_meta.status.as_str(),
        "note_sha256": sha256_bytes(note_raw.as_bytes()),
        "readonly": mode.is_read_only(),
        "static_export": mode.is_static_export(),
        "sections": extract_sections_meta(note_raw),
        "figures": figures_json,
        "scripts": scripts_json,
        "staged_plan_json": staged.as_ref().map(|b| b.plan_json.as_str()),
        "staged_preview_json": staged.as_ref().and_then(|b| b.preview_json.as_deref()),
    });
    let meta_json = json_for_script(&meta_payload);

    let head_title_el = if is_markdown_note {
        format!(
            r#"<span class="lab-crumb-title truncate" title="notes/{file_esc}">{title_esc}</span>"#,
            file_esc = escape_html(active_file),
            title_esc = escape_html(&title_str),
        )
    } else {
        format!(
            r#"<h1 class="truncate">{title_esc}</h1><code class="lab-head-path muted small">notes/{file_esc}</code>"#,
            file_esc = escape_html(active_file),
            title_esc = escape_html(&title_str),
        )
    };
    let default_hide_right_attrs = if is_markdown_note {
        r#" data-default-hide-right="1" data-hide-right="1""#
    } else {
        ""
    };

    let body_inner = format!(
        r#"<div class="shell-3col lab-shell" data-lab-thread="{slug}" data-lab-file="{file_esc}"{default_hide_right_attrs}>
  {left_rail}
  <div class="sash" data-sash="left" role="separator" aria-orientation="vertical" aria-label="Resize trails sidebar" title="Drag to resize · <120px to collapse · double-click to reset ([)"><span class="sash-tip"></span></div>
  <main class="center-pane lab-center">
    <div class="center-head lab-head">
      <div class="center-head-row lab-head-row">
        <div class="lab-head-title-wrap">
          {rail_popover}
          {head_title_el}
        </div>
        {head_controls}
      </div>
    </div>
    {soundness_strip}
    <div id="lab-conflict-bar" class="lab-conflict-bar" role="alert" hidden>
      <span>Trail changed on disk while you had unsaved edits.</span>
      <div class="lab-banner-actions">
        <button type="button" class="lab-mini-btn" id="lab-conflict-diff">View disk diff</button>
        <button type="button" class="lab-mini-btn" id="lab-conflict-keep">Overwrite disk (keep mine)</button>
        <button type="button" class="lab-mini-btn" id="lab-conflict-copy">Copy local buffer</button>
        <button type="button" class="lab-mini-btn" id="lab-conflict-take">Discard &amp; reload</button>
      </div>
    </div>
    <div id="lab-conflict-diff-body" class="lab-conflict-diff" hidden></div>
    <div id="lab-receipt-bar" class="lab-receipt-bar" role="status" hidden></div>
    {flash_html}
    <div class="center-body">{center_main}</div>
  </main>
  <div class="sash right-sash" data-sash="right" role="separator" aria-orientation="vertical" aria-label="Resize side bench" title="Drag to resize · <120px to collapse · double-click to reset (])"><span class="sash-tip"></span></div>
  {side_bench}
</div>
{modals}
<script type="application/json" id="lab-note-meta">{meta_json}</script>
<script src="/assets/js/notes.js" defer></script>"#,
        file_esc = escape_html(active_file),
    );

    page_shell(
        ws,
        td,
        "lab",
        &format!("{} \u{00b7} {}", title_str, td.slug),
        req.chrome,
        &body_inner,
    )
}
