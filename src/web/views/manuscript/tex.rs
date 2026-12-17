use crate::manuscript::{
    CardSlotInspection, CardSyncState, DiffHunk, DiffLineKind, ManuscriptInspection,
    ManuscriptPrecheckReport, PageGeometry,
};
use crate::markdown::escape_html;
use crate::web::state::{AccessMode, json_for_script};
use std::collections::BTreeMap;

pub(super) fn render_diff_fragment(
    slot: &CardSlotInspection,
    hunks: &[DiffHunk],
    ro: bool,
) -> String {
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
    for h in hunks {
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
    page_geom: &PageGeometry,
    mode: AccessMode,
) -> String {
    let ro = mode.is_read_only();
    let pfx = insp.manifest.engine.comment_prefix();

    let mut slot_states: BTreeMap<&str, &'static str> = BTreeMap::new();
    for (slot_key, s) in &insp.slots {
        let code = match s.state {
            CardSyncState::LocalConflict => "conflict",
            CardSyncState::CleanUpdate => "stale",
            CardSyncState::LocalOverride => "override",
            _ => continue,
        };
        slot_states.insert(slot_key.as_str(), code);
    }

    let tex_meta_json = if ro {
        json_for_script(&serde_json::json!({
            "prefix": pfx,
            "slotStates": slot_states,
            "raw": insp.source_raw,
        }))
    } else {
        json_for_script(&serde_json::json!({
            "prefix": pfx,
            "slotStates": slot_states,
        }))
    };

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
  <div class="ms-code-pane diff-view" id="ms-code-pane"></div>
  {raw_ta}
  <script type="application/json" id="ms-tex-meta">{tex_meta_json}</script>
  <div class="ms-pane-scroll ms-split-preview-col" id="ms-split-preview-col">
    <div class="ms-doc-canvas is-split-mirror" id="ms-split-mirror" style="--ms-text-w:{tw}px;--ms-body-fs:{bfs:.1}px"></div>
  </div>
</div>"##,
        rel_esc = escape_html(&insp.manifest.rel_source_path(&insp.slug)),
        tw = page_geom.text_width_px,
        bfs = page_geom.body_font_px,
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
