use super::editor::render_paper_document;
use crate::manuscript::{
    CardSlotInspection, CardSyncState, DiffLineKind, ManuscriptInspection, ManuscriptPrecheckReport,
};
use crate::markdown::escape_html;
use crate::web::state::AccessMode;

pub(super) fn render_diff_fragment(slot: &CardSlotInspection, ro: bool) -> String {
    let is_conflict = slot.state == CardSyncState::LocalConflict;
    let is_override = slot.state == CardSyncState::LocalOverride;
    let scope_cls = if is_conflict {
        " is-conflict"
    } else if is_override {
        " is-live"
    } else {
        ""
    };
    let scope_lbl = if is_conflict {
        "Local + upstream conflict"
    } else if is_override {
        "Local paper wording"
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
        } else if is_override {
            "In paper (local wording override)".to_string()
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
    } else if is_override {
        "Local wording override in paper.tex. Card files under threads/ and Merkle hashes stay unchanged."
    } else if slot.diff_scope.contains("Statement") {
        "Statement changed upstream. Review adjacent prose after accepting."
    } else {
        "Clean fast-forward inside fenced card block. Surrounding prose stays untouched."
    };

    let slot_esc = escape_html(&slot.slot);
    let actions = if ro {
        String::new()
    } else if is_override {
        format!(
            r#"<button type="button" class="btn ms-xs ghost" data-ms-jump-slot-tex="{slot_esc}">View in TeX</button><button type="button" class="btn ms-xs" data-ms-close-diff="{slot_esc}">Keep local wording</button><button type="button" class="btn ms-xs primary" data-ms-accept-slot="{slot_esc}">Revert to card</button>"#
        )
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

pub(super) fn render_tex_view(
    insp: &ManuscriptInspection,
    _pre: &ManuscriptPrecheckReport,
    mode: AccessMode,
) -> String {
    let ro = mode.is_read_only();
    let pfx = insp.manifest.engine.comment_prefix();
    let marker = format!("{pfx} autocrank:");

    let mut lines_html = String::new();
    let mut in_card: Option<(String, CardSyncState)> = None;
    let mut in_prose: Option<String> = None;

    for (idx, line) in insp.source_raw.replace("\r\n", "\n").lines().enumerate() {
        let lno = idx + 1;
        let trimmed = line.trim();
        let mut cls = "is-plain-code";
        let mut block_key: Option<String> = None;

        if let Some(rest) = trimmed.strip_prefix(&marker) {
            let rest = rest.trim();
            if let Some(begin_rest) = rest.strip_prefix("begin ") {
                let slot_key = begin_rest
                    .split_whitespace()
                    .find_map(|tok| tok.strip_prefix("slot="))
                    .map(str::to_string)
                    .unwrap_or_else(|| {
                        begin_rest
                            .split_whitespace()
                            .next()
                            .unwrap_or("")
                            .to_string()
                    });
                let st = insp
                    .slots
                    .get(&slot_key)
                    .map(|s| s.state)
                    .unwrap_or(CardSyncState::Synced);
                let bkey = format!("slot:{slot_key}");
                block_key = Some(bkey.clone());
                in_card = Some((bkey, st));
                cls = "is-fence-card";
            } else if rest.starts_with("end ") || rest == "end" {
                block_key = in_card.take().map(|(k, _)| k);
                cls = "is-fence-card";
            } else if let Some(prose_rest) = rest.strip_prefix("prose ") {
                let pid = prose_rest.split_whitespace().next().unwrap_or("");
                let bkey = format!("prose:{pid}");
                block_key = Some(bkey.clone());
                in_prose = Some(bkey);
                cls = "is-fence-prose";
            } else if rest.starts_with("end-prose") {
                block_key = in_prose.take();
                cls = "is-fence-prose";
            } else {
                cls = "is-fence-prose";
            }
        } else if let Some((ref bkey, st)) = in_card {
            block_key = Some(bkey.clone());
            cls = match st {
                CardSyncState::LocalConflict => "is-conflict-code",
                CardSyncState::CleanUpdate => "is-stale-code",
                CardSyncState::LocalOverride => "is-override-code",
                _ => "is-synced",
            };
        } else if let Some(ref bkey) = in_prose {
            block_key = Some(bkey.clone());
            cls = "is-prose-code";
        }

        let block_attr = match block_key {
            Some(ref bk) => format!(r#" data-ms-block="{}""#, escape_html(bk)),
            None => String::new(),
        };
        lines_html.push_str(&format!(
            r#"<div class="ms-code-line {cls}" data-ms-ln="{lno}"{block_attr}><span class="ms-code-ln tabular">{lno}</span><span class="ms-code-txt">{}</span></div>"#,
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
  <div class="ms-tex-subbar-left">
    <span class="mono">{rel_esc}</span>
    <span class="ms-jump-chip" id="ms-jump-chip" hidden><span id="ms-jump-chip-lbl"></span><button type="button" class="ms-jump-chip-x" id="ms-jump-clear" aria-label="Clear highlight" title="Clear highlight (Esc)">&times;</button></span>
  </div>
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
    <div class="ms-doc-canvas is-split-mirror" style="--ms-text-w:{tw}px;--ms-body-fs:{bfs:.1}px">{mirror}</div>
  </div>
</div>"##,
        rel_esc = escape_html(&insp.manifest.rel_source_path(&insp.slug)),
        tw = crate::manuscript::compute_page_geometry(insp.manifest.engine, &insp.format)
            .text_width_px,
        bfs = crate::manuscript::compute_page_geometry(insp.manifest.engine, &insp.format)
            .body_font_px,
        mirror = render_paper_document(insp, AccessMode::ReadOnly, None, false),
    )
}

pub(super) fn render_pdf_view(insp: &ManuscriptInspection, mode: AccessMode) -> String {
    if !insp.has_pdf {
        let hint = if mode.is_read_only() {
            "No compiled PDF is present for this manuscript."
        } else {
            "No compiled PDF yet. Click Compile in the header to build paper.pdf."
        };
        return format!(r#"<div class="ms-pdf-empty"><div class="muted">{hint}</div></div>"#);
    }
    let pdf_url = format!("/manuscript/{}/pdf", escape_html(&insp.slug));
    let stale_bar = if insp.pdf_is_stale && !mode.is_read_only() {
        format!(
            r#"<div class="ms-tex-subbar"><span class="mono t-warn">paper.pdf is older than {}</span><button type="button" class="btn ms-xs warn-quiet" data-ms-compile="1">Recompile</button></div>"#,
            escape_html(insp.manifest.engine.source_filename())
        )
    } else {
        String::new()
    };
    format!(
        r##"{stale_bar}<div class="ms-pdf-stage" id="ms-pdf-stage" data-pdf-src="{pdf_url}">
  <iframe class="pdf-frame ms-pdf-frame" id="ms-pdf-frame" src="{pdf_url}" title="Compiled manuscript PDF"></iframe>
</div>"##
    )
}
