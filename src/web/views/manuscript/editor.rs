use super::slab_editor::{render_paper_header_block, render_slot_audit_bar};
use super::tex::{render_pdf_view, render_tex_view};
use crate::manuscript::{
    CardRenderMode, CardSlotInspection, CardSyncState, ManuscriptInspection,
    ManuscriptPrecheckReport, ManuscriptSummary, PaperItem, SlotAuditEval, compute_page_geometry,
    heading_kind_label, make_proof_sketch,
};
use crate::markdown::{escape_html, render_markdown_with_math};
use crate::web::state::AccessMode;
use std::collections::BTreeMap;

const DRAG_GRIP_SVG: &str = r#"<svg class="ms-grip-svg" width="10" height="14" viewBox="0 0 10 14" fill="currentColor" aria-hidden="true"><circle cx="3" cy="3" r="1.15"/><circle cx="7" cy="3" r="1.15"/><circle cx="3" cy="7" r="1.15"/><circle cx="7" cy="7" r="1.15"/><circle cx="3" cy="11" r="1.15"/><circle cx="7" cy="11" r="1.15"/></svg>"#;

/// Convert lightweight LaTeX prose markup outside math spans (`\textbf{}`, `\emph{}`, `\textit{}`,
/// `\texttt{}`, `\cite{}`, `\ref{}`, `\eqref{}`, and non-breaking `~`) into clean Markdown before
/// running `render_markdown_with_math` so the Paper canvas renders typeset prose cleanly.
pub(crate) fn render_tex_prose_preview(input: &str) -> String {
    let converted = tex_prose_to_markdown_outside_math(input);
    render_markdown_with_math(&converted)
}

fn tex_prose_to_markdown_outside_math(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = String::with_capacity(input.len() + 16);
    let mut text_buf = String::new();
    let mut i = 0usize;

    let flush = |buf: &mut String, dst: &mut String| {
        if !buf.is_empty() {
            dst.push_str(&convert_tex_prose_chunk(buf));
            buf.clear();
        }
    };

    while i < bytes.len() {
        if i + 1 < bytes.len() && bytes[i] == b'$' && bytes[i + 1] == b'$' {
            flush(&mut text_buf, &mut out);
            let start = i;
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'$' && bytes[i + 1] == b'$') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push_str(&input[start..i]);
            continue;
        }
        if bytes[i] == b'$' && (i == 0 || bytes[i - 1] != b'\\') {
            flush(&mut text_buf, &mut out);
            let start = i;
            i += 1;
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                    continue;
                }
                if bytes[i] == b'$' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            out.push_str(&input[start..i]);
            continue;
        }
        if bytes[i] == b'\\'
            && i + 1 < bytes.len()
            && (bytes[i + 1] == b'(' || bytes[i + 1] == b'[')
        {
            let close = if bytes[i + 1] == b'(' { b')' } else { b']' };
            flush(&mut text_buf, &mut out);
            let start = i;
            i += 2;
            while i + 1 < bytes.len() {
                if bytes[i] == b'\\' && bytes[i + 1] == close {
                    i += 2;
                    break;
                }
                i += 1;
            }
            out.push_str(&input[start..i]);
            continue;
        }
        let ch = input[i..].chars().next().unwrap_or(' ');
        text_buf.push(ch);
        i += ch.len_utf8();
    }
    flush(&mut text_buf, &mut out);
    out
}

fn convert_tex_prose_chunk(chunk: &str) -> String {
    let mut out = String::with_capacity(chunk.len());
    let mut rest = chunk;
    while !rest.is_empty() {
        let b = rest.as_bytes()[0];
        if b != b'\\' && b != b'{' && b != b'~' {
            let next_special = rest
                .as_bytes()
                .iter()
                .position(|&c| c == b'\\' || c == b'{' || c == b'~')
                .unwrap_or(rest.len());
            out.push_str(&rest[..next_special]);
            rest = &rest[next_special..];
            continue;
        }
        if b == b'\\' {
            let mut matched = false;
            for (cmd, open, close) in [
                ("\\textbf{", "**", "**"),
                ("\\emph{", "*", "*"),
                ("\\textit{", "*", "*"),
                ("\\texttt{", "`", "`"),
                ("\\cite{", "`[", "]`"),
                ("\\ref{", "`", "`"),
                ("\\eqref{", "`(", ")`"),
            ] {
                if let Some(after) = rest.strip_prefix(cmd)
                    && let Some(end_brace) = after.find('}')
                {
                    let inner = &after[..end_brace];
                    out.push_str(open);
                    if cmd == "\\texttt{" {
                        out.push_str(
                            &inner
                                .replace("\\_", "_")
                                .replace("\\%", "%")
                                .replace("\\#", "#")
                                .replace("\\&", "&"),
                        );
                    } else {
                        out.push_str(inner);
                    }
                    out.push_str(close);
                    rest = &after[end_brace + 1..];
                    matched = true;
                    break;
                }
            }
            if matched {
                continue;
            }
            let mut unescaped = false;
            for (esc, plain) in [
                ("\\textasciicircum{}", "^"),
                ("\\_", "_"),
                ("\\&", "&"),
                ("\\%", "%"),
                ("\\#", "#"),
            ] {
                if let Some(after) = rest.strip_prefix(esc) {
                    out.push_str(plain);
                    rest = after;
                    unescaped = true;
                    break;
                }
            }
            if unescaped {
                continue;
            }
        } else if b == b'{' {
            if let Some(after) = rest.strip_prefix("{[}") {
                out.push('[');
                rest = after;
                continue;
            }
            if let Some(after) = rest.strip_prefix("{]}") {
                out.push(']');
                rest = after;
                continue;
            }
        } else if let Some(after) = rest.strip_prefix('~') {
            out.push('\u{00A0}');
            rest = after;
            continue;
        }
        let ch = rest.chars().next().unwrap_or(' ');
        out.push(ch);
        rest = &rest[ch.len_utf8()..];
    }
    out
}

pub(super) struct CenterRenderCtx<'a> {
    pub summaries: &'a [ManuscriptSummary],
    pub pre: &'a ManuscriptPrecheckReport,
    pub slot_evals: &'a BTreeMap<String, SlotAuditEval>,
    pub has_drivers: bool,
    pub issue_count: usize,
    pub mode: AccessMode,
    pub msg: Option<&'a str>,
    pub err: Option<&'a str>,
}

pub(super) fn render_center_inner(insp: &ManuscriptInspection, ctx: CenterRenderCtx<'_>) -> String {
    let CenterRenderCtx {
        summaries,
        pre,
        slot_evals,
        has_drivers,
        issue_count,
        mode,
        msg,
        err,
    } = ctx;
    let ro = mode.is_read_only();
    let slug_esc = escape_html(&insp.slug);
    let (sub_ct, card_ct, prose_ct) = insp.manifest.count_blocks();
    let top_sec_ct = insp.manifest.top_level_section_count();
    let meta_line = format!(
        "{} &middot; {} sec &middot; {} sub &middot; {} cards &middot; {} prose",
        escape_html(insp.manifest.engine.source_filename()),
        top_sec_ct,
        sub_ct,
        card_ct,
        prose_ct
    );

    let mut paper_opts = String::new();
    for s in summaries {
        let sel = if s.slug == insp.slug { " selected" } else { "" };
        paper_opts.push_str(&format!(
            r#"<option value="{v}"{sel}>{v}</option>"#,
            v = escape_html(&s.slug)
        ));
    }
    let header_edit_btns = if ro {
        String::new()
    } else {
        r#"<button type="button" class="btn ms-xs ghost" data-ms-open-new="1" title="Create new manuscript">+ New</button><button type="button" class="btn ms-xs ghost" data-ms-open-format="1" title="Paper formatting and TeX header">Format</button>"#
            .to_string()
    };
    let compile_btn = if ro {
        String::new()
    } else {
        r#"<button type="button" class="btn primary" id="ms-compile-btn" data-ms-compile="1">Compile</button>"#
            .to_string()
    };
    let left_dot = if !insp.missing_dep_pool.is_empty() {
        r#"<span class="ms-dot warn ms-collapsed-only" title="Unplaced prerequisite cards"></span>"#
    } else {
        ""
    };
    let right_badge = if issue_count > 0 {
        let tone = if !pre.blockers.is_empty() || !insp.conflict_slots().is_empty() {
            "err"
        } else {
            "warn"
        };
        format!(r#"<span class="ms-st {tone} tabular ms-collapsed-only">{issue_count}</span>"#)
    } else {
        String::new()
    };

    let banner_html = match (err, msg) {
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

    let paper_doc_html = render_paper_document(insp, mode, Some(slot_evals), has_drivers);
    let tex_pane_html = render_tex_view(insp, pre, mode);
    let pdf_pane_html = render_pdf_view(insp, mode);

    format!(
        r##"<div class="ms-center-head">
  <div class="ms-center-head-left">
    <button type="button" class="btn ms-icon-btn" data-ms-toggle-rail="left" aria-label="Toggle left panel" title="Toggle left panel ([)">
      <svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true"><rect x="1.5" y="2.5" width="13" height="11" rx="1"/><line x1="5.5" y1="2.5" x2="5.5" y2="13.5"/></svg>{left_dot}
    </button>
    <div class="ms-title-wrap">
      <div class="ms-title-row">
        <h1>{title_esc}</h1>
        <select id="ms-paper-select" class="ms-sel-xs mono" data-static-prefix="" aria-label="Select manuscript">{paper_opts}</select>
        {header_edit_btns}
      </div>
      <div class="ms-center-meta mono" id="ms-center-meta">{meta_line}</div>
    </div>
  </div>
  <div class="ms-center-controls">
    <div class="ms-seg" id="ms-view-seg" role="tablist" aria-label="Manuscript representation">
      <button type="button" data-ms-view="paper" class="is-active" role="tab" aria-selected="true">Paper</button>
      <button type="button" data-ms-view="tex" role="tab" aria-selected="false">TeX</button>
      <button type="button" data-ms-view="pdf" role="tab" aria-selected="false">PDF</button>
    </div>
    {compile_btn}
    <button type="button" class="btn ms-icon-btn" data-ms-toggle-rail="right" aria-label="Toggle right panel" title="Toggle gates panel (])">
      {right_badge}<svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true"><rect x="1.5" y="2.5" width="13" height="11" rx="1"/><line x1="10.5" y1="2.5" x2="10.5" y2="13.5"/></svg>
    </button>
  </div>
</div>
{banner_html}
<div class="ms-view-host" data-ms-panel="paper">
  <div class="ms-paper-subbar">
    {page_measure_html}
    <div class="ms-paper-subbar-right">
      <button type="button" class="btn ms-xs ghost" id="ms-fold-all-btn" data-ms-fold-all="1" title="Fold or expand all sections">Fold all</button>
      <div class="ms-seg ms-seg-xs" id="ms-density-seg" role="group" aria-label="Paper view density">
        <button type="button" class="is-active" data-ms-density="editor" aria-pressed="true" title="Full paper editor (O)">Editor</button>
        <button type="button" data-ms-density="outline" aria-pressed="false" title="Compact outline view (O)">Outline</button>
      </div>
    </div>
  </div>
  <div class="ms-pane-scroll" id="ms-paper-scroll">
    <div class="ms-doc-canvas" id="ms-paper-doc" data-slug="{slug_esc}" style="{canvas_style}">{paper_doc_html}</div>
  </div>
</div>
<div class="ms-view-host" data-ms-panel="tex" hidden>
  {tex_pane_html}
</div>
<div class="ms-view-host" data-ms-panel="pdf" hidden>
  {pdf_pane_html}
</div>"##,
        title_esc = escape_html(&insp.manifest.title),
    )
}

fn render_item_seam(ro: bool, ckey: &str, idx: usize, level: u8, empty_hint: bool) -> String {
    if ro {
        return String::new();
    }
    let ck = escape_html(ckey);
    let hint_cls = if empty_hint { " is-empty-hint" } else { "" };
    let heading_btns = match level {
        1 => format!(
            r#"<button type="button" class="ms-seam-btn ms-seam-sec-btn" data-ms-split-heading="{ck}|{idx}|2" title="Insert subsection here">+ Subsection</button>"#
        ),
        2 => format!(
            r#"<button type="button" class="ms-seam-btn ms-seam-sec-btn" data-ms-split-heading="{ck}|{idx}|2" title="Insert sibling subsection here">+ Subsection</button><button type="button" class="ms-seam-btn ms-seam-sec-btn" data-ms-split-heading="{ck}|{idx}|3" title="Insert subsubsection here">+ Subsubsection</button>"#
        ),
        _ => format!(
            r#"<button type="button" class="ms-seam-btn ms-seam-sec-btn" data-ms-split-heading="{ck}|{idx}|3" title="Insert subsubsection here">+ Subsubsection</button>"#
        ),
    };
    format!(
        r#"<div class="ms-seam{hint_cls}" data-ms-item-seam="{ck}|{idx}"><div class="ms-seam-acts"><button type="button" class="ms-seam-btn ms-seam-prose-btn" data-ms-insert-prose="{ck}|{idx}">+ Prose</button>{heading_btns}</div></div>"#
    )
}

fn render_sec_seam(ro: bool, sec_idx: usize) -> String {
    if ro {
        return String::new();
    }
    format!(
        r#"<div class="ms-seam is-sec-seam" data-ms-sec-seam="{sec_idx}"><div class="ms-seam-acts"><button type="button" class="ms-seam-btn" data-ms-insert-sec="{sec_idx}">+ Section</button></div></div>"#
    )
}

pub(super) fn render_paper_document(
    insp: &ManuscriptInspection,
    mode: AccessMode,
    slot_evals: Option<&BTreeMap<String, SlotAuditEval>>,
    has_drivers: bool,
) -> String {
    let ro = mode.is_read_only();
    let metas = insp.manifest.heading_metas();
    let total = insp.manifest.sections.len();
    let mut out = render_paper_header_block(insp, mode);
    out.push_str(&render_sec_seam(ro, 0));

    for (si, sec) in insp.manifest.sections.iter().enumerate() {
        let meta = &metas[si];
        let lvl = meta.level;
        let kind_lbl = heading_kind_label(lvl);
        let lvl_cls = match lvl {
            1 => "",
            2 => " is-sub",
            _ => " is-subsub",
        };
        let sec_id_esc = escape_html(&sec.id);
        let title_esc = escape_html(&sec.title);
        let num_disp = if lvl == 1 {
            format!("{}.", meta.number)
        } else {
            meta.number.clone()
        };
        let num_esc = escape_html(&num_disp);

        let title_ctrl = if ro {
            format!(r#"<span class="ms-sec-title-ro{lvl_cls}">{title_esc}</span>"#)
        } else {
            format!(
                r#"<input type="text" class="ms-sec-title-inp{lvl_cls}" value="{title_esc}" data-ms-sec-title="{sec_id_esc}" data-ms-can-promote="{cp}" data-ms-can-demote="{cd}" aria-label="{kind_lbl} title" />"#,
                cp = if meta.can_promote { "1" } else { "0" },
                cd = if meta.can_demote { "1" } else { "0" },
            )
        };
        let sec_drag_attr = if ro {
            String::new()
        } else {
            format!(r#" draggable="true" data-ms-drag-sec="{si}""#)
        };
        let sec_grip_html = if ro {
            String::new()
        } else {
            format!(
                r#"<span class="ms-drag-grip ms-sec-grip" title="Drag to reorder {kind_lbl}">{DRAG_GRIP_SVG}</span>"#
            )
        };
        let sec_tools = if ro {
            String::new()
        } else {
            let prom_dis = if meta.can_promote { "" } else { " disabled" };
            let prom_tip = if meta.can_promote {
                format!("Promote to {} (Shift+Tab)", heading_kind_label(lvl - 1))
            } else {
                "Already a top-level section".to_string()
            };
            let dem_dis = if meta.can_demote { "" } else { " disabled" };
            let dem_tip = if meta.can_demote {
                format!("Demote to {} (Tab)", heading_kind_label(lvl + 1))
            } else {
                meta.demote_block_reason
                    .unwrap_or("Cannot demote")
                    .to_string()
            };
            let up_dis = if meta.can_move_up { "" } else { " disabled" };
            let dn_dis = if meta.can_move_down { "" } else { " disabled" };
            format!(
                r#"<div class="ms-hover-tools">
  <button type="button" class="btn ms-icon-xs" data-ms-promote-sec="{sec_id_esc}"{prom_dis} title="{prom_tip_esc}" aria-label="Promote {kind_lbl}">&larr;</button>
  <button type="button" class="btn ms-icon-xs" data-ms-demote-sec="{sec_id_esc}"{dem_dis} title="{dem_tip_esc}" aria-label="Demote {kind_lbl}">&rarr;</button>
  <button type="button" class="btn ms-icon-xs" data-ms-move-sec="{si}|-1"{up_dis} title="Move {kind_lbl} up">&uarr;</button>
  <button type="button" class="btn ms-icon-xs" data-ms-move-sec="{si}|1"{dn_dis} title="Move {kind_lbl} down">&darr;</button>
  <button type="button" class="btn ms-icon-xs" data-ms-ask-del-sec="{sec_id_esc}" data-ms-level="{lvl}" data-ms-title="{title_esc}" data-ms-child-ct="{child_ct}" data-ms-prose-ct="{prose_ct}" data-ms-card-ct="{card_ct}" title="Remove {kind_lbl}">&times;</button>
</div>"#,
                prom_tip_esc = escape_html(&prom_tip),
                dem_tip_esc = escape_html(&dem_tip),
                child_ct = meta.child_count,
                prose_ct = meta.subtree_prose_count,
                card_ct = meta.subtree_card_count,
            )
        };

        let ckey = format!("sec:{}", sec.id);
        let has_children = meta.child_count > 0;
        let items_html = render_item_list(
            &sec.items,
            &ItemListCtx {
                ckey: &ckey,
                level: lvl,
                show_empty_hint: !has_children,
                insp,
                slot_evals,
                has_drivers,
                mode,
            },
        );

        out.push_str(&format!(
            r##"<section class="ms-doc-group ms-sec-block is-l{lvl}" id="ms-sec-{sec_id_esc}" data-ms-sec-idx="{si}" data-ms-sec-id="{sec_id_esc}" data-ms-sec-level="{lvl}" data-ms-drop="sec:{sec_id_esc}">
  <div class="ms-sec-head{lvl_cls}"{sec_drag_attr}>
    <div class="ms-sec-head-left">
      {sec_grip_html}
      <button type="button" class="ms-fold-btn" data-ms-fold-sec="{sec_id_esc}" aria-expanded="true" title="Fold {kind_lbl}">&#9662;</button>
      <span class="ms-sec-num{lvl_cls}">{num_esc}</span>
      {title_ctrl}
    </div>
    {sec_tools}
  </div>
  <div class="ms-sec-body" data-ms-sec-body="{sec_id_esc}" data-ms-item-list="sec:{sec_id_esc}">{items_html}</div>
</section>"##
        ));

        let next_is_major = si + 1 == total || metas[si + 1].level == 1;
        if next_is_major {
            out.push_str(&render_sec_seam(ro, si + 1));
        }
    }
    out
}

struct ItemListCtx<'a> {
    ckey: &'a str,
    level: u8,
    show_empty_hint: bool,
    insp: &'a ManuscriptInspection,
    slot_evals: Option<&'a BTreeMap<String, SlotAuditEval>>,
    has_drivers: bool,
    mode: AccessMode,
}

fn render_item_list(items: &[PaperItem], ctx: &ItemListCtx<'_>) -> String {
    let ItemListCtx {
        ckey,
        level,
        show_empty_hint,
        insp,
        slot_evals,
        has_drivers,
        mode,
    } = *ctx;
    let ro = mode.is_read_only();
    if items.is_empty() {
        return render_item_seam(ro, ckey, 0, level, show_empty_hint);
    }
    let mut out = render_item_seam(ro, ckey, 0, level, false);
    for (ii, item) in items.iter().enumerate() {
        match item {
            PaperItem::Prose {
                prose,
                label,
                setup,
            } => {
                out.push_str(&render_prose_block(&ProseBlockSpec {
                    prose_id: prose,
                    label: label.as_deref(),
                    setup: *setup,
                    ckey,
                    idx: ii,
                    total: items.len(),
                    insp,
                    ro,
                }));
            }
            PaperItem::Card {
                card,
                mode: cmode,
                slot,
                ..
            } => {
                let slot_id = PaperItem::card_slot_id(card, *cmode, slot.as_deref());
                if let Some(slot_insp) = insp.slots.get(&slot_id) {
                    out.push_str(&render_card_slab(&CardSlabSpec {
                        slot: slot_insp,
                        eval: slot_evals.and_then(|m| m.get(&slot_id)),
                        has_drivers,
                        ckey,
                        idx: ii,
                        total: items.len(),
                        insp,
                        mode,
                    }));
                }
            }
        }
        out.push_str(&render_item_seam(ro, ckey, ii + 1, level, false));
    }
    out
}

struct ProseBlockSpec<'a> {
    prose_id: &'a str,
    label: Option<&'a str>,
    setup: bool,
    ckey: &'a str,
    idx: usize,
    total: usize,
    insp: &'a ManuscriptInspection,
    ro: bool,
}

fn render_prose_block(spec: &ProseBlockSpec<'_>) -> String {
    let ProseBlockSpec {
        prose_id,
        label,
        setup,
        ckey,
        idx,
        total,
        insp,
        ro,
    } = *spec;
    let pid_esc = escape_html(prose_id);
    let ckey_esc = escape_html(ckey);
    let parsed = insp.parsed.prose_blocks.get(prose_id);
    let raw_text = parsed.map(|p| p.text.as_str()).unwrap_or("");
    let line_span = parsed
        .map(|p| format!("L{}-{}", p.start_line, p.end_line))
        .unwrap_or_else(|| "new".to_string());
    let snippet = raw_text
        .lines()
        .find(|l| !l.trim().is_empty())
        .or(label)
        .unwrap_or("Empty prose block");
    let jump_label = label
        .filter(|l| !l.trim().is_empty())
        .map(|l| format!("Prose · {l}"))
        .unwrap_or_else(|| format!("Prose · {prose_id}"));
    let jump_label_esc = escape_html(&jump_label);
    let rendered = if raw_text.trim().is_empty() {
        r#"<span class="subtle">Click to write prose...</span>"#.to_string()
    } else {
        render_tex_prose_preview(raw_text)
    };
    let prose_sig_input = format!("{setup}:{rendered}");
    let prose_sig = &crate::merkle::sha256_bytes(prose_sig_input.as_bytes())[..12];

    let drag_attr = if ro {
        String::new()
    } else {
        format!(
            r#" draggable="true" data-ms-drag-item="{ckey_esc}|{idx}" data-ms-item-container="{ckey_esc}" data-ms-item-idx="{idx}""#
        )
    };
    let grip = if ro {
        String::new()
    } else {
        format!(r#"<div class="ms-prose-gutter" title="Drag to reorder">{DRAG_GRIP_SVG}</div>"#)
    };
    let compact_grip = if ro {
        String::new()
    } else {
        format!(r#"<span class="ms-drag-grip" title="Drag to reorder">{DRAG_GRIP_SVG}</span>"#)
    };
    let setup_tag = if setup {
        r#"<span class="ms-setup-tag mono" title="Standing setup prose hashed into downstream statement fidelity and proof audits">SETUP</span>"#
    } else {
        ""
    };
    let setup_chk = if ro {
        String::new()
    } else {
        let checked = if setup { " checked" } else { "" };
        format!(
            r#"<label class="ms-setup-chk small" title="Include this prose block in downstream Statement Fidelity and Proof Audit context"><input type="checkbox" data-ms-prose-setup="{pid_esc}"{checked} /> Setup</label>"#
        )
    };
    let tools = if ro {
        String::new()
    } else {
        let up_dis = if idx == 0 { " disabled" } else { "" };
        let dn_dis = if idx + 1 >= total { " disabled" } else { "" };
        format!(
            r#"<div class="ms-hover-tools ms-prose-tools">
  {setup_chk}
  <button type="button" class="btn ms-xs ghost" data-ms-jump-prose="{pid_esc}" data-ms-jump-label="{jump_label_esc}" title="Show in paper.tex">.tex</button>
  <button type="button" class="btn ms-icon-xs" data-ms-move-item="{ckey_esc}|{idx}|-1"{up_dis} title="Move up">&uarr;</button>
  <button type="button" class="btn ms-icon-xs" data-ms-move-item="{ckey_esc}|{idx}|1"{dn_dis} title="Move down">&darr;</button>
  <button type="button" class="btn ms-icon-xs" data-ms-ask-del-prose="{ckey_esc}|{idx}|{pid_esc}" data-ms-has-text="{has_txt}" title="Stash or delete prose">&times;</button>
</div>"#,
            has_txt = if raw_text.trim().is_empty() { "0" } else { "1" }
        )
    };
    let edit_wrap = if ro {
        String::new()
    } else {
        format!(
            r#"<div class="ms-prose-edit-wrap" hidden>
  <textarea class="ms-prose-editor" data-ms-prose-ta="{pid_esc}" rows="4">{raw_esc}</textarea>
  <div class="ms-prose-edit-bar">
    <span class="mono">{line_span} &middot; <span data-ms-prose-status="{pid_esc}">synced to {}</span></span>
    <div class="ms-prose-edit-acts">
      <button type="button" class="btn ms-xs ghost" data-ms-jump-prose="{pid_esc}" data-ms-jump-label="{jump_label_esc}">View in TeX</button>
      <button type="button" class="btn ms-xs primary" data-ms-prose-done="{pid_esc}">Done</button>
    </div>
  </div>
</div>"#,
            escape_html(insp.manifest.engine.source_filename()),
            raw_esc = escape_html(raw_text)
        )
    };
    let open_attr = if ro {
        String::new()
    } else {
        format!(r#" data-ms-open-prose="{pid_esc}" title="Click to write inline""#)
    };

    let prose_inner = format!(
        r##"  {grip}
  {tools}
  <div class="ms-prose-compact-row"{open_attr}>
    {compact_grip}
    <span class="ms-out-kind">&para;</span>
    <span class="ms-prose-snippet">{snip_esc}</span>
  </div>
  <div class="ms-prose-rendered" data-ms-body-sig="{prose_sig}"{open_attr}>{setup_tag}{rendered}</div>
  {edit_wrap}"##,
        snip_esc = escape_html(snippet)
    );
    let prose_block_sig = &crate::merkle::sha256_bytes(prose_inner.as_bytes())[..12];

    format!(
        r##"<div class="ms-prose-block ms-reorder-item" data-ms-prose-id="{pid_esc}" data-ms-block-sig="{prose_block_sig}"{drag_attr}>
{prose_inner}
</div>"##
    )
}

struct CardSlabSpec<'a> {
    slot: &'a CardSlotInspection,
    eval: Option<&'a SlotAuditEval>,
    has_drivers: bool,
    ckey: &'a str,
    idx: usize,
    total: usize,
    insp: &'a ManuscriptInspection,
    mode: AccessMode,
}

fn render_card_slab(spec: &CardSlabSpec<'_>) -> String {
    let CardSlabSpec {
        slot,
        eval,
        has_drivers,
        ckey,
        idx,
        total,
        insp,
        mode,
    } = *spec;
    let ro = mode.is_read_only();
    let is_static = mode.is_static_export();
    let slot_esc = escape_html(&slot.slot);
    let ckey_esc = escape_html(ckey);
    let title_esc = escape_html(&slot.title);
    let jump_label_esc = escape_html(&format!("{} {}", slot.env_label, slot.display_number));

    let state_cls = match slot.state {
        CardSyncState::LocalConflict => " is-conflict",
        CardSyncState::CleanUpdate => " is-stale",
        CardSyncState::LocalOverride => " is-local-override",
        CardSyncState::MissingCard => " is-conflict",
        CardSyncState::Synced => "",
    };

    let status_btn = match slot.state {
        CardSyncState::LocalConflict if !is_static => format!(
            r#"<button type="button" class="btn ms-xs err-quiet" data-ms-toggle-diff="{slot_esc}" data-ms-card-ref="{}"><span class="ms-dot err"></span>Conflict</button>"#,
            escape_html(&slot.card_ref)
        ),
        CardSyncState::CleanUpdate if !is_static => format!(
            r#"<button type="button" class="btn ms-xs warn-quiet" data-ms-toggle-diff="{slot_esc}" data-ms-card-ref="{}"><span class="ms-dot warn"></span>Updated</button>"#,
            escape_html(&slot.card_ref)
        ),
        CardSyncState::LocalOverride if !is_static => format!(
            r#"<button type="button" class="btn ms-xs ghost" data-ms-toggle-diff="{slot_esc}" data-ms-card-ref="{}" title="Local paper wording override; click to diff against canonical card"><span class="ms-dot live"></span>Local wording</button>"#,
            escape_html(&slot.card_ref)
        ),
        CardSyncState::MissingCard => {
            r#"<span class="ms-st err"><span class="ms-dot err"></span>Missing</span>"#.to_string()
        }
        _ => String::new(),
    };

    let hover_tools = if ro {
        String::new()
    } else {
        let mut mode_opts = String::new();
        for m in [
            CardRenderMode::Full,
            CardRenderMode::Statement,
            CardRenderMode::Proof,
            CardRenderMode::Sketch,
            CardRenderMode::Appendix,
        ] {
            let sel = if m == slot.mode { " selected" } else { "" };
            mode_opts.push_str(&format!(
                r#"<option value="{}"{sel}>{}</option>"#,
                m.as_str(),
                m.label()
            ));
        }
        let up_dis = if idx == 0 { " disabled" } else { "" };
        let dn_dis = if idx + 1 >= total { " disabled" } else { "" };
        let has_local_edit = matches!(
            slot.state,
            CardSyncState::LocalConflict | CardSyncState::LocalOverride
        );
        let has_proof =
            slot.mode != CardRenderMode::Statement && !slot.current_proof_tex.trim().is_empty();
        let fold_proof_btn = if has_proof {
            format!(
                r#"<button type="button" class="btn ms-xs ghost" data-ms-fold-proof="{slot_esc}" aria-expanded="true">Hide proof</button>"#
            )
        } else {
            String::new()
        };
        format!(
            r#"<div class="ms-hover-tools">
  <button type="button" class="btn ms-xs ghost" data-ms-edit-slot="{slot_esc}" title="Edit local statement/proof wording, environment, title, or backing helpers">Edit</button>
  {fold_proof_btn}
  <select class="ms-sel-xs" data-ms-card-mode="{ckey_esc}|{idx}" aria-label="Presentation detail">{mode_opts}</select>
  <button type="button" class="btn ms-xs ghost" data-ms-jump-slot-tex="{slot_esc}" data-ms-jump-label="{jump_label_esc}">.tex</button>
  <button type="button" class="btn ms-icon-xs" data-ms-move-item="{ckey_esc}|{idx}|-1"{up_dis} title="Move up">&uarr;</button>
  <button type="button" class="btn ms-icon-xs" data-ms-move-item="{ckey_esc}|{idx}|1"{dn_dis} title="Move down">&darr;</button>
  <button type="button" class="btn ms-icon-xs" data-ms-ask-del-card="{ckey_esc}|{idx}" data-ms-title="{title_esc}" data-ms-local-edit="{le}" title="Remove from manuscript">&times;</button>
</div>"#,
            le = if has_local_edit { "1" } else { "0" }
        )
    };

    let mode_tag = if slot.mode != CardRenderMode::Full {
        format!(
            r#"<span class="ms-slab-mode">&middot; {}</span>"#,
            slot.mode.label()
        )
    } else {
        String::new()
    };

    let mut body_html = String::new();
    if slot.mode != CardRenderMode::Proof && !slot.current_statement_tex.trim().is_empty() {
        body_html.push_str(&format!(
            r#"<div class="ms-slab-stmt">{}</div>"#,
            render_tex_prose_preview(&slot.current_statement_tex)
        ));
    }
    if matches!(
        slot.mode,
        CardRenderMode::Full | CardRenderMode::Proof | CardRenderMode::Appendix
    ) && !slot.current_proof_tex.trim().is_empty()
    {
        body_html.push_str(&format!(
            r#"<div class="ms-slab-proof"><em>Proof.</em> {}</div>"#,
            render_tex_prose_preview(&slot.current_proof_tex)
        ));
    } else if slot.mode == CardRenderMode::Sketch && !slot.current_proof_tex.trim().is_empty() {
        let sk = make_proof_sketch(&slot.current_proof_tex);
        body_html.push_str(&format!(
            r#"<div class="ms-slab-proof"><em>Proof sketch.</em> {}</div>"#,
            render_tex_prose_preview(&sk)
        ));
    }

    let backing_note = if slot.backing.is_empty() {
        String::new()
    } else {
        let refs: Vec<String> = slot
            .backing
            .iter()
            .map(|b| escape_html(b.split('/').next_back().unwrap_or(b)))
            .collect();
        format!(
            r#"<div class="ms-slab-backing small subtle">Backed by <span class="mono">{}</span></div>"#,
            refs.join(", ")
        )
    };
    let editor_drawer = if ro {
        String::new()
    } else {
        format!(
            r#"<div class="ms-slab-editor-host" data-ms-slab-editor-host="{slot_esc}" data-ms-container="{ckey_esc}" data-ms-idx="{idx}" hidden></div>"#
        )
    };
    let audit_bar = render_slot_audit_bar(slot, eval, mode, has_drivers);

    let mut dep_notes = String::new();
    if let Some(mdeps) = insp.missing_deps.get(&slot.card_ref) {
        for dep in mdeps {
            let fix = if ro {
                String::new()
            } else {
                format!(
                    r#"<button type="button" class="btn ms-xs warn-quiet" data-ms-place-dep="{dep_esc}|{ckey_esc}|{idx}">Place above</button>"#,
                    dep_esc = escape_html(dep)
                )
            };
            dep_notes.push_str(&format!(
                r#"<div class="ms-dep-note"><span>Requires <span class="mono">{}</span> (unplaced)</span>{fix}</div>"#,
                escape_html(dep)
            ));
        }
    }
    if let Some(odeps) = insp.out_of_order_deps.get(&slot.card_ref) {
        for dep in odeps {
            let fix = if ro {
                String::new()
            } else {
                format!(
                    r#"<button type="button" class="btn ms-xs warn-quiet" data-ms-move-dep="{dep_esc}|{ckey_esc}|{idx}">Move above</button>"#,
                    dep_esc = escape_html(dep)
                )
            };
            dep_notes.push_str(&format!(
                r#"<div class="ms-dep-note"><span>Depends on <span class="mono">{}</span> placed later</span>{fix}</div>"#,
                escape_html(dep.split('/').next_back().unwrap_or(dep))
            ));
        }
    }

    let drag_attr = if ro {
        String::new()
    } else {
        format!(
            r#" draggable="true" data-ms-drag-item="{ckey_esc}|{idx}" data-ms-item-container="{ckey_esc}" data-ms-item-idx="{idx}""#
        )
    };
    let grip = if ro {
        String::new()
    } else {
        format!(r#"<span class="ms-drag-grip" title="Drag to reorder">{DRAG_GRIP_SVG}</span>"#)
    };
    let thread_tag = slot.card_ref.split('/').next().unwrap_or("");

    let eff_title_esc = escape_html(&slot.effective_title);
    let title_span = if slot.effective_title.is_empty() {
        String::new()
    } else {
        format!(r#"<span class="ms-slab-title" title="{eff_title_esc}">{eff_title_esc}</span>"#)
    };

    let body_sig = &crate::merkle::sha256_bytes(body_html.as_bytes())[..12];
    let slab_inner = format!(
        r##"  <div class="ms-card-slab-head">
    <div class="ms-card-slab-left">
      {grip}
      <span class="ms-out-kind">{kind} {num}</span>
      <span class="ms-slab-env">{env} {num}</span>
      {title_span}
      <span class="ms-slab-thread mono subtle">{thread_esc}</span>
      {mode_tag}
    </div>
    <div class="ms-card-slab-right">
      {hover_tools}
      {status_btn}
    </div>
  </div>
  <div class="ms-card-slab-body" data-ms-body-sig="{body_sig}">{body_html}</div>
  {audit_bar}
  {editor_drawer}
  {backing_note}
  {dep_notes}
  <div class="ms-diff-slot diff-view" data-ms-diff-slot="{slot_esc}" hidden></div>"##,
        kind = escape_html(&slot.kind_code),
        num = escape_html(&slot.display_number),
        env = escape_html(&slot.env_label),
        thread_esc = escape_html(thread_tag),
    );
    let slab_sig_src = format!("{state_cls}|{drag_attr}|{slab_inner}");
    let slab_sig = &crate::merkle::sha256_bytes(slab_sig_src.as_bytes())[..12];
    format!(
        r##"<div class="ms-card-slab ms-reorder-item{state_cls}" data-ms-slot="{slot_esc}" data-ms-slab-sig="{slab_sig}"{drag_attr}>
{slab_inner}
</div>"##
    )
}
