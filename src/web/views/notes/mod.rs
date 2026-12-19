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
use crate::markdown::{escape_html, render_note_markdown_in_workspace};
use crate::merkle::{WorkspaceEvaluation, sha256_bytes, sha256_file};
use crate::model::{EpistemicState, NoteDoc, TaintCategory, strip_frontmatter_block};
use crate::web::types::{LabStagedBanner, json_for_script, percent_encode_query};
use crate::web::urls;
use crate::workspace::{ThreadData, Workspace, extract_open_questions_from_markdown};
use crystallize_modal::render_lab_modals;
pub(crate) use side_bench::render_lab_touchpoints_fragment;
use side_bench::{
    SideBenchCtx, collect_lab_assets, collect_lab_scripts, collect_lab_touchpoints,
    render_side_bench,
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
                title: "scratch.md".to_string(),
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
    let sub = if row.is_explore && row.title != row.slug {
        format!(
            r#"<div class="lab-rail-sub mono small muted truncate">{}</div>"#,
            escape_html(&row.slug)
        )
    } else {
        String::new()
    };
    format!(
        r#"<a href="{href}" class="rail-item lab-rail-item{act}">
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
    let mut trails_html = String::new();
    for r in &active_trails {
        trails_html.push_str(&render_trail_rail_item(&td.slug, r, active_slug));
    }
    if trails_html.is_empty() {
        trails_html
            .push_str(r#"<div class="small muted" style="padding:4px 6px">No trails yet.</div>"#);
    }
    let folded_html = if folded_trails.is_empty() {
        String::new()
    } else {
        let mut inner = String::new();
        for r in &folded_trails {
            inner.push_str(&render_trail_rail_item(&td.slug, r, active_slug));
        }
        format!(
            r#"<details class="lab-folded-trails">
  <summary class="small muted">Completed / Pruned ({})</summary>
  <div class="rail-list">{inner}</div>
</details>"#,
            folded_trails.len()
        )
    };

    let mut other_html = String::new();
    for n in &other_notes {
        let act = if active_slug == Some(n.slug.as_str()) {
            " active"
        } else {
            ""
        };
        let href = escape_html(&urls::thread_notes_url(&td.slug, Some(&n.slug)));
        let ext_tag = if n.is_manuscript() {
            let ext = if n.is_typ() { "typ" } else { "tex" };
            format!(r#"<span class="mono small muted">{ext}</span>"#)
        } else {
            String::new()
        };
        other_html.push_str(&format!(
            r#"<a href="{href}" class="rail-item lab-rail-item{act}">
  <div class="lab-rail-row">
    <span class="rail-item-title truncate">{f}</span>{ext_tag}
  </div>
</a>"#,
            f = escape_html(&n.slug),
        ));
    }
    if other_html.is_empty() {
        other_html
            .push_str(r#"<div class="small muted" style="padding:4px 6px">No other notes.</div>"#);
    }

    let slug_esc = escape_html(&td.slug);
    let new_note_form = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<form method="post" action="/t/{slug_esc}/notes/new" class="quick-add" data-no-dirty="1">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="text" name="name" placeholder="New note (.md, .tex, .typ)..." required />
  <button type="submit">+</button>
</form>"#,
            csrf = escape_html(csrf_token)
        )
    };
    let new_trail_btn = if mode.is_read_only() {
        String::new()
    } else {
        r#"<button type="button" class="lab-mini-btn" data-lab-open-spawn="1" title="Spawn new exploration trail">+ Trail</button>"#.to_string()
    };

    let rail = format!(
        r#"<aside class="left-rail lab-left-rail">
  <div class="rail-section">
    <div class="rail-head">
      <span>Trails ({})</span>
      {new_trail_btn}
    </div>
    <div class="rail-list">{trails_html}</div>
    {folded_html}
  </div>
  <div class="rail-section" style="border-bottom:0">
    <div class="rail-head"><span>Other notes ({})</span></div>
    <div class="rail-list">{other_html}</div>
    {new_note_form}
  </div>
</aside>"#,
        active_trails.len() + folded_trails.len(),
        other_notes.len(),
    );

    // Compact popover copy for <= 1160px half-screen 2-pane ceiling.
    let active_label = active_slug.unwrap_or("notes");
    let pop = format!(
        r#"<details class="lab-rail-pop">
  <summary class="lab-pop-btn" aria-label="Switch trail"><span class="truncate">{lbl}</span><span aria-hidden="true">&#9662;</span></summary>
  <div class="lab-pop-menu">
    <div class="lab-group-lbl">Trails</div>
    {trails_html}{folded_html}
    <div class="lab-group-lbl" style="margin-top:8px">Other notes</div>
    {other_html}
  </div>
</details>"#,
        lbl = escape_html(active_label),
    );
    (rail, pop)
}

fn render_lab_merkle_strip(td: &ThreadData, ws_eval: &WorkspaceEvaluation) -> String {
    if td.claims.is_empty() {
        return String::new();
    }
    let Some(te) = ws_eval.threads.get(&td.slug) else {
        return String::new();
    };
    let (mut stale, mut failed, mut susp) = (0usize, 0usize, 0usize);
    for st in te.states.values() {
        if st.state == EpistemicState::Stale {
            stale += 1;
        } else if st.has_failed_check
            || matches!(
                st.state,
                EpistemicState::Falsified | EpistemicState::RefereeGap | EpistemicState::Cycle
            )
        {
            failed += 1;
        }
        if st
            .taint_entries
            .iter()
            .any(|t| t.category == TaintCategory::SuspectSource)
        {
            susp += 1;
        }
    }
    if stale == 0 && failed == 0 && susp == 0 {
        return String::new();
    }
    let mut parts = Vec::new();
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if stale > 0 {
        parts.push(format!("{stale} stale"));
    }
    if susp > 0 {
        parts.push(format!("{susp} suspect"));
    }
    format!(
        r#"<div class="lab-merkle-strip" role="status">
  <span>Board attention: {}</span>
  <a href="/t/{}/graph">Open Board &rarr;</a>
</div>"#,
        parts.join(" · "),
        escape_html(&td.slug),
    )
}

fn render_manuscript_note_main(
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
        let src_rel = format!("notes/{}", note.slug);
        let vals_json =
            serde_json::to_string(&serde_json::json!({ "source": src_rel })).unwrap_or_default();
        let vals_esc = escape_html(&vals_json);
        format!(
            r##"<button type="button" hx-post="/t/{slug}/compile-pdf" hx-vals="{vals_esc}" hx-target="#note-pdf-msg" hx-disabled-elt="this" data-compile-pdf-btn="1" data-compile-warn-dirty="1">{compile_label}</button>"##
        )
    };
    let editor_col = if mode.is_read_only() {
        format!(
            r#"<div class="ws-editor-col"><pre class="log-out">{}</pre></div>"#,
            escape_html(&note.raw_text)
        )
    } else {
        format!(
            r#"<form method="post" action="/t/{slug}/notes/save" class="ws-editor-col" data-save-form="1" data-inline-save="1">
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

fn render_markdown_note_main(
    ws: &Workspace,
    td: &ThreadData,
    note: &NoteDoc,
    slug: &str,
    mode: AccessMode,
    csrf_token: &str,
) -> (String, String) {
    let f_esc = escape_html(&note.slug);
    let raw_sha = sha256_bytes(note.raw_text.as_bytes());
    let body_for_md = strip_frontmatter_block(&note.raw_text)
        .ok()
        .flatten()
        .map(|(_, b, _)| b)
        .unwrap_or(note.raw_text.as_str());
    let rendered = render_note_markdown_in_workspace(body_for_md, ws, &td.slug);
    let title = if note.slug.starts_with("explore-") {
        parse_trail_meta(&note.slug, &note.raw_text).title
    } else {
        note.slug.clone()
    };

    let body = if mode.is_read_only() {
        format!(
            r#"<div id="split-ws" class="split-workspace" data-view-mode="preview" data-readonly="1">
  <div class="ws-preview-col"><div id="note-preview-body" class="prose">{rendered}</div></div>
</div>"#
        )
    } else {
        format!(
            r##"<form method="post" action="/t/{slug}/notes/save" id="split-ws" class="split-workspace" data-view-mode="split" data-keep-editor="1" data-save-form="1" data-inline-save="1">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="file" value="{f_esc}" />
  <input type="hidden" name="expected_sha256" id="lab-expected-sha" value="{raw_sha}" />
  <div class="ws-editor-col">
    <div class="col-bar lab-ed-bar">
      <div class="lab-ed-tools">
        <button type="button" class="lab-mini-btn" data-lab-insert="math" title="Insert display math block">+ Math</button>
        <button type="button" class="lab-mini-btn" data-lab-insert="question" title="Insert open question bullet">+ [?]</button>
        <span id="lab-sel-hint" class="small muted truncate"></span>
      </div>
      <button type="submit" class="primary" id="lab-save-btn">Save</button>
    </div>
    <textarea name="raw_text" id="lab-editor" class="code-ed" spellcheck="false"
      hx-post="/t/{slug}/api/preview-md"
      hx-trigger="input changed delay:250ms"
      hx-target="#note-preview-body"
      hx-swap="innerHTML">{raw}</textarea>
  </div>
  <div class="ws-preview-col"><div id="note-preview-body" class="prose">{rendered}</div></div>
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
  <h2>Manuscript seam audit</h2>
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
        return r#"<div class="small muted" style="margin-bottom:8px">No whole-manuscript seam audit yet.</div>"#.to_string();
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
  <button type="submit" class="primary">Verify seams</button>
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

fn render_lab_header_controls(
    note: Option<&NoteDoc>,
    is_explore: bool,
    trail_status: TrailStatus,
    mode: AccessMode,
) -> String {
    let Some(note) = note else {
        return String::new();
    };
    if note.is_manuscript() {
        return String::new();
    }
    let mut parts = Vec::new();
    if is_explore {
        if mode.is_read_only() {
            parts.push(format!(
                r#"<span class="lab-status-txt mono small muted">{}</span>"#,
                trail_status.as_str()
            ));
        } else {
            parts.push(format!(
                r#"<button type="button" id="lab-status-btn" class="lab-ctrl-btn" data-trail-status="{st}" title="Click to cycle trail status (active / succeeded / pruned)">{st}</button>"#,
                st = trail_status.as_str()
            ));
        }
    }
    if !mode.is_read_only() {
        parts.push(
            r#"<div class="seg" role="group" aria-label="Editor view mode">
  <button type="button" data-mode-btn="edit">Edit</button>
  <button type="button" data-mode-btn="split" class="active">Split</button>
  <button type="button" data-mode-btn="preview">Preview</button>
</div>"#
                .to_string(),
        );
    }
    if !mode.is_static_export() {
        parts.push(
            r#"<button type="button" id="lab-copy-brief-btn" class="lab-ctrl-btn" data-lab-copy-brief="1" title="Copy file-anchored brief for your terminal harness">Copy brief</button>"#
                .to_string(),
        );
    }
    if !mode.is_read_only() {
        if note.slug == "scratch.md" {
            parts.push(
                r#"<button type="button" class="lab-ctrl-btn" data-lab-open-spawn="1">Spawn trail</button>"#
                    .to_string(),
            );
        }
        parts.push(
            r#"<button type="button" id="lab-open-single-btn" class="primary lab-ctrl-btn" data-lab-open-single="1">+ Card</button>"#
                .to_string(),
        );
    }
    parts.push(
        r#"<button type="button" id="lab-bench-toggle" class="lab-ctrl-btn" data-lab-toggle-bench="1" title="Toggle Side Bench (])">]</button>"#
            .to_string(),
    );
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
    let merkle_strip = render_lab_merkle_strip(td, ws_eval);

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

    let (title_str, center_main) = match active_note {
        None => (
            "Lab".to_string(),
            r#"<div style="padding:28px" class="muted">No notes in this thread yet.</div>"#
                .to_string(),
        ),
        Some(n) if n.is_manuscript() => render_manuscript_note_main(td, n, &slug, mode, csrf_token),
        Some(n) => render_markdown_note_main(ws, td, n, &slug, mode, csrf_token),
    };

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
    let touchpoints = if mode.static_omits_notes() {
        Vec::new()
    } else {
        collect_lab_touchpoints(ws, td, ws_eval, note_raw)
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

    let staged = if mode.is_read_only() {
        None
    } else {
        load_staged_banner(ws, td, active_file)
    };
    let staged_banner = match staged.as_ref() {
        Some(b) => format!(
            r#"<div id="lab-staged-banner" class="lab-staged-banner" role="status">
  <span>Staged plan ready: <strong id="lab-staged-count">{}</strong> row(s)</span>
  <div class="lab-banner-actions">
    <button type="button" class="lab-mini-btn primary" id="lab-review-plan-btn">Review</button>
    <button type="button" class="lab-mini-btn" id="lab-dismiss-plan-btn">Dismiss</button>
  </div>
</div>"#,
            b.row_count
        ),
        None => r#"<div id="lab-staged-banner" class="lab-staged-banner" role="status" hidden>
  <span>Staged plan ready: <strong id="lab-staged-count">0</strong> row(s)</span>
  <div class="lab-banner-actions">
    <button type="button" class="lab-mini-btn primary" id="lab-review-plan-btn">Review</button>
    <button type="button" class="lab-mini-btn" id="lab-dismiss-plan-btn">Dismiss</button>
  </div>
</div>"#
            .to_string(),
    };

    let head_controls =
        render_lab_header_controls(active_note, is_explore, trail_meta.status, mode);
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

    let body_inner = format!(
        r#"<div class="shell-3col lab-shell" data-lab-thread="{slug}" data-lab-file="{file_esc}">
  {left_rail}
  <div class="sash" data-sash="left" role="separator" aria-orientation="vertical" aria-label="Resize trails sidebar" title="Drag to resize · <120px to collapse · double-click to reset ([)"><span class="sash-tip"></span></div>
  <main class="center-pane lab-center">
    {merkle_strip}
    <div class="center-head lab-head">
      <div class="center-head-row lab-head-row">
        <div class="lab-head-title-wrap">
          {rail_popover}
          <h1 class="truncate">{title_esc}</h1>
          <code class="lab-head-path muted small">notes/{file_esc}</code>
        </div>
        {head_controls}
      </div>
    </div>
    {staged_banner}
    <div id="lab-conflict-bar" class="lab-conflict-bar" role="alert" hidden>
      <span>Trail changed on disk while you had unsaved edits.</span>
      <div class="lab-banner-actions">
        <button type="button" class="lab-mini-btn" id="lab-conflict-keep">Keep mine</button>
        <button type="button" class="lab-mini-btn" id="lab-conflict-take">Take disk</button>
        <button type="button" class="lab-mini-btn" id="lab-conflict-diff">Copy diff</button>
      </div>
    </div>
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
        title_esc = escape_html(&title_str),
    );

    page_shell(
        ws,
        td,
        "lab",
        &format!("{} — {}", title_str, td.slug),
        req.chrome,
        &body_inner,
    )
}
