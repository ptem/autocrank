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
    load_manuscript_slot_receipts_strict, load_prose_stash, resolve_manuscript_format,
    run_manuscript_prechecks_with_slot_evals,
};
use crate::markdown::escape_html;
use crate::merkle::WorkspaceEvaluation;
use crate::web::types::{PageChrome, json_for_script};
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
    pub precomputed_insp: Option<&'a ManuscriptInspection>,
}

pub use slab_editor::SlotEditorFragmentSpec;

pub fn render_manuscript_slot_editor_fragment(spec: &SlotEditorFragmentSpec<'_>) -> String {
    slab_editor::render_card_slab_editor(spec)
}

pub fn render_manuscript_diff_fragment(
    slot: &CardSlotInspection,
    hunks: &[DiffHunk],
    engine: crate::manuscript::ManuscriptEngine,
    ro: bool,
) -> String {
    tex::render_diff_fragment(slot, hunks, engine, ro)
}

pub fn render_manuscript_prose_preview_for_slug(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    input: &str,
) -> String {
    if let Ok(insp) = inspect_manuscript(ws, ws_eval, slug) {
        let rmap =
            prose_render::CanvasRefMap::build(ws, &insp, crate::web::types::AccessMode::LocalEdit);
        return prose_render::render_tex_prose_preview_with_refs(input, Some(&rmap));
    }
    prose_render::render_tex_prose_preview(input)
}

/// Render one or more manuscript LaTeX blocks (inline prose or slot statement/proof previews)
/// against a single `inspect_manuscript` + `CanvasRefMap::build` pass with inert non-navigating
/// `\ref`/`\cite` chips so clicking preview badges while editing cannot discard unsaved text.
pub fn render_manuscript_tex_preview_blocks(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    blocks: &[String],
) -> Vec<String> {
    let rmap = inspect_manuscript(ws, ws_eval, slug).ok().map(|insp| {
        let mut map =
            prose_render::CanvasRefMap::build(ws, &insp, crate::web::types::AccessMode::LocalEdit);
        map.inert_chips = true;
        map
    });
    blocks
        .iter()
        .map(|raw| {
            if raw.trim().is_empty() {
                String::new()
            } else {
                prose_render::render_tex_prose_preview_with_refs(raw, rmap.as_ref())
            }
        })
        .collect()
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
    mode: crate::web::types::AccessMode,
    csrf_token: &'a str,
}

fn assemble_manuscript_view(inp: &ManuscriptRenderInputs<'_>) -> AssembledManuscriptView {
    let ws = inp.ws;
    let insp = inp.insp;
    let rel_path = insp.manifest.rel_source_path(&insp.slug);
    let (slot_evals, pre) = match load_manuscript_slot_receipts_strict(&ws.root, &insp.slug) {
        Ok(slot_receipts) => {
            let evals = evaluate_all_slot_audits(ws, inp.ws_eval, insp, &slot_receipts);
            let pre = run_manuscript_prechecks_with_slot_evals(
                &insp.source_raw,
                &rel_path,
                Some(ws),
                None,
                Some(insp),
                Some(&evals),
            );
            (evals, pre)
        }
        Err(_) => {
            // Pass `None` so prechecks fail closed with `corrupt_slot_receipts` in the Gates drawer.
            let pre = run_manuscript_prechecks_with_slot_evals(
                &insp.source_raw,
                &rel_path,
                Some(ws),
                None,
                Some(insp),
                None,
            );
            (std::collections::BTreeMap::new(), pre)
        }
    };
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
    mode: crate::web::types::AccessMode,
    csrf_token: &str,
) -> anyhow::Result<ManuscriptPartialPayload> {
    let summaries = list_manuscripts(&ws.root)?;
    let owned_insp;
    let insp = match opts.precomputed_insp.filter(|i| i.slug == slug) {
        Some(i) => i,
        None => {
            owned_insp = inspect_manuscript(ws, ws_eval, slug)?;
            &owned_insp
        }
    };
    let stash = load_prose_stash(&ws.root, slug)?;
    let view = assemble_manuscript_view(&ManuscriptRenderInputs {
        ws,
        ws_eval,
        drivers,
        summaries: &summaries,
        insp,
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
        slug: insp.slug.clone(),
        title: insp.manifest.title.clone(),
        source_sha256: insp.source_sha256.clone(),
        manifest_sha256: insp.manifest_sha256.clone(),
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
        return render_empty_manuscript_page(ws, active_thread, &summaries, opts.msg, err, chrome);
    };

    let owned_insp;
    let insp = match opts.precomputed_insp.filter(|i| i.slug == slug) {
        Some(i) => i,
        None => match inspect_manuscript(ws, ws_eval, slug) {
            Ok(i) => {
                owned_insp = i;
                &owned_insp
            }
            Err(e) => {
                let err_msg = if !summaries.iter().any(|s| s.slug == slug)
                    && !ws
                        .root
                        .join("manuscripts")
                        .join(slug)
                        .join("paper.toml")
                        .exists()
                {
                    format!("Manuscript `{slug}` not found.")
                } else {
                    format!("Could not load manuscript `{slug}`: {e:#}")
                };
                return render_empty_manuscript_page(
                    ws,
                    active_thread,
                    &summaries,
                    opts.msg,
                    Some(&err_msg),
                    chrome,
                );
            }
        },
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
        insp,
        stash: &stash,
        opts: &view_opts,
        mode,
        csrf_token,
    });

    let global_fmt = load_global_manuscript_format();
    let inherited_fmt =
        resolve_manuscript_format(&global_fmt, ws.config.manuscript_format.as_ref(), None);
    let dialogs_html =
        dialogs::render_manuscript_dialogs(ws, mode, csrf_token, insp, &inherited_fmt);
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
    let engine_str = if insp.manifest.engine == crate::manuscript::ManuscriptEngine::Typst {
        "typst"
    } else {
        "tex"
    };
    let body = format!(
        r##"<div class="ms-loom-shell ms-shell" id="ms-shell" data-ms-slug="{slug_esc}" data-ms-engine="{engine_str}" data-static-prefix="">
  <main class="ms-loom-main" id="ms-center">{center_html}</main>
  <div class="ms-gates-backdrop" id="ms-gates-backdrop"{drawer_hidden}></div>
  <div class="ms-gates-drawer" id="ms-right" role="complementary" aria-modal="false" tabindex="-1"{drawer_hidden} aria-label="Publication gates">{right_html}</div>
</div>
{dialogs_html}
{report_modal_html}
<script type="application/json" id="autocrank-manuscript-config">{boot_cfg}</script>
<script src="/assets/js/referee-modal.js" defer></script>
<script src="/assets/js/manuscript-editor.js" defer></script>
<script src="/assets/js/manuscript.js" defer></script>
<script src="/assets/js/manuscript-audit.js" defer></script>"##,
        slug_esc = escape_html(slug),
    );

    let title = format!("{} \u{00b7} Manuscript", insp.manifest.title);
    page_shell(ws, active_thread, "manuscript", &title, chrome, &body)
}

pub(super) struct ManuscriptCiteTarget {
    pub(super) source_id: String,
    pub(super) cite_key: String,
    pub(super) fallback_cite_key: Option<String>,
    pub(super) title: String,
    pub(super) is_spool: bool,
}

pub(super) fn collect_manuscript_cite_targets(ws: &Workspace) -> Vec<ManuscriptCiteTarget> {
    let mut out = Vec::new();
    for (sid, src) in &ws.library.index.sources {
        let cite_key = src
            .bibtex
            .as_deref()
            .and_then(|b| {
                crate::bibtex::extract_bibtex_cite_keys(b)
                    .into_iter()
                    .next()
            })
            .unwrap_or_else(|| sid.clone());
        out.push(ManuscriptCiteTarget {
            source_id: sid.clone(),
            cite_key,
            fallback_cite_key: None,
            title: src.citation.clone(),
            is_spool: false,
        });
    }
    for (mount, m) in &ws.spools.config.spools {
        let default_key = format!("spool-{}", m.pack_name);
        let default_title = format!("@{} ({} v{})", mount, m.pack_name, m.version);
        let (cite_key, title) = match cached_spool_cite_meta(&m.file_sha256) {
            Some((ck, cit_opt)) => (ck, cit_opt.unwrap_or(default_title)),
            None => (default_key.clone(), default_title),
        };
        let fallback_cite_key = (cite_key != default_key).then_some(default_key);
        out.push(ManuscriptCiteTarget {
            source_id: mount.clone(),
            cite_key,
            fallback_cite_key,
            title,
            is_spool: true,
        });
    }
    out
}

type SpoolCiteMeta = (String, Option<String>);
type SpoolCiteCache = std::collections::HashMap<String, SpoolCiteMeta>;

fn cached_spool_cite_meta(file_sha256: &str) -> Option<SpoolCiteMeta> {
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<SpoolCiteCache>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(SpoolCiteCache::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(file_sha256)
    {
        return Some(hit.clone());
    }
    let blob_path = crate::spool::find_hydrated_spool_blob(file_sha256)?;
    let meta = crate::spool::SpoolReader::inspect_blob_manifest_only(&blob_path)
        .ok()
        .map(|info| {
            let cite_key = info.manifest.effective_cite_key();
            let citation = info.manifest.citation.filter(|s| !s.trim().is_empty());
            (cite_key, citation)
        })?;
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 256 {
            guard.clear();
        }
        guard.insert(file_sha256.to_string(), meta.clone());
    }
    Some(meta)
}

pub(super) fn render_ms_flash(err: Option<&str>, msg: Option<&str>) -> String {
    match (err, msg) {
        (Some(e), _) if !e.is_empty() => format!(
            r#"<div class="ms-flash is-err" role="alert">{}</div>"#,
            escape_html(e)
        ),
        (_, Some(m)) if !m.is_empty() => format!(
            r#"<div class="ms-flash is-ok" role="status">{}</div>"#,
            escape_html(m)
        ),
        _ => String::new(),
    }
}

fn render_empty_manuscript_page(
    ws: &Workspace,
    active_thread: &ThreadData,
    summaries: &[ManuscriptSummary],
    msg: Option<&str>,
    err: Option<&str>,
    chrome: PageChrome<'_>,
) -> String {
    let mode = chrome.mode;
    let flash = render_ms_flash(err, msg);
    let existing_html = if summaries.is_empty() {
        String::new()
    } else {
        let mut links = String::new();
        let th_esc = escape_html(&active_thread.slug);
        for s in summaries {
            let slug_esc = escape_html(&s.slug);
            let title_esc = escape_html(&s.title);
            let href = if mode.is_static_export() {
                format!("/manuscript/{slug_esc}")
            } else {
                format!("/manuscript/{slug_esc}?t={th_esc}")
            };
            links.push_str(&format!(
                r#"<a class="btn ms-xs" href="{href}">{title_esc} <span class="mono subtle">({slug_esc})</span></a>"#
            ));
        }
        format!(
            r#"<div class="ms-empty-existing"><div class="small muted">Existing manuscripts</div><div class="ms-empty-links">{links}</div></div>"#
        )
    };
    let submit_lbl = if summaries.is_empty() {
        "Create first manuscript"
    } else {
        "Create manuscript"
    };
    let form_html = if mode.is_read_only() {
        if summaries.is_empty() {
            r#"<p class="muted">No manuscripts have been created in this workspace yet.</p>"#
                .to_string()
        } else {
            r#"<p class="muted">Select an existing manuscript above.</p>"#.to_string()
        }
    } else {
        dialogs::render_new_manuscript_form(
            ws,
            chrome.csrf_token,
            "form-stack ms-empty-form",
            "auto-derived from title",
            None,
            submit_lbl,
        )
    };
    let body = format!(
        r#"<main class="ms-empty-stage">
  {flash}
  <div class="ms-empty-card">
    <h1>Manuscripts</h1>
    <p class="muted">Assemble verified cards across threads into a structured LaTeX or Typst paper with inline prose, hash-tracked card sync, offline prechecks, and blind seam audits.</p>
    {existing_html}
    {form_html}
  </div>
</main>"#
    );
    page_shell(ws, active_thread, "manuscript", "Manuscript", chrome, &body)
}
