use super::loom_beat::{BeatRenderCtx, DRAG_GRIP_SVG, render_card_beat, render_prose_beat};
use super::prose_render::CanvasRefMap;
use super::slab_editor::render_paper_header_block;
use super::tex::render_tex_view;
use crate::bibtex::extract_bibtex_cite_keys;
use crate::manuscript::{
    CardRenderMode, CardSyncState, ManuscriptHistorySummary, ManuscriptInspection,
    ManuscriptSummary, PaperItem, ProseStashFile, SlotAuditEval, compute_page_geometry,
    heading_kind_label,
};
use crate::markdown::escape_html;
use crate::web::types::AccessMode;
use crate::workspace::Workspace;
use std::collections::BTreeMap;

pub(super) struct LoomRenderCtx<'a> {
    pub ws: &'a Workspace,
    pub summaries: &'a [ManuscriptSummary],
    pub slot_evals: &'a BTreeMap<String, SlotAuditEval>,
    pub has_drivers: bool,
    pub issue_count: usize,
    pub has_gate_err: bool,
    pub mode: AccessMode,
    pub msg: Option<&'a str>,
    pub err: Option<&'a str>,
    pub history: &'a ManuscriptHistorySummary,
}

/// Build the compact JSON graph consumed by `manuscript-editor.js` (brackets, Ghost Beats, Pins,
/// dynamic dependency-chain fading), `manuscript-audit.js` (`\ref`/`\cite` autocomplete, `/ Jump` palette),
/// and `manuscript.js` (Split PDF click-card jump anchors).
pub(super) fn build_loom_graph_json(
    ws: &Workspace,
    insp: &ManuscriptInspection,
) -> serde_json::Value {
    let metas = insp.manifest.heading_metas();
    let sections: Vec<serde_json::Value> = insp
        .manifest
        .sections
        .iter()
        .enumerate()
        .map(|(si, sec)| {
            let meta = &metas[si];
            let item_keys: Vec<String> = sec
                .items
                .iter()
                .filter_map(|it| match it {
                    PaperItem::Card { .. } => it.effective_slot_id(),
                    PaperItem::Prose { prose, .. } => Some(format!("prose:{prose}")),
                })
                .collect();
            serde_json::json!({
                "id": sec.id,
                "num": meta.number,
                "level": meta.level,
                "appendix": sec.appendix,
                "title": sec.title,
                "itemKeys": item_keys,
            })
        })
        .collect();

    let mut primary_by_card: BTreeMap<&str, &str> = BTreeMap::new();
    for (sid, s) in &insp.slots {
        if s.mode != CardRenderMode::Proof {
            primary_by_card
                .entry(s.card_ref.as_str())
                .or_insert(sid.as_str());
        }
    }

    let mut slots_json = Vec::new();
    for sec in &insp.manifest.sections {
        for (ii, it) in sec.items.iter().enumerate() {
            let Some(slot_id) = it.effective_slot_id() else {
                continue;
            };
            let Some(s) = insp.slots.get(&slot_id) else {
                continue;
            };
            let dep_slots: Vec<&str> = s
                .direct_deps
                .iter()
                .filter_map(|d| primary_by_card.get(d.as_str()).copied())
                .collect();
            let ooo_refs = insp
                .out_of_order_deps
                .get(&s.card_ref)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let miss_refs = insp
                .missing_deps
                .get(&s.card_ref)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let ooo_slots: Vec<&str> = ooo_refs
                .iter()
                .filter_map(|d| primary_by_card.get(d.as_str()).copied())
                .collect();
            let preview_src = if !s.current_statement_tex.trim().is_empty() {
                s.current_statement_tex.as_str()
            } else {
                s.fresh_statement_tex.as_str()
            };
            slots_json.push(serde_json::json!({
                "slot": s.slot,
                "cardRef": s.card_ref,
                "envLabel": s.env_label,
                "num": s.display_number,
                "title": s.effective_title,
                "labelKey": s.label_key,
                "mode": s.mode.as_str(),
                "secId": sec.id,
                "container": format!("sec:{}", sec.id),
                "index": ii,
                "state": match s.state {
                    CardSyncState::Synced => "synced",
                    CardSyncState::CleanUpdate => "updated",
                    CardSyncState::LocalConflict => "conflict",
                    CardSyncState::LocalOverride => "override",
                    CardSyncState::MissingCard => "missing",
                },
                "depSlots": dep_slots,
                "outOfOrderSlots": ooo_slots,
                "outOfOrderRefs": ooo_refs,
                "missingDeps": miss_refs,
                "stmtTex": preview_src,
            }));
        }
    }

    let mut cite_keys: Vec<serde_json::Value> = Vec::new();
    for (sid, src) in &ws.library.index.sources {
        let key = src
            .bibtex
            .as_deref()
            .and_then(|b| extract_bibtex_cite_keys(b).into_iter().next())
            .unwrap_or_else(|| sid.clone());
        cite_keys.push(serde_json::json!({
            "key": key,
            "sourceId": sid,
            "title": src.citation,
        }));
    }
    for (mount, m) in &ws.spools.config.spools {
        let (key, title) =
            if let Ok(Some(reader)) = crate::spool::open_mounted_spool(&ws.spools, mount) {
                let mf = reader.manifest();
                let t = mf
                    .citation
                    .clone()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| format!("@{} ({} v{})", mount, m.pack_name, m.version));
                (mf.effective_cite_key(), t)
            } else {
                (
                    format!("spool-{}", m.pack_name),
                    format!("@{} ({} v{})", mount, m.pack_name, m.version),
                )
            };
        cite_keys.push(serde_json::json!({
            "key": key,
            "sourceId": format!("@{mount}"),
            "title": title,
        }));
    }

    serde_json::json!({
        "sections": sections,
        "slots": slots_json,
        "unplacedPool": insp.unplaced_pool,
        "pdfAnchors": insp.pdf_anchors,
        "citeKeys": cite_keys,
    })
}

fn engine_lang_labels(engine: crate::manuscript::ManuscriptEngine) -> (&'static str, &'static str) {
    if engine == crate::manuscript::ManuscriptEngine::Typst {
        ("Typst", "Typst")
    } else {
        ("TeX", "LaTeX")
    }
}

pub(super) fn render_loom_workspace(
    insp: &ManuscriptInspection,
    stash: &ProseStashFile,
    ctx: &LoomRenderCtx<'_>,
) -> String {
    let ro = ctx.mode.is_read_only();
    let slug_esc = escape_html(&insp.slug);
    let title_esc = escape_html(&insp.manifest.title);
    let (sub_ct, card_ct, prose_ct) = insp.manifest.count_blocks();
    let top_sec_ct = insp.manifest.top_level_section_count();
    let card_word = if card_ct == 1 { "card" } else { "cards" };
    let meta_line = format!(
        "{} &middot; {} &sect; &middot; {} sub &middot; {} {card_word} &middot; {} prose",
        escape_html(insp.manifest.engine.source_filename()),
        top_sec_ct,
        sub_ct,
        card_ct,
        prose_ct
    );

    let mut paper_opts = String::new();
    for s in ctx.summaries {
        let sel = if s.slug == insp.slug { " selected" } else { "" };
        paper_opts.push_str(&format!(
            r#"<option value="{v}"{sel}>{v}</option>"#,
            v = escape_html(&s.slug)
        ));
    }
    let (lang, _) = engine_lang_labels(insp.manifest.engine);
    let header_edit_btns = if ro {
        String::new()
    } else {
        format!(
            r#"<button type="button" class="btn ms-xs ghost" data-ms-open-new="1" title="Create new manuscript">+ New</button><button type="button" class="btn ms-xs ghost" data-ms-open-format="1" title="Paper formatting and {lang} header">Format</button>"#
        )
    };

    let undo_seg = if ro {
        String::new()
    } else {
        let u_dis = if ctx.history.can_undo {
            ""
        } else {
            " disabled"
        };
        let r_dis = if ctx.history.can_redo {
            ""
        } else {
            " disabled"
        };
        let u_tip = ctx
            .history
            .undo_label
            .as_deref()
            .map(|l| format!("Undo: {l} (Ctrl+Z)"))
            .unwrap_or_else(|| "Undo (Ctrl+Z)".to_string());
        let r_tip = ctx
            .history
            .redo_label
            .as_deref()
            .map(|l| format!("Redo: {l} (Ctrl+Shift+Z)"))
            .unwrap_or_else(|| "Redo (Ctrl+Shift+Z)".to_string());
        format!(
            r##"<div class="ms-seg ms-undo-seg" role="group" aria-label="Undo and redo history">
  <button type="button" id="ms-undo-btn" class="mono" data-ms-undo="1" aria-label="{u_tip}" title="{u_tip}"{u_dis}>&#8630;</button>
  <button type="button" id="ms-redo-btn" class="mono" data-ms-redo="1" aria-label="{r_tip}" title="{r_tip}"{r_dis}>&#8631;</button>
</div>"##,
            u_tip = escape_html(&u_tip),
            r_tip = escape_html(&r_tip),
        )
    };

    let gates_badge = if ctx.issue_count > 0 {
        let tone = if ctx.has_gate_err { "err" } else { "warn" };
        format!(
            r#" <span class="ms-st {tone} tabular">{}</span>"#,
            ctx.issue_count
        )
    } else {
        r#" <span class="ms-dot ok"></span>"#.to_string()
    };
    let compile_btn = if ro {
        String::new()
    } else {
        r#"<button type="button" class="btn primary" id="ms-compile-btn" data-ms-compile="1" title="Compile manuscript source to paper.pdf">Compile</button>"#
            .to_string()
    };

    let banner_html = match (ctx.err, ctx.msg) {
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

    let missing_ct = insp
        .unplaced_pool
        .iter()
        .filter(|p| !p.needed_by_slots.is_empty())
        .count();
    let ghost_btn_cls = if missing_ct > 0 {
        " warn-quiet"
    } else {
        " ghost"
    };
    let ghost_lbl = if missing_ct > 0 {
        format!("Missing cards ({missing_ct})")
    } else if !insp.unplaced_pool.is_empty() {
        format!("Unplaced ({})", insp.unplaced_pool.len())
    } else {
        "Unplaced (0)".to_string()
    };

    let stash_ctrl = if stash.entries.is_empty() {
        String::new()
    } else {
        render_stash_popover(stash, ro)
    };

    let page_geom = compute_page_geometry(insp.manifest.engine, &insp.format);
    let geom_lbl_esc = escape_html(&page_geom.label);
    let page_measure_html = if ro {
        format!(r#"<span class="ms-paper-measure mono">{geom_lbl_esc}</span>"#)
    } else {
        format!(
            r#"<button type="button" class="ms-paper-measure mono" data-ms-open-format="1" title="Paper page width and margins (click to configure formatting)">{geom_lbl_esc}</button>"#
        )
    };
    let canvas_style = format!(
        "--ms-text-w:{}px;--ms-body-fs:{:.1}px",
        page_geom.text_width_px, page_geom.body_font_px
    );

    let paper_doc_html =
        render_loom_document(ctx.ws, insp, ctx.mode, ctx.slot_evals, ctx.has_drivers);
    let tex_pane_html = render_tex_view(insp, ctx.mode);
    let pdf_pane_html = render_split_pdf_pane(insp, ctx.mode);

    format!(
        r##"<div class="ms-center-head">
  <div class="ms-center-head-left">
    <div class="ms-title-wrap">
      <div class="ms-title-row">
        <h1>{title_esc}</h1>
        <select id="ms-paper-select" class="ms-sel-xs mono" data-static-prefix="" aria-label="Select manuscript">{paper_opts}</select>
        {header_edit_btns}
      </div>
      <div class="ms-center-meta mono">{meta_line}</div>
    </div>
  </div>
  <div class="ms-center-controls">
    {undo_seg}
    <div class="ms-jump-anchor">
      <input type="text" id="ms-quick-jump" class="ms-inp ms-jump-inp" placeholder="/ Jump to &sect;, card, label..." aria-label="Jump to section or card" autocomplete="off" />
      <div class="ms-jump-pop" id="ms-jump-pop" role="listbox" hidden></div>
    </div>
    <button type="button" class="btn" id="ms-gates-btn" data-ms-toggle-gates="1" aria-expanded="false" aria-controls="ms-right" title="Open publication gates (Checks, Manuscript audit, Export)">Gates{gates_badge}</button>
    {compile_btn}
  </div>
</div>
{banner_html}
<div class="ms-ws-bar">
  <div class="ms-ws-left">
    <div class="ms-seg ms-seg-xs" id="ms-loom-mode-seg" role="group" aria-label="Manuscript display mode">
      <button type="button" class="is-active" data-ms-loom-mode="fisheye" aria-pressed="true" title="Expand the active section and collapse others">Focus section</button>
      <button type="button" data-ms-loom-mode="all" aria-pressed="false" title="Expand every section">All sections</button>
    </div>
    <div class="ms-ghost-anchor">
      <button type="button" class="btn ms-xs{ghost_btn_cls}" id="ms-ghosts-btn" data-ms-toggle-ghosts="1" aria-expanded="false" title="Show unplaced workspace cards and missing prerequisites inline">{ghost_lbl} &#9662;</button>
      <div class="ms-ghost-pop" id="ms-ghost-pop" hidden></div>
    </div>
    <button type="button" class="btn ms-xs ghost is-toggled" id="ms-indent-btn" data-ms-toggle-indent="1" aria-pressed="true" title="Indent section bodies and nested subsections">Indent &sect;</button>
    <button type="button" class="btn ms-xs ghost" id="ms-fade-btn" data-ms-toggle-fade="1" aria-pressed="false" title="Dim unrelated sections and cards while a card is focused (Esc clears)">Focus dim</button>
    {stash_ctrl}
  </div>
  <div class="ms-ws-right">
    {page_measure_html}
    <button type="button" class="btn ms-xs ghost" id="ms-width-btn" data-ms-cycle-width="1" title="Cycle column width or drag the paper edges (double-click edge to reset)">Width: Page</button>
    <button type="button" class="btn ms-xs ghost" id="ms-raw-toggle-btn" data-ms-toggle-raw="1" aria-pressed="false" title="Inspect or edit whole-file raw {lang} source">Raw {lang}</button>
    <button type="button" class="btn ms-xs" id="ms-split-pdf-btn" data-ms-toggle-pdf="1" aria-pressed="false" title="Open compiled PDF side-by-side">Split PDF</button>
  </div>
</div>
<div class="ms-move-banner" id="ms-move-banner" hidden>
  <span>Moving <strong id="ms-move-label"></strong>: click a collapsed section or insertion point below</span>
  <button type="button" class="ms-txt-act" data-ms-cancel-move="1">Cancel (Esc)</button>
</div>
<div class="ms-view-host" data-ms-panel="paper">
  <div class="ms-paper-stage" id="ms-paper-stage">
    <div class="ms-loom-pane">
      <div class="ms-pane-scroll ms-loom-scroll" id="ms-paper-scroll">
        <div class="ms-loom-canvas is-indented" id="ms-loom-canvas" style="{canvas_style}">
          <div class="ms-editor-sash is-left" data-ms-resize-editor="left" title="Drag to resize editor width &middot; double-click to reset to paper measure" aria-hidden="true"></div>
          <div class="ms-editor-sash is-right" data-ms-resize-editor="right" title="Drag to resize editor width &middot; double-click to reset to paper measure" aria-hidden="true"></div>
          <svg class="ms-loom-svg" id="ms-loom-svg" aria-hidden="true"></svg>
          <div class="ms-doc-canvas" id="ms-paper-doc" data-slug="{slug_esc}">{paper_doc_html}</div>
        </div>
      </div>
      <div class="ms-float-dock" id="ms-float-dock" hidden></div>
    </div>
    <div class="ms-split-sash" data-ms-resize-split="1" title="Drag to resize Split PDF &middot; double-click to reset 50/50" aria-hidden="true"></div>
    {pdf_pane_html}
  </div>
</div>
<div class="ms-view-host" data-ms-panel="tex" hidden>
  {tex_pane_html}
</div>"##
    )
}

fn render_stash_popover(stash: &ProseStashFile, ro: bool) -> String {
    let mut rows = String::new();
    for entry in &stash.entries {
        let preview_line = entry
            .text
            .lines()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("(empty snippet)");
        let acts = if ro {
            String::new()
        } else {
            format!(
                r#"<div class="ms-stash-acts"><button type="button" class="ms-txt-act" data-ms-restore-stash="{}">+ Restore</button><button type="button" class="ms-txt-act" data-ms-ask-delete-stash="{}" aria-label="Delete stashed prose" title="Delete stashed prose">&times;</button></div>"#,
                escape_html(&entry.id),
                escape_html(&entry.id),
            )
        };
        rows.push_str(&format!(
            r#"<div class="ms-stash-row"><div class="ms-stash-text"><div class="truncate" title="{prev}">{prev}</div><div class="ms-stash-meta truncate">From {from}</div></div>{acts}</div>"#,
            prev = escape_html(preview_line),
            from = escape_html(&entry.from_section),
        ));
    }
    format!(
        r##"<div class="ms-stash-anchor">
  <button type="button" class="btn ms-xs ghost" id="ms-stash-btn" data-ms-toggle-stash="1" aria-expanded="false" title="View and restore removed prose snippets">Stash ({}) &#9662;</button>
  <div class="ms-stash-pop" id="ms-stash-pop" hidden>
    <div class="ms-pop-head mono">STASHED PROSE ({})</div>
    {rows}
  </div>
</div>"##,
        stash.entries.len(),
        stash.entries.len()
    )
}

fn render_split_pdf_pane(insp: &ManuscriptInspection, mode: AccessMode) -> String {
    let ro = mode.is_read_only();
    let slug_esc = escape_html(&insp.slug);
    let stale_badge = if insp.has_pdf && insp.pdf_is_stale {
        r#"<span class="ms-st warn mono" id="ms-pdf-stale-badge">stale</span>"#
    } else {
        r#"<span class="ms-st warn mono" id="ms-pdf-stale-badge" hidden>stale</span>"#
    };
    let recompile_btn = if ro {
        String::new()
    } else {
        r#"<button type="button" class="btn ms-xs primary" data-ms-compile="1" title="Recompile paper.pdf from latest manuscript source">Recompile</button>"#
            .to_string()
    };
    let open_tab = if insp.has_pdf {
        format!(
            r#"<a class="btn ms-xs ghost" id="ms-pdf-open-tab" href="/manuscript/{slug_esc}/pdf" target="_blank" rel="noopener" title="Open compiled paper.pdf in a new browser tab">Open &nearr;</a>"#
        )
    } else {
        String::new()
    };
    let pdf_src_attr = if insp.has_pdf {
        format!(r#" data-pdf-src="/manuscript/{slug_esc}/pdf""#)
    } else {
        String::new()
    };
    let empty_hint = if ro {
        "No compiled PDF is present for this manuscript."
    } else {
        "No compiled PDF yet. Click Compile to build paper.pdf."
    };
    let empty_hidden = if insp.has_pdf { " hidden" } else { "" };

    format!(
        r##"<aside class="ms-pdf-pane" id="ms-split-pdf-pane" hidden aria-label="Compiled PDF preview">
  <div class="ms-pdf-bar">
    <div class="ms-pdf-bar-left">
      <span class="mono subtle">PDF &middot; paper.pdf</span>
      {stale_badge}
      <span class="mono subtle ms-pdf-loc" id="ms-pdf-loc"></span>
    </div>
    <div class="ms-pdf-bar-right">
      <button type="button" class="btn ms-xs ghost is-toggled" id="ms-pdf-follow-btn" data-ms-pdf-follow="1" aria-pressed="true" title="Automatically jump PDF preview when clicking cards or sections">Follow selection</button>
      {recompile_btn}
      {open_tab}
      <button type="button" class="btn ms-xs ghost" data-ms-toggle-pdf="1" aria-label="Close Split PDF" title="Close Split PDF">&times;</button>
    </div>
  </div>
  <div class="pdf-stage ms-pdf-stage" id="ms-pdf-stage"{pdf_src_attr} data-pdf-ready="1">
    <div class="ms-pdf-empty" id="ms-pdf-empty"{empty_hidden}><div class="muted">{empty_hint}</div></div>
  </div>
</aside>"##
    )
}

fn render_item_seam(ro: bool, ckey: &str, idx: usize, level: u8, empty_hint: bool) -> String {
    if ro {
        return String::new();
    }
    let ck = escape_html(ckey);
    let hint_cls = if empty_hint { " is-empty-hint" } else { "" };
    let sub_btn = match level {
        1 => format!(
            r#"<button type="button" class="ms-seam-btn" data-ms-split-heading="{ck}|{idx}|2" title="Split here with a new subsection heading">+ Subsection</button>"#
        ),
        2 => format!(
            r#"<button type="button" class="ms-seam-btn" data-ms-split-heading="{ck}|{idx}|2" title="Split here with a new subsection heading">+ Subsection</button><button type="button" class="ms-seam-btn" data-ms-split-heading="{ck}|{idx}|3" title="Split here with a new subsubsection heading">+ Subsubsection</button>"#
        ),
        _ => format!(
            r#"<button type="button" class="ms-seam-btn" data-ms-split-heading="{ck}|{idx}|3" title="Split here with a new subsubsection heading">+ Subsubsection</button>"#
        ),
    };
    format!(
        r#"<div class="ms-prose-seam{hint_cls}" data-ms-drop-seam="{ck}|{idx}"><div class="ms-prose-seam-line"></div><div class="ms-prose-seam-acts"><button type="button" class="ms-seam-btn" data-ms-insert-prose="{ck}|{idx}" title="Insert a new prose block here">+ Prose</button>{sub_btn}</div></div>"#
    )
}

fn render_sec_seam(ro: bool, sec_idx: usize) -> String {
    if ro {
        return String::new();
    }
    format!(
        r#"<div class="ms-prose-seam is-sec-seam" data-ms-sec-seam="{sec_idx}"><div class="ms-prose-seam-line"></div><div class="ms-prose-seam-acts"><button type="button" class="ms-seam-btn" data-ms-insert-sec="{sec_idx}" title="Insert a new top-level section here">+ Section</button></div></div>"#
    )
}

fn render_loom_document(
    ws: &Workspace,
    insp: &ManuscriptInspection,
    mode: AccessMode,
    slot_evals: &BTreeMap<String, SlotAuditEval>,
    has_drivers: bool,
) -> String {
    let ro = mode.is_read_only();
    let metas = insp.manifest.heading_metas();
    let ref_map = CanvasRefMap::build(ws, insp, mode);

    let mut primary_slot_by_card: BTreeMap<String, String> = BTreeMap::new();
    let mut deferred_proof_by_card: BTreeMap<String, String> = BTreeMap::new();
    let mut used_by_by_card: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for (sid, s) in &insp.slots {
        if s.mode == CardRenderMode::Proof {
            deferred_proof_by_card
                .entry(s.card_ref.clone())
                .or_insert_with(|| sid.clone());
        } else {
            primary_slot_by_card
                .entry(s.card_ref.clone())
                .or_insert_with(|| sid.clone());
        }
    }
    for (sid, s) in &insp.slots {
        if s.mode == CardRenderMode::Proof {
            continue;
        }
        for dep in &s.direct_deps {
            let list = used_by_by_card.entry(dep.clone()).or_default();
            if !list.contains(sid) {
                list.push(sid.clone());
            }
        }
    }

    let bctx = BeatRenderCtx {
        insp,
        mode,
        slot_evals,
        has_drivers,
        primary_slot_by_card: &primary_slot_by_card,
        deferred_proof_by_card: &deferred_proof_by_card,
        used_by_by_card: &used_by_by_card,
        refs: &ref_map,
    };

    let (lang, lang_full) = engine_lang_labels(insp.manifest.engine);

    let mut out = render_paper_header_block(insp, mode, &ref_map);
    out.push_str(&render_sec_seam(ro, 0));

    for (si, sec) in insp.manifest.sections.iter().enumerate() {
        let meta = &metas[si];
        let lvl = meta.level;
        let kind_lbl = heading_kind_label(lvl);
        let sid_esc = escape_html(&sec.id);
        let title_esc = escape_html(&sec.title);
        let num_esc = escape_html(&meta.number);
        let ckey = format!("sec:{}", sec.id);

        // Compute section-level status badges for Fisheye rib and section header.
        let mut card_ct = 0usize;
        let mut prose_ct = 0usize;
        let mut sec_miss = 0usize;
        let mut sec_err = false;
        let mut sec_warn = false;
        for it in &sec.items {
            match it {
                PaperItem::Prose { .. } => prose_ct += 1,
                PaperItem::Card { .. } => {
                    card_ct += 1;
                    if let Some(sid) = it.effective_slot_id()
                        && let Some(s) = insp.slots.get(&sid)
                    {
                        let m_ct = insp.missing_deps.get(&s.card_ref).map_or(0, Vec::len);
                        let o_ct = insp.out_of_order_deps.get(&s.card_ref).map_or(0, Vec::len);
                        sec_miss += m_ct;
                        if matches!(
                            s.state,
                            CardSyncState::LocalConflict | CardSyncState::MissingCard
                        ) || o_ct > 0
                        {
                            sec_err = true;
                        } else if s.state == CardSyncState::CleanUpdate || m_ct > 0 {
                            sec_warn = true;
                        }
                    }
                }
            }
        }

        let rib_tone = if sec_err {
            " has-err"
        } else if sec_warn {
            " has-warn"
        } else {
            ""
        };
        let rib_grip = if ro {
            String::new()
        } else {
            format!(
                r#"<span class="ms-drag-grip ms-rib-grip" data-ms-ptr-drag="sec|{si}" data-ms-drag-title="&sect;{num_esc} {title_esc}" title="Drag section subtree">{DRAG_GRIP_SVG}</span>"#
            )
        };
        let subtree_card_ct: usize = insp.manifest.sections[si..meta.subtree_end]
            .iter()
            .map(|s| {
                s.items
                    .iter()
                    .filter(|it| matches!(it, PaperItem::Card { .. }))
                    .count()
            })
            .sum();
        let rib_count_lbl = if subtree_card_ct > 0 {
            format!(
                "{subtree_card_ct} {}",
                if subtree_card_ct == 1 {
                    "card"
                } else {
                    "cards"
                }
            )
        } else if prose_ct > 0 {
            format!("{prose_ct} prose")
        } else {
            "empty".to_string()
        };
        let rib_html = format!(
            r#"<div class="ms-rib-row{rib_tone}" role="button" tabindex="0" aria-expanded="false" data-ms-rib="{sid_esc}" data-ms-drop-sec="{sid_esc}" data-loom-sec-folded="{sid_esc}" title="Expand section" hidden>
  <div class="ms-rib-left">{rib_grip}<span class="ms-rib-num mono">&sect;{num_esc}</span><span class="ms-rib-title">{title_esc}</span></div>
  <div class="ms-rib-right"><span class="mono subtle">{rib_count_lbl}</span><span class="ms-rib-hover-act mono">Open</span></div>
</div>"#
        );

        let title_ctrl = if ro {
            format!(r#"<span class="ms-sec-title-ro">{title_esc}</span>"#)
        } else {
            format!(
                r#"<input type="text" class="ms-sec-title-inp" value="{title_esc}" data-ms-sec-title="{sid_esc}" data-ms-can-promote="{}" data-ms-can-demote="{}" aria-label="{kind_lbl} title" title="Rename {kind_lbl} · Alt+Shift+Right to demote · Alt+Shift+Left to promote" />"#,
                if meta.can_promote { "1" } else { "0" },
                if meta.can_demote { "1" } else { "0" },
            )
        };
        let miss_chip = if sec_miss > 0 {
            format!(
                r#"<button type="button" class="ms-txt-act warn mono" data-ms-show-missing="1" title="Show missing prerequisite cards inline">{sec_miss} missing</button>"#
            )
        } else {
            String::new()
        };
        let sec_acts = if ro {
            format!(
                r#"<div class="ms-sec-acts"><button type="button" class="ms-txt-act ms-full-only" data-ms-focus-rib="{sid_esc}" title="Switch to Focus section on this section">Focus &sect;{num_esc}</button></div>"#
            )
        } else {
            let child_ct = meta.subtree_end.saturating_sub(si + 1);
            let next_lvl = (lvl + 1).min(3);
            let sub_lbl = if lvl == 1 { "+ Sub" } else { "+ Subsub" };
            format!(
                r#"<div class="ms-sec-acts">
  <button type="button" class="ms-txt-act ms-full-only" data-ms-focus-rib="{sid_esc}" title="Switch to Focus section on this section">Focus &sect;{num_esc}</button>
  <button type="button" class="ms-txt-act" data-ms-sec-unfurl="{sid_esc}" title="Edit all fenced prose and card blocks in this section as {lang_full}">Section {lang}</button>
  <button type="button" class="ms-txt-act" data-ms-insert-prose="{ckey}|{item_len}" title="Append a prose block at the end of this section">+ Prose</button>
  <button type="button" class="ms-txt-act" data-ms-add-child="{sid_esc}|{next_lvl}" title="Add a nested subsection inside this section">{sub_lbl}</button>
  <button type="button" class="ms-txt-act" data-ms-ask-del-sec="{sid_esc}" data-ms-title="{title_esc}" data-ms-level="{lvl}" data-ms-child-ct="{child_ct}" data-ms-prose-ct="{prose_ct}" data-ms-card-ct="{card_ct}" aria-label="Remove {kind_lbl}" title="Remove {kind_lbl}">&times;</button>
</div>"#,
                item_len = sec.items.len(),
            )
        };

        let sec_grip = if ro {
            String::new()
        } else {
            format!(
                r#"<span class="ms-drag-grip" data-ms-ptr-drag="sec|{si}" data-ms-drag-title="&sect;{num_esc} {title_esc}" title="Drag section subtree">{DRAG_GRIP_SVG}</span>"#
            )
        };

        let mut items_html = String::new();
        if sec.items.is_empty() {
            items_html.push_str(&render_item_seam(ro, &ckey, 0, lvl, true));
        } else {
            for (ii, it) in sec.items.iter().enumerate() {
                items_html.push_str(&render_item_seam(ro, &ckey, ii, lvl, false));
                match it {
                    PaperItem::Prose {
                        prose,
                        label,
                        setup,
                        ..
                    } => {
                        items_html.push_str(&render_prose_beat(
                            &bctx,
                            &ckey,
                            ii,
                            prose,
                            label.as_deref(),
                            *setup,
                        ));
                    }
                    PaperItem::Card { .. } => {
                        if let Some(slot_id) = it.effective_slot_id()
                            && let Some(slot) = insp.slots.get(&slot_id)
                        {
                            items_html.push_str(&render_card_beat(&bctx, &ckey, ii, slot));
                        }
                    }
                }
            }
            items_html.push_str(&render_item_seam(ro, &ckey, sec.items.len(), lvl, false));
        }

        let sec_tex_host = if ro {
            String::new()
        } else {
            render_section_tex_host(insp, sec)
        };

        let app_cls = if sec.appendix { " is-appendix" } else { "" };
        out.push_str(&format!(
            r##"<section class="ms-sec-block ms-sec-wrap is-lvl-{lvl}{app_cls}" id="ms-sec-{sid_esc}" data-ms-sec-id="{sid_esc}" data-ms-sec-idx="{si}">
  {rib_html}
  <div class="ms-sec-head">
    <div class="ms-sec-head-left">{sec_grip}<button type="button" class="ms-sec-num mono" data-ms-collapse-sec="{sid_esc}" title="Collapse section"><span class="ms-sec-chev" aria-hidden="true">&#9662;</span>&sect;{num_esc}</button>{title_ctrl}{miss_chip}</div>
    {sec_acts}
  </div>
  {sec_tex_host}
  <div class="ms-sec-body" data-ms-item-list="{ckey}">{items_html}</div>
</section>"##,
        ));
        out.push_str(&render_sec_seam(ro, si + 1));
    }

    if insp.manifest.sections.is_empty() {
        let add_btn = if ro {
            String::new()
        } else {
            r#"<button type="button" class="btn primary" data-ms-insert-sec="0">+ Add first section</button>"#
                .to_string()
        };
        out.push_str(&format!(
            r#"<div class="ms-empty-note muted">This manuscript has no sections yet. {add_btn}</div>"#
        ));
    }
    out
}

fn render_section_tex_host(
    insp: &ManuscriptInspection,
    sec: &crate::manuscript::PaperSection,
) -> String {
    let sid_esc = escape_html(&sec.id);
    let is_typst = insp.manifest.engine == crate::manuscript::ManuscriptEngine::Typst;
    let lang = if is_typst { "Typst" } else { "TeX" };
    let pfx = insp.manifest.engine.comment_prefix();
    let proof_sep = if is_typst { "proof" } else { "\\begin{proof}" };
    let mut blocks = String::new();
    for it in &sec.items {
        match it {
            PaperItem::Prose { prose, .. } => {
                let raw = insp
                    .parsed
                    .prose_blocks
                    .get(prose)
                    .map(|p| p.text.as_str())
                    .unwrap_or("");
                let pid_esc = escape_html(prose);
                blocks.push_str(&format!(
                    r#"<div class="ms-sec-tex-blk" data-ms-stex-kind="prose" data-ms-stex-id="{pid_esc}">
  <div class="ms-fence-sep mono"><span class="subtle">{pfx} autocrank:prose {pid_esc}</span><span class="subtle">prose</span></div>
  <textarea class="ms-tex-ta mono" data-ms-stex-field="text" rows="3" spellcheck="false">{}</textarea>
</div>"#,
                    escape_html(raw)
                ));
            }
            PaperItem::Card { .. } => {
                if let Some(slot_id) = it.effective_slot_id()
                    && let Some(slot) = insp.slots.get(&slot_id)
                {
                    let slot_esc = escape_html(&slot.slot);
                    let hdr = format!(
                        "{pfx} autocrank:begin {} ({} {})",
                        escape_html(&slot.slot),
                        escape_html(&slot.env_label),
                        escape_html(&slot.display_number)
                    );
                    if slot.raw_wrapper_fallback {
                        let raw_body = insp
                            .parsed
                            .card_blocks
                            .get(&slot.slot)
                            .map(|b| b.body.as_str())
                            .unwrap_or("");
                        blocks.push_str(&format!(
                            r#"<div class="ms-sec-tex-blk" data-ms-stex-kind="card" data-ms-stex-id="{slot_esc}">
  <div class="ms-fence-sep mono"><span class="t-live">{hdr}</span><span class="subtle">custom wrapper</span></div>
  <textarea class="ms-tex-ta mono" data-ms-stex-field="raw_body" rows="4" spellcheck="false">{}</textarea>
</div>"#,
                            escape_html(raw_body)
                        ));
                    } else {
                        let stmt_ta = if slot.mode != CardRenderMode::Proof {
                            format!(
                                r#"<textarea class="ms-tex-ta mono" data-ms-stex-field="statement" rows="3" spellcheck="false">{}</textarea>"#,
                                escape_html(&slot.current_statement_tex)
                            )
                        } else {
                            String::new()
                        };
                        let proof_ta = if slot.mode != CardRenderMode::Statement {
                            format!(
                                r#"<div class="ms-fence-sep mono is-sub"><span class="subtle">{proof_sep}</span></div>
  <textarea class="ms-tex-ta mono" data-ms-stex-field="proof" rows="4" spellcheck="false">{}</textarea>"#,
                                escape_html(&slot.current_proof_tex)
                            )
                        } else {
                            String::new()
                        };
                        blocks.push_str(&format!(
                            r#"<div class="ms-sec-tex-blk" data-ms-stex-kind="card" data-ms-stex-id="{slot_esc}">
  <div class="ms-fence-sep mono"><span class="t-live">{hdr}</span><span class="subtle">{}</span></div>
  {stmt_ta}{proof_ta}
</div>"#,
                            slot.mode.as_str()
                        ));
                    }
                }
            }
        }
    }
    if blocks.is_empty() {
        blocks.push_str(r#"<div class="small muted ms-sec-tex-empty">No prose or card blocks in this section yet.</div>"#);
    }
    format!(
        r##"<div class="ms-sec-tex-wrap" data-ms-sec-tex="{sid_esc}" hidden>
  {blocks}
  <div class="ms-prose-edit-bar ms-sec-tex-foot">
    <span class="small subtle">Structured fenced blocks &middot; saves atomically to {}</span>
    <div class="ms-prose-edit-acts">
      <button type="button" class="btn ms-xs ghost" data-ms-sec-unfurl="{sid_esc}" title="Close Section {lang} without saving">Cancel</button>
      <button type="button" class="btn ms-xs primary" data-ms-sec-tex-save="{sid_esc}" title="Save all prose and card edits in this section">Save section {lang}</button>
    </div>
  </div>
</div>"##,
        escape_html(insp.manifest.engine.source_filename())
    )
}
