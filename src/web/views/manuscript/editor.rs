use crate::manuscript::{
    CardRenderMode, CardSlotInspection, CardSyncState, DiffLineKind, ManuscriptInspection,
    ManuscriptPrecheckReport, ManuscriptSummary, PaperItem,
};
use crate::markdown::{escape_html, render_markdown_with_math};
use crate::web::state::AccessMode;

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
        if let Some(after) = rest.strip_prefix('~') {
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

pub(super) fn render_diff_fragment(slot: &CardSlotInspection, ro: bool) -> String {
    let is_conflict = slot.state == CardSyncState::LocalConflict;
    let scope_cls = if is_conflict { " is-conflict" } else { "" };
    let scope_lbl = if is_conflict {
        "Local + upstream conflict"
    } else if slot.diff_scope.is_empty() {
        "Card update"
    } else {
        slot.diff_scope.as_str()
    };

    let mut unified_html = String::new();
    let mut split_html = String::new();
    for h in &slot.hunks {
        let sec_esc = escape_html(&h.section);
        unified_html.push_str(&format!(
            r#"<div class="ms-diff-hunk-lbl">## {sec_esc}</div><div class="ms-diff-uni">"#
        ));
        let mut left_col = String::new();
        let mut right_col = String::new();
        for ln in &h.lines {
            let (cls, sig) = match ln.kind {
                DiffLineKind::Context => ("is-ctx", " "),
                DiffLineKind::Del => ("is-del", "-"),
                DiffLineKind::Add => ("is-add", "+"),
            };
            let txt = escape_html(&ln.text);
            unified_html.push_str(&format!(
                r#"<div class="ms-dline {cls}"><span class="ms-dln tabular">{}</span><span class="ms-dsig">{sig}</span><span class="ms-dtxt">{txt}</span></div>"#,
                ln.line_no
            ));
            if ln.kind != DiffLineKind::Add {
                left_col.push_str(&format!(r#"<div class="ms-dsline {cls}">{txt}</div>"#));
            }
            if ln.kind != DiffLineKind::Del {
                right_col.push_str(&format!(r#"<div class="ms-dsline {cls}">{txt}</div>"#));
            }
        }
        unified_html.push_str("</div>");
        let left_hd = if is_conflict {
            format!(
                "In paper (local edit &middot; base {})",
                escape_html(&slot.paper_hash)
            )
        } else {
            format!("In paper ({})", escape_html(&slot.paper_hash))
        };
        let right_hd = format!("Upstream card ({})", escape_html(&slot.upstream_hash));
        split_html.push_str(&format!(
            r#"<div class="ms-diff-hunk-lbl">## {sec_esc}</div><div class="ms-diff-split"><div class="ms-diff-col"><div class="ms-diff-col-hd">{left_hd}</div>{left_col}</div><div class="ms-diff-col"><div class="ms-diff-col-hd">{right_hd}</div>{right_col}</div></div>"#
        ));
    }

    let foot_note = if is_conflict {
        "Local TeX edit detected inside this fenced block. Bulk sync skips conflicts."
    } else if slot.diff_scope.contains("Statement") {
        "Statement changed upstream. Review adjacent prose after accepting."
    } else {
        "Clean fast-forward inside fenced card block. Surrounding prose stays untouched."
    };

    let slot_esc = escape_html(&slot.slot);
    let actions = if ro {
        String::new()
    } else {
        let merge_btn = if is_conflict {
            format!(
                r#"<button type="button" class="btn ms-xs ghost" data-ms-jump-slot-tex="{slot_esc}">Merge in TeX</button>"#
            )
        } else {
            String::new()
        };
        format!(
            r#"{merge_btn}<button type="button" class="btn ms-xs" data-ms-keep-local="{slot_esc}">Keep local</button><button type="button" class="btn ms-xs primary" data-ms-accept-slot="{slot_esc}">Accept upstream</button>"#
        )
    };

    format!(
        r##"<div class="ms-diff-drawer diff-view" data-ms-diff-body="1">
  <div class="ms-diff-head">
    <div class="ms-diff-meta">
      <span class="ms-diff-scope{scope_cls}">{scope_lbl}</span>
      <span class="mono">{ph} &rarr; {uh}</span>
    </div>
    <div class="ms-diff-ctrls">
      <div class="ms-seg ms-seg-xs">
        <button type="button" class="is-active" data-ms-dmode="unified">Unified</button>
        <button type="button" data-ms-dmode="split">Side-by-side</button>
      </div>
      <button type="button" class="btn ms-icon-xs" data-ms-close-diff="{slot_esc}" title="Close diff">&times;</button>
    </div>
  </div>
  <div data-ms-dview="unified">{unified_html}</div>
  <div data-ms-dview="split" hidden>{split_html}</div>
  <div class="ms-diff-foot">
    <span class="small muted">{foot_note}</span>
    <div class="ms-diff-acts">{actions}</div>
  </div>
</div>"##,
        scope_lbl = escape_html(scope_lbl),
        ph = escape_html(&slot.paper_hash),
        uh = escape_html(&slot.upstream_hash),
    )
}

pub(super) fn render_center_inner(
    insp: &ManuscriptInspection,
    summaries: &[ManuscriptSummary],
    pre: &ManuscriptPrecheckReport,
    issue_count: usize,
    mode: AccessMode,
    msg: Option<&str>,
    err: Option<&str>,
) -> String {
    let ro = mode.is_read_only();
    let slug_esc = escape_html(&insp.slug);
    let (sub_ct, card_ct, prose_ct) = insp.manifest.count_blocks();
    let meta_line = format!(
        "{} &middot; {} sec &middot; {} subsec &middot; {} cards &middot; {} prose",
        escape_html(insp.manifest.engine.source_filename()),
        insp.manifest.sections.len(),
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

    let paper_doc_html = render_paper_document(insp, mode);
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
    <button type="button" class="btn" id="ms-compact-btn" data-ms-toggle-compact="1" aria-pressed="false" title="Toggle compact outline fold (O)">Compact</button>
    {compile_btn}
    <button type="button" class="btn ms-icon-btn" data-ms-toggle-rail="right" aria-label="Toggle right panel" title="Toggle gates panel (])">
      {right_badge}<svg width="15" height="15" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.4" aria-hidden="true"><rect x="1.5" y="2.5" width="13" height="11" rx="1"/><line x1="10.5" y1="2.5" x2="10.5" y2="13.5"/></svg>
    </button>
  </div>
</div>
{banner_html}
<div class="ms-view-host" data-ms-panel="paper">
  <div class="ms-pane-scroll">
    <div class="ms-doc-canvas" id="ms-paper-doc" data-slug="{slug_esc}">{paper_doc_html}</div>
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

fn render_prose_seam(ro: bool, ckey: &str, idx: usize, empty_hint: bool) -> String {
    if ro {
        return String::new();
    }
    let hint_cls = if empty_hint { " is-empty-hint" } else { "" };
    format!(
        r#"<div class="ms-seam{hint_cls}"><div class="ms-seam-acts"><button type="button" class="ms-seam-btn" data-ms-insert-prose="{ck}|{idx}">+ Prose</button></div></div>"#,
        ck = escape_html(ckey)
    )
}

fn render_sec_seam(ro: bool, sec_idx: usize, sub_parent: Option<&str>) -> String {
    if ro {
        return String::new();
    }
    let sub_btn = match sub_parent {
        Some(sid) => format!(
            r#"<button type="button" class="ms-seam-btn" data-ms-insert-sub="{sid}|end">+ Subsection</button>"#,
            sid = escape_html(sid)
        ),
        None => String::new(),
    };
    format!(
        r#"<div class="ms-seam is-sec-seam"><div class="ms-seam-acts"><button type="button" class="ms-seam-btn" data-ms-insert-sec="{sec_idx}">+ Section</button>{sub_btn}</div></div>"#
    )
}

fn render_paper_document(insp: &ManuscriptInspection, mode: AccessMode) -> String {
    let ro = mode.is_read_only();
    let mut out = String::new();
    out.push_str(&render_sec_seam(ro, 0, None));

    for (si, sec) in insp.manifest.sections.iter().enumerate() {
        let sec_id_esc = escape_html(&sec.id);
        let title_esc = escape_html(&sec.title);
        let prose_in_sec = sec
            .items
            .iter()
            .filter(|i| matches!(i, PaperItem::Prose { .. }))
            .count()
            + sec
                .subsections
                .iter()
                .flat_map(|sb| sb.items.iter())
                .filter(|i| matches!(i, PaperItem::Prose { .. }))
                .count();
        let cards_in_sec = sec
            .items
            .iter()
            .filter(|i| matches!(i, PaperItem::Card { .. }))
            .count()
            + sec
                .subsections
                .iter()
                .flat_map(|sb| sb.items.iter())
                .filter(|i| matches!(i, PaperItem::Card { .. }))
                .count();

        let title_ctrl = if ro {
            format!(r#"<span class="ms-sec-title-ro">{title_esc}</span>"#)
        } else {
            format!(
                r#"<input type="text" class="ms-sec-title-inp" value="{title_esc}" data-ms-sec-title="{sec_id_esc}" aria-label="Section title" />"#
            )
        };
        let sec_tools = if ro {
            String::new()
        } else {
            let up_dis = if si == 0 { " disabled" } else { "" };
            let dn_dis = if si + 1 == insp.manifest.sections.len() {
                " disabled"
            } else {
                ""
            };
            format!(
                r#"<div class="ms-hover-tools">
  <button type="button" class="btn ms-xs ghost" data-ms-insert-sub="{sec_id_esc}|end">+ Subsection</button>
  <button type="button" class="btn ms-icon-xs" data-ms-move-sec="{si}|-1"{up_dis} title="Move section up">&uarr;</button>
  <button type="button" class="btn ms-icon-xs" data-ms-move-sec="{si}|1"{dn_dis} title="Move section down">&darr;</button>
  <button type="button" class="btn ms-icon-xs" data-ms-ask-del-sec="{sec_id_esc}" data-ms-title="{title_esc}" data-ms-prose-ct="{prose_in_sec}" data-ms-card-ct="{cards_in_sec}" title="Remove section">&times;</button>
</div>"#
            )
        };

        out.push_str(&format!(
            r##"<section class="ms-doc-group" id="ms-sec-{sec_id_esc}" data-ms-drop="sec:{sec_id_esc}">
  <div class="ms-sec-head">
    <div class="ms-sec-head-left">
      <button type="button" class="ms-fold-btn" data-ms-fold-sec="{sec_id_esc}" aria-expanded="true" title="Fold section">&#9662;</button>
      <span class="ms-sec-num">{n}.</span>
      {title_ctrl}
    </div>
    {sec_tools}
  </div>
  <div class="ms-sec-body" data-ms-sec-body="{sec_id_esc}">"##,
            n = si + 1
        ));

        let ckey = format!("sec:{}", sec.id);
        if !sec.items.is_empty() || sec.subsections.is_empty() {
            out.push_str(&render_item_list(&sec.items, &ckey, insp, mode));
        }

        for (sbi, sub) in sec.subsections.iter().enumerate() {
            let sub_id_esc = escape_html(&sub.id);
            let sub_title_esc = escape_html(&sub.title);
            let sub_prose = sub
                .items
                .iter()
                .filter(|i| matches!(i, PaperItem::Prose { .. }))
                .count();
            let sub_cards = sub
                .items
                .iter()
                .filter(|i| matches!(i, PaperItem::Card { .. }))
                .count();
            let sub_ctrl = if ro {
                format!(r#"<span class="ms-sec-title-ro is-sub">{sub_title_esc}</span>"#)
            } else {
                format!(
                    r#"<input type="text" class="ms-sec-title-inp is-sub" value="{sub_title_esc}" data-ms-sub-title="{sec_id_esc}|{sub_id_esc}" aria-label="Subsection title" />"#
                )
            };
            let sub_tools = if ro {
                String::new()
            } else {
                format!(
                    r#"<div class="ms-hover-tools">
  <button type="button" class="btn ms-xs ghost" data-ms-insert-sub="{sec_id_esc}|{next_idx}">+ Subsection below</button>
  <button type="button" class="btn ms-icon-xs" data-ms-ask-del-sub="{sec_id_esc}|{sub_id_esc}" data-ms-title="{sub_title_esc}" data-ms-prose-ct="{sub_prose}" data-ms-card-ct="{sub_cards}" title="Remove subsection">&times;</button>
</div>"#,
                    next_idx = sbi + 1
                )
            };
            let sub_ckey = format!("sub:{}:{}", sec.id, sub.id);
            out.push_str(&format!(
                r##"<div class="ms-subsec-wrap ms-doc-group" id="ms-sec-{sub_id_esc}" data-ms-drop="{sub_ckey_esc}">
  <div class="ms-sec-head is-sub">
    <div class="ms-sec-head-left">
      <button type="button" class="ms-fold-btn" data-ms-fold-sec="{sub_id_esc}" aria-expanded="true" title="Fold subsection">&#9662;</button>
      <span class="ms-sec-num">{n}.{sn}</span>
      {sub_ctrl}
    </div>
    {sub_tools}
  </div>
  <div class="ms-sec-body" data-ms-sec-body="{sub_id_esc}">{items_html}</div>
</div>"##,
                sub_ckey_esc = escape_html(&sub_ckey),
                n = si + 1,
                sn = sbi + 1,
                items_html = render_item_list(&sub.items, &sub_ckey, insp, mode)
            ));
        }

        out.push_str("</div></section>");
        out.push_str(&render_sec_seam(ro, si + 1, Some(&sec.id)));
    }
    out
}

fn render_item_list(
    items: &[PaperItem],
    ckey: &str,
    insp: &ManuscriptInspection,
    mode: AccessMode,
) -> String {
    let ro = mode.is_read_only();
    if items.is_empty() {
        return render_prose_seam(ro, ckey, 0, true);
    }
    let mut out = render_prose_seam(ro, ckey, 0, false);
    for (ii, item) in items.iter().enumerate() {
        match item {
            PaperItem::Prose { prose, label } => {
                out.push_str(&render_prose_block(
                    prose,
                    label.as_deref(),
                    ckey,
                    ii,
                    items.len(),
                    insp,
                    ro,
                ));
            }
            PaperItem::Card {
                card,
                mode: cmode,
                slot,
                ..
            } => {
                let slot_id = PaperItem::card_slot_id(card, *cmode, slot.as_deref());
                if let Some(slot_insp) = insp.slots.get(&slot_id) {
                    out.push_str(&render_card_slab(
                        slot_insp,
                        ckey,
                        ii,
                        items.len(),
                        insp,
                        mode,
                    ));
                }
            }
        }
        out.push_str(&render_prose_seam(ro, ckey, ii + 1, false));
    }
    out
}

fn render_prose_block(
    prose_id: &str,
    label: Option<&str>,
    ckey: &str,
    idx: usize,
    total: usize,
    insp: &ManuscriptInspection,
    ro: bool,
) -> String {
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
    let rendered = if raw_text.trim().is_empty() {
        r#"<span class="subtle">Click to write prose...</span>"#.to_string()
    } else {
        render_tex_prose_preview(raw_text)
    };

    let drag_attr = if ro {
        String::new()
    } else {
        format!(r#" draggable="true" data-ms-drag-item="{ckey_esc}|{idx}""#)
    };
    let grip = if ro {
        ""
    } else {
        r#"<div class="ms-prose-gutter" title="Drag to reorder">&#8942;&#8942;</div>"#
    };
    let tools = if ro {
        String::new()
    } else {
        let up_dis = if idx == 0 { " disabled" } else { "" };
        let dn_dis = if idx + 1 >= total { " disabled" } else { "" };
        format!(
            r#"<div class="ms-hover-tools ms-prose-tools">
  <button type="button" class="btn ms-xs ghost" data-ms-jump-prose="{pid_esc}" title="Show in paper.tex">.tex</button>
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
      <button type="button" class="btn ms-xs ghost" data-ms-jump-prose="{pid_esc}">View in TeX</button>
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

    format!(
        r##"<div class="ms-prose-block" data-ms-prose-id="{pid_esc}"{drag_attr}>
  {grip}
  {tools}
  <div class="ms-prose-compact-row"{open_attr}>
    <span class="ms-out-kind">&para;</span>
    <span class="ms-prose-snippet">{snip_esc}</span>
  </div>
  <div class="ms-prose-rendered"{open_attr}>{rendered}</div>
  {edit_wrap}
</div>"##,
        snip_esc = escape_html(snippet)
    )
}

fn render_card_slab(
    slot: &CardSlotInspection,
    ckey: &str,
    idx: usize,
    total: usize,
    insp: &ManuscriptInspection,
    mode: AccessMode,
) -> String {
    let ro = mode.is_read_only();
    let is_static = mode.is_static_export();
    let slot_esc = escape_html(&slot.slot);
    let ckey_esc = escape_html(ckey);
    let title_esc = escape_html(&slot.title);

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
        CardSyncState::LocalOverride if !ro => format!(
            r#"<button type="button" class="btn ms-xs ghost" data-ms-accept-slot="{slot_esc}" title="Keeping local wording override; click to sync upstream"><span class="ms-dot live"></span>Local</button>"#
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
        format!(
            r#"<div class="ms-hover-tools">
  <select class="ms-sel-xs" data-ms-card-mode="{ckey_esc}|{idx}" aria-label="Presentation detail">{mode_opts}</select>
  <button type="button" class="btn ms-xs ghost" data-ms-jump-slot-tex="{slot_esc}">.tex</button>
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
    if slot.mode != CardRenderMode::Proof && !slot.fresh_statement_tex.trim().is_empty() {
        body_html.push_str(&format!(
            r#"<div class="ms-slab-stmt">{}</div>"#,
            render_tex_prose_preview(&slot.fresh_statement_tex)
        ));
    }
    if matches!(
        slot.mode,
        CardRenderMode::Full | CardRenderMode::Proof | CardRenderMode::Appendix
    ) && !slot.fresh_proof_tex.trim().is_empty()
    {
        body_html.push_str(&format!(
            r#"<div class="ms-slab-proof"><em>Proof.</em> {}</div>"#,
            render_tex_prose_preview(&slot.fresh_proof_tex)
        ));
    } else if slot.mode == CardRenderMode::Sketch && !slot.fresh_proof_tex.trim().is_empty() {
        let sk: String = slot.fresh_proof_tex.chars().take(180).collect();
        body_html.push_str(&format!(
            r#"<div class="ms-slab-proof"><em>Proof sketch.</em> {}</div>"#,
            render_tex_prose_preview(&sk)
        ));
    }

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
        format!(r#" draggable="true" data-ms-drag-item="{ckey_esc}|{idx}""#)
    };
    let grip = if ro {
        ""
    } else {
        r#"<span class="ms-drag-grip" title="Drag to reorder">&#8942;&#8942;</span>"#
    };
    let thread_tag = slot.card_ref.split('/').next().unwrap_or("");

    format!(
        r##"<div class="ms-card-slab{state_cls}" data-ms-slot="{slot_esc}"{drag_attr}>
  <div class="ms-card-slab-head">
    <div class="ms-card-slab-left">
      {grip}
      <span class="ms-out-kind">{kind} {num}</span>
      <span class="ms-slab-env">{env} {num}</span>
      <span class="ms-slab-title" title="{title_esc}">{title_esc}</span>
      <span class="ms-slab-thread mono subtle">{thread_esc}</span>
      {mode_tag}
    </div>
    <div class="ms-card-slab-right">
      {hover_tools}
      {status_btn}
    </div>
  </div>
  <div class="ms-card-slab-body">{body_html}</div>
  {dep_notes}
  <div class="ms-diff-slot diff-view" data-ms-diff-slot="{slot_esc}" hidden></div>
</div>"##,
        kind = escape_html(&slot.kind_code),
        num = escape_html(&slot.display_number),
        env = escape_html(&slot.env_label),
        thread_esc = escape_html(thread_tag),
    )
}

fn render_tex_view(
    insp: &ManuscriptInspection,
    _pre: &ManuscriptPrecheckReport,
    mode: AccessMode,
) -> String {
    let ro = mode.is_read_only();
    let pfx = insp.manifest.engine.comment_prefix();
    let marker = format!("{pfx} autocrank:");

    let mut lines_html = String::new();
    let mut in_card: Option<CardSyncState> = None;
    let mut in_prose = false;

    for (idx, line) in insp.source_raw.replace("\r\n", "\n").lines().enumerate() {
        let lno = idx + 1;
        let trimmed = line.trim();
        let mut cls = "is-prose-code";
        if let Some(rest) = trimmed.strip_prefix(&marker) {
            let rest = rest.trim();
            if rest.starts_with("begin ") {
                let slot_match = rest
                    .split_whitespace()
                    .find_map(|tok| tok.strip_prefix("slot="))
                    .and_then(|s| insp.slots.get(s))
                    .map(|s| s.state);
                in_card = slot_match.or(Some(CardSyncState::Synced));
                cls = "is-fence-card";
            } else if rest.starts_with("end ") || rest == "end" {
                in_card = None;
                cls = "is-fence-card";
            } else if rest.starts_with("prose ") {
                in_prose = true;
                cls = "is-fence-prose";
            } else if rest.starts_with("end-prose") {
                in_prose = false;
                cls = "is-fence-prose";
            } else {
                cls = "is-fence-prose";
            }
        } else if let Some(st) = in_card {
            cls = match st {
                CardSyncState::LocalConflict => "is-conflict-code",
                CardSyncState::CleanUpdate => "is-stale-code",
                _ => "is-synced",
            };
        } else if in_prose {
            cls = "is-prose-code";
        }
        lines_html.push_str(&format!(
            r#"<div class="ms-code-line {cls}" data-ms-ln="{lno}"><span class="ms-code-ln tabular">{lno}</span><span class="ms-code-txt">{}</span></div>"#,
            escape_html(line)
        ));
    }

    let edit_ctrl = if ro {
        String::new()
    } else {
        r#"<button type="button" class="btn ms-xs" id="ms-raw-edit-toggle">Edit raw TeX</button><button type="button" class="btn ms-xs primary" id="ms-raw-save-btn" hidden>Save TeX</button>"#
            .to_string()
    };
    let raw_ta = if ro {
        String::new()
    } else {
        format!(
            r#"<textarea id="ms-raw-source-ta" class="ms-raw-ta mono" hidden>{}</textarea>"#,
            escape_html(&insp.source_raw)
        )
    };

    format!(
        r##"<div class="ms-tex-subbar">
  <span class="mono">{rel_esc}</span>
  <div class="ms-tex-subbar-right">
    {edit_ctrl}
    <div class="ms-seg ms-seg-xs" id="ms-tex-split-seg">
      <button type="button" class="is-active" data-ms-texsplit="1">Split preview</button>
      <button type="button" data-ms-texsplit="0">TeX only</button>
    </div>
  </div>
</div>
<div class="ms-split-view" id="ms-tex-split-host">
  <div class="ms-code-pane diff-view" id="ms-code-pane">{lines_html}</div>
  {raw_ta}
  <div class="ms-pane-scroll ms-split-preview-col" id="ms-split-preview-col">
    <div class="ms-doc-canvas is-split-mirror">{mirror}</div>
  </div>
</div>"##,
        rel_esc = escape_html(&insp.manifest.rel_source_path(&insp.slug)),
        mirror = render_paper_document(insp, AccessMode::ReadOnly),
    )
}

fn render_pdf_view(insp: &ManuscriptInspection, mode: AccessMode) -> String {
    if !insp.has_pdf {
        let hint = if mode.is_read_only() {
            "No compiled PDF is present for this manuscript."
        } else {
            "No compiled PDF yet. Click Compile in the header to build paper.pdf."
        };
        return format!(r#"<div class="ms-pdf-empty"><div class="muted">{hint}</div></div>"#);
    }
    let pdf_url = format!("/manuscript/{}/pdf", escape_html(&insp.slug));
    format!(
        r##"<div class="ms-pdf-stage" id="ms-pdf-stage" data-pdf-src="{pdf_url}">
  <iframe class="pdf-frame ms-pdf-frame" id="ms-pdf-frame" src="{pdf_url}" title="Compiled manuscript PDF"></iframe>
</div>"##
    )
}
