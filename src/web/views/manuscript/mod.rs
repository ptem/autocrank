mod dialogs;
mod gates;
mod loom;
mod loom_beat;
mod prose_render;
mod slab_editor;
mod tex;

use crate::drivers::DriversFile;
use crate::manuscript::{
    CardSlotInspection, DiffHunk, ManuscriptHistorySummary, ManuscriptInspection,
    ManuscriptSummary, ProseStashFile, WORKSPACE_MANUSCRIPT_NAMESPACE, evaluate_all_slot_audits,
    inspect_manuscript, list_manuscripts, load_global_manuscript_format, load_manuscript_receipt,
    load_manuscript_slot_receipts, load_prose_stash, resolve_manuscript_format,
    run_manuscript_prechecks_with_slot_evals,
};
use crate::markdown::escape_html;
use crate::merkle::WorkspaceEvaluation;
use crate::web::state::{PageChrome, json_for_script};
use crate::web::views::referee_report::render_referee_report_modal_shell;
use crate::web::views::shell::page_shell;
use crate::workspace::{ThreadData, Workspace};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct ManuscriptPartialPayload {
    pub slug: String,
    pub title: String,
    pub source_sha256: String,
    pub manifest_sha256: String,
    pub has_pdf: bool,
    pub pdf_is_stale: bool,
    pub history: ManuscriptHistorySummary,
    pub format_form: serde_json::Value,
    pub loom_graph: serde_json::Value,
    pub center_html: String,
    pub right_html: String,
}

pub struct ManuscriptViewOpts<'a> {
    pub active_slug: Option<&'a str>,
    pub active_job: Option<&'a str>,
    pub msg: Option<&'a str>,
    pub err: Option<&'a str>,
    pub history: Option<&'a ManuscriptHistorySummary>,
}

pub use slab_editor::SlotEditorFragmentSpec;

pub fn render_manuscript_slot_editor_fragment(spec: &SlotEditorFragmentSpec<'_>) -> String {
    slab_editor::render_card_slab_editor(spec)
}

pub fn render_manuscript_diff_fragment(
    slot: &CardSlotInspection,
    hunks: &[DiffHunk],
    ro: bool,
) -> String {
    tex::render_diff_fragment(slot, hunks, ro)
}

pub fn render_manuscript_prose_preview_for_slug(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    input: &str,
) -> String {
    if let Ok(insp) = inspect_manuscript(ws, ws_eval, slug) {
        let rmap =
            prose_render::CanvasRefMap::build(ws, &insp, crate::web::state::AccessMode::LocalEdit);
        return prose_render::render_tex_prose_preview_with_refs(input, Some(&rmap));
    }
    prose_render::render_tex_prose_preview(input)
}

struct AssembledManuscriptView {
    history: ManuscriptHistorySummary,
    loom_graph: serde_json::Value,
    center_html: String,
    right_html: String,
}

struct ManuscriptRenderInputs<'a> {
    ws: &'a Workspace,
    ws_eval: &'a WorkspaceEvaluation,
    drivers: &'a DriversFile,
    summaries: &'a [ManuscriptSummary],
    insp: &'a ManuscriptInspection,
    stash: &'a ProseStashFile,
    opts: &'a ManuscriptViewOpts<'a>,
    mode: crate::web::state::AccessMode,
    csrf_token: &'a str,
}

fn assemble_manuscript_view(inp: &ManuscriptRenderInputs<'_>) -> AssembledManuscriptView {
    let ws = inp.ws;
    let insp = inp.insp;
    let rel_path = insp.manifest.rel_source_path(&insp.slug);
    let slot_receipts = load_manuscript_slot_receipts(&ws.root, &insp.slug);
    let slot_evals = evaluate_all_slot_audits(ws, inp.ws_eval, insp, &slot_receipts);
    let pre = run_manuscript_prechecks_with_slot_evals(
        &insp.source_raw,
        &rel_path,
        Some(ws),
        None,
        Some(insp),
        Some(&slot_evals),
    );
    let receipt = load_manuscript_receipt(&ws.root, WORKSPACE_MANUSCRIPT_NAMESPACE, &rel_path);
    let eff = crate::settings::load_effective_settings(ws);
    let default_ref = eff
        .default_referee_driver
        .as_deref()
        .unwrap_or("claude-code");
    let (issue_count, has_gate_err) = gates::summarize_gates_issues(insp, &pre);
    let history = inp.opts.history.cloned().unwrap_or_default();
    let loom_graph = loom::build_loom_graph_json(ws, insp);

    let center_html = loom::render_loom_workspace(
        insp,
        inp.stash,
        &loom::LoomRenderCtx {
            ws,
            summaries: inp.summaries,
            slot_evals: &slot_evals,
            has_drivers: !inp.drivers.drivers.is_empty(),
            issue_count,
            has_gate_err,
            mode: inp.mode,
            msg: inp.opts.msg,
            err: inp.opts.err,
            history: &history,
        },
    );
    let right_html = gates::render_gates_drawer_inner(
        insp,
        &pre,
        &gates::GatesDrawerCtx {
            receipt: receipt.as_ref(),
            drivers: inp.drivers,
            default_referee: default_ref,
            default_effort: eff.default_referee_effort,
            active_job: inp.opts.active_job,
            issue_count,
            has_gate_err,
            mode: inp.mode,
            csrf_token: inp.csrf_token,
        },
    );
    AssembledManuscriptView {
        history,
        loom_graph,
        center_html,
        right_html,
    }
}

pub fn build_manuscript_partial(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    drivers: &DriversFile,
    slug: &str,
    opts: ManuscriptViewOpts<'_>,
    mode: crate::web::state::AccessMode,
    csrf_token: &str,
) -> anyhow::Result<ManuscriptPartialPayload> {
    let summaries = list_manuscripts(&ws.root)?;
    let insp = inspect_manuscript(ws, ws_eval, slug)?;
    let stash = load_prose_stash(&ws.root, slug)?;
    let view = assemble_manuscript_view(&ManuscriptRenderInputs {
        ws,
        ws_eval,
        drivers,
        summaries: &summaries,
        insp: &insp,
        stash: &stash,
        opts: &opts,
        mode,
        csrf_token,
    });
    let fmt = insp.manifest.format.clone().unwrap_or_default();
    let format_form = serde_json::json!({
        "preset": fmt.preset.map(|v| v.as_str()).unwrap_or("inherit"),
        "font_size": fmt.font_size.map(|v| v.as_str()).unwrap_or("inherit"),
        "margins": fmt.margins.map(|v| v.as_str()).unwrap_or("inherit"),
        "eq_numbering": fmt.eq_numbering.map(|v| v.as_str()).unwrap_or("inherit"),
        "thm_numbering": fmt.thm_numbering.map(|v| v.as_str()).unwrap_or("inherit"),
        "bib_style": fmt.bib_style.map(|v| v.as_str()).unwrap_or("inherit"),
        "extra_preamble": fmt.extra_preamble.unwrap_or_default(),
    });
    Ok(ManuscriptPartialPayload {
        slug: insp.slug,
        title: insp.manifest.title,
        source_sha256: insp.source_sha256,
        manifest_sha256: insp.manifest_sha256,
        has_pdf: insp.has_pdf,
        pdf_is_stale: insp.pdf_is_stale,
        history: view.history,
        format_form,
        loom_graph: view.loom_graph,
        center_html: view.center_html,
        right_html: view.right_html,
    })
}

pub fn render_manuscript_page(
    ws: &Workspace,
    active_thread: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    drivers: &DriversFile,
    opts: ManuscriptViewOpts<'_>,
    chrome: PageChrome<'_>,
) -> String {
    let mode = chrome.mode;
    let csrf_token = chrome.csrf_token;
    let (summaries, list_err) = match list_manuscripts(&ws.root) {
        Ok(s) => (s, None),
        Err(e) => (
            Vec::new(),
            Some(format!("Could not list manuscripts: {e:#}")),
        ),
    };

    let Some(slug) = opts
        .active_slug
        .or_else(|| summaries.first().map(|s| s.slug.as_str()))
    else {
        let err = opts.err.or(list_err.as_deref());
        return render_empty_manuscript_page(ws, active_thread, opts.msg, err, chrome);
    };

    let insp = match inspect_manuscript(ws, ws_eval, slug) {
        Ok(i) => i,
        Err(e) => {
            return render_empty_manuscript_page(
                ws,
                active_thread,
                opts.msg,
                Some(&format!("Could not load manuscript `{slug}`: {e:#}")),
                chrome,
            );
        }
    };
    let (stash, stash_err) = match load_prose_stash(&ws.root, slug) {
        Ok(s) => (s, None),
        Err(e) => (
            ProseStashFile::default(),
            Some(format!("Could not load prose stash for `{slug}`: {e:#}")),
        ),
    };
    let merged_err = opts.err.or(list_err.as_deref()).or(stash_err.as_deref());
    let view_opts = ManuscriptViewOpts {
        err: merged_err,
        ..opts
    };
    let AssembledManuscriptView {
        history,
        loom_graph,
        center_html,
        right_html,
    } = assemble_manuscript_view(&ManuscriptRenderInputs {
        ws,
        ws_eval,
        drivers,
        summaries: &summaries,
        insp: &insp,
        stash: &stash,
        opts: &view_opts,
        mode,
        csrf_token,
    });

    let global_fmt = load_global_manuscript_format();
    let inherited_fmt =
        resolve_manuscript_format(&global_fmt, ws.config.manuscript_format.as_ref(), None);
    let dialogs_html = dialogs::render_manuscript_dialogs(
        ws,
        mode,
        csrf_token,
        Some(slug),
        insp.manifest.format.as_ref(),
        Some(&inherited_fmt),
    );
    let report_modal_html = if mode.is_static_export() {
        String::new()
    } else {
        render_referee_report_modal_shell("ms-ref-report")
    };

    let boot_cfg = json_for_script(&serde_json::json!({
        "slug": insp.slug,
        "sourceSha": insp.source_sha256,
        "manifestSha": insp.manifest_sha256,
        "hasPdf": insp.has_pdf,
        "pdfIsStale": insp.pdf_is_stale,
        "readOnly": mode.is_read_only(),
        "staticExport": mode.is_static_export(),
        "history": history,
        "loomGraph": loom_graph,
    }));

    let drawer_hidden = if opts.active_job.is_some() {
        ""
    } else {
        " hidden"
    };
    let body = format!(
        r##"<div class="ms-loom-shell ms-shell" id="ms-shell" data-ms-slug="{slug_esc}" data-static-prefix="">
  <main class="ms-loom-main" id="ms-center">{center_html}</main>
  <div class="ms-gates-backdrop" id="ms-gates-backdrop"{drawer_hidden}></div>
  <div class="ms-gates-drawer" id="ms-right" role="dialog" aria-modal="true" tabindex="-1"{drawer_hidden} aria-label="Publication gates">{right_html}</div>
</div>
{dialogs_html}
{report_modal_html}
<script type="application/json" id="autocrank-manuscript-config">{boot_cfg}</script>
<script src="/assets/js/referee-modal.js" defer></script>
<script src="/assets/js/manuscript-dnd.js" defer></script>
<script src="/assets/js/manuscript-tex.js" defer></script>
<script src="/assets/js/manuscript-loom.js" defer></script>
<script src="/assets/js/manuscript-pdf.js" defer></script>
<script src="/assets/js/manuscript-prose.js" defer></script>
<script src="/assets/js/manuscript.js" defer></script>
<script src="/assets/js/manuscript-slots.js" defer></script>
<script src="/assets/js/manuscript-assist.js" defer></script>
<script src="/assets/js/manuscript-audit.js" defer></script>"##,
        slug_esc = escape_html(slug),
    );

    let title = format!("{} — Manuscript", insp.manifest.title);
    page_shell(ws, active_thread, "manuscript", &title, chrome, &body)
}

fn render_empty_manuscript_page(
    ws: &Workspace,
    active_thread: &ThreadData,
    msg: Option<&str>,
    err: Option<&str>,
    chrome: PageChrome<'_>,
) -> String {
    let mode = chrome.mode;
    let csrf = escape_html(chrome.csrf_token);
    let flash = match (err, msg) {
        (Some(e), _) if !e.is_empty() => format!(
            r#"<div class="ms-flash is-err" role="alert">{}</div>"#,
            escape_html(e)
        ),
        (_, Some(m)) if !m.is_empty() => format!(
            r#"<div class="ms-flash is-ok" role="status">{}</div>"#,
            escape_html(m)
        ),
        _ => String::new(),
    };
    let form_html = if mode.is_read_only() {
        r#"<p class="muted">No manuscripts have been created in this workspace yet.</p>"#
            .to_string()
    } else {
        let mut thread_opts = String::from(r#"<option value="">None (empty draft)</option>"#);
        for (ts, td) in &ws.threads {
            thread_opts.push_str(&format!(
                r#"<option value="{ts_esc}">{ts_esc} &mdash; {title_esc}</option>"#,
                ts_esc = escape_html(ts),
                title_esc = escape_html(&td.config.title),
            ));
        }
        format!(
            r##"<form method="post" action="/manuscript/new" class="form-stack ms-empty-form" data-no-dirty="1">
  <input type="hidden" name="csrf" value="{csrf}" />
  <label>Paper title
    <input type="text" name="title" placeholder="e.g. Uniform Spectral Gaps in Cayley Graphs" required />
  </label>
  <label>Slug (optional)
    <input type="text" name="slug" placeholder="auto-derived from title" />
  </label>
  <label>Authors (comma-separated, optional)
    <input type="text" name="authors" placeholder="A. Author, B. Collaborator" />
  </label>
  <div class="ms-fmt-grid">
    <label>Starting preset
      <select name="preset">
        <option value="paper" selected>Paper (amsart &middot; abstract)</option>
        <option value="notes">Notes (article &middot; no abstract)</option>
      </select>
    </label>
    <label>Engine
      <select name="engine">
        <option value="tex" selected>LaTeX (paper.tex)</option>
        <option value="typst">Typst (paper.typ)</option>
      </select>
    </label>
  </div>
  <div class="ms-fmt-grid">
    <label>Seed from thread (optional)
      <select name="seed_thread">{thread_opts}</select>
    </label>
    <label>Or seed cone of card (optional)
      <input type="text" name="seed_for" class="mono" placeholder="thread/card-slug" />
    </label>
  </div>
  <div><button type="submit" class="btn primary">Create first manuscript</button></div>
</form>"##
        )
    };
    let body = format!(
        r#"<main class="ms-empty-stage">
  {flash}
  <div class="ms-empty-card">
    <h1>Manuscripts</h1>
    <p class="muted">Assemble verified cards across threads into a structured LaTeX or Typst paper with inline prose, hash-tracked card sync, offline prechecks, and blind seam audits.</p>
    {form_html}
  </div>
</main>"#
    );
    page_shell(ws, active_thread, "manuscript", "Manuscript", chrome, &body)
}
