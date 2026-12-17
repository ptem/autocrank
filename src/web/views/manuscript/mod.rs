mod dialogs;
mod editor;
mod rails;
mod slab_editor;
mod tex;

use crate::drivers::DriversFile;
use crate::manuscript::{
    CardSlotInspection, DiffHunk, ManuscriptPrecheckReport, ManuscriptVerifyReceipt,
    ProseStashFile, WORKSPACE_MANUSCRIPT_NAMESPACE, evaluate_all_slot_audits, inspect_manuscript,
    list_manuscripts, load_global_manuscript_format, load_manuscript_receipt,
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
    pub left_html: String,
    pub center_html: String,
    pub right_html: String,
}

pub struct ManuscriptViewOpts<'a> {
    pub active_slug: Option<&'a str>,
    pub active_job: Option<&'a str>,
    pub msg: Option<&'a str>,
    pub err: Option<&'a str>,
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

pub fn render_manuscript_prose_preview(input: &str) -> String {
    editor::render_tex_prose_preview(input)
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
    let rel_path = insp.manifest.rel_source_path(slug);
    let slot_receipts = load_manuscript_slot_receipts(&ws.root, slug);
    let slot_evals = evaluate_all_slot_audits(ws, ws_eval, &insp, &slot_receipts);
    let pre = run_manuscript_prechecks_with_slot_evals(
        &insp.source_raw,
        &rel_path,
        Some(ws),
        None,
        Some(&insp),
        Some(&slot_evals),
    );
    let receipt = load_manuscript_receipt(&ws.root, WORKSPACE_MANUSCRIPT_NAMESPACE, &rel_path);
    let eff = crate::settings::load_effective_settings(ws);
    let default_ref = eff
        .default_referee_driver
        .as_deref()
        .unwrap_or("claude-code");
    let issue_count = rails::count_right_rail_issues(&insp, &pre);

    let left_html = rails::render_left_rail_inner(ws, ws_eval, &insp, &stash, mode);
    let center_html = editor::render_center_inner(
        &insp,
        editor::CenterRenderCtx {
            summaries: &summaries,
            pre: &pre,
            slot_evals: &slot_evals,
            has_drivers: !drivers.drivers.is_empty(),
            issue_count,
            mode,
            msg: opts.msg,
            err: opts.err,
        },
    );
    let right_html = rails::render_right_rail_inner(
        &insp,
        &pre,
        rails::RightRailCtx {
            receipt: receipt.as_ref(),
            drivers,
            default_referee: default_ref,
            default_effort: eff.default_referee_effort,
            active_job: opts.active_job,
            mode,
            csrf_token,
        },
    );

    Ok(ManuscriptPartialPayload {
        slug: insp.slug,
        title: insp.manifest.title,
        source_sha256: insp.source_sha256,
        manifest_sha256: insp.manifest_sha256,
        has_pdf: insp.has_pdf,
        left_html,
        center_html,
        right_html,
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
    let summaries = list_manuscripts(&ws.root).unwrap_or_default();

    let Some(slug) = opts
        .active_slug
        .or_else(|| summaries.first().map(|s| s.slug.as_str()))
    else {
        return render_empty_manuscript_page(ws, active_thread, opts.msg, opts.err, chrome);
    };

    let Ok(insp) = inspect_manuscript(ws, ws_eval, slug) else {
        return render_empty_manuscript_page(
            ws,
            active_thread,
            opts.msg,
            Some(&format!("Could not load manuscript `{slug}`.")),
            chrome,
        );
    };
    let stash: ProseStashFile = load_prose_stash(&ws.root, slug).unwrap_or_default();
    let rel_path = insp.manifest.rel_source_path(slug);
    let slot_receipts = load_manuscript_slot_receipts(&ws.root, slug);
    let slot_evals = evaluate_all_slot_audits(ws, ws_eval, &insp, &slot_receipts);
    let pre: ManuscriptPrecheckReport = run_manuscript_prechecks_with_slot_evals(
        &insp.source_raw,
        &rel_path,
        Some(ws),
        None,
        Some(&insp),
        Some(&slot_evals),
    );
    let receipt: Option<ManuscriptVerifyReceipt> =
        load_manuscript_receipt(&ws.root, WORKSPACE_MANUSCRIPT_NAMESPACE, &rel_path);
    let eff = crate::settings::load_effective_settings(ws);
    let default_ref = eff
        .default_referee_driver
        .as_deref()
        .unwrap_or("claude-code");
    let issue_count = rails::count_right_rail_issues(&insp, &pre);

    let left_html = rails::render_left_rail_inner(ws, ws_eval, &insp, &stash, mode);
    let center_html = editor::render_center_inner(
        &insp,
        editor::CenterRenderCtx {
            summaries: &summaries,
            pre: &pre,
            slot_evals: &slot_evals,
            has_drivers: !drivers.drivers.is_empty(),
            issue_count,
            mode,
            msg: opts.msg,
            err: opts.err,
        },
    );
    let right_html = rails::render_right_rail_inner(
        &insp,
        &pre,
        rails::RightRailCtx {
            receipt: receipt.as_ref(),
            drivers,
            default_referee: default_ref,
            default_effort: eff.default_referee_effort,
            active_job: opts.active_job,
            mode,
            csrf_token,
        },
    );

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
        "readOnly": mode.is_read_only(),
        "staticExport": mode.is_static_export(),
    }));

    let body = format!(
        r##"<div class="shell-3col ms-shell" id="ms-shell" data-ms-slug="{slug_esc}">
  <aside class="left-rail ms-left-rail" id="ms-left" aria-label="Card pool and navigation">{left_html}</aside>
  <div class="sash" data-sash="left" role="separator" aria-orientation="vertical" aria-label="Resize card pool" title="Drag to resize &middot; &lt;120px to collapse &middot; double-click to reset ([)"><span class="sash-tip"></span></div>
  <main class="center-pane ms-center-pane" id="ms-center">{center_html}</main>
  <div class="sash right-sash" data-sash="right" role="separator" aria-orientation="vertical" aria-label="Resize publication gates" title="Drag to resize &middot; &lt;120px to collapse &middot; double-click to reset (])"><span class="sash-tip"></span></div>
  <aside class="right-rail ms-right-rail" id="ms-right" aria-label="Publication gates">{right_html}</aside>
</div>
{dialogs_html}
{report_modal_html}
<script type="application/json" id="autocrank-manuscript-config">{boot_cfg}</script>
<script src="/assets/js/referee-modal.js" defer></script>
<script src="/assets/js/manuscript-dnd.js" defer></script>
<script src="/assets/js/manuscript-tex.js" defer></script>
<script src="/assets/js/manuscript.js" defer></script>
<script src="/assets/js/manuscript-slots.js" defer></script>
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
