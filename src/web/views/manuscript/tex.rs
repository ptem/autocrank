use crate::manuscript::{
    CardSlotInspection, CardSyncState, DiffHunk, DiffLineKind, ManuscriptEngine,
    ManuscriptInspection,
};
use crate::markdown::escape_html;
use crate::web::types::{AccessMode, json_for_script};
use std::collections::BTreeMap;

fn flush_split_run(
    left_col: &mut String,
    right_col: &mut String,
    dels: &mut Vec<String>,
    adds: &mut Vec<String>,
) {
    let n = dels.len().max(adds.len());
    for i in 0..n {
        if let Some(txt) = dels.get(i) {
            left_col.push_str(&format!(r#"<div class="ms-dsline is-del">{txt}</div>"#));
        } else {
            left_col.push_str(r#"<div class="ms-dsline is-empty" aria-hidden="true">&nbsp;</div>"#);
        }
        if let Some(txt) = adds.get(i) {
            right_col.push_str(&format!(r#"<div class="ms-dsline is-add">{txt}</div>"#));
        } else {
            right_col
                .push_str(r#"<div class="ms-dsline is-empty" aria-hidden="true">&nbsp;</div>"#);
        }
    }
    dels.clear();
    adds.clear();
}

pub(super) fn render_diff_fragment(
    slot: &CardSlotInspection,
    hunks: &[DiffHunk],
    engine: ManuscriptEngine,
    ro: bool,
) -> String {
    let lang = if engine == ManuscriptEngine::Typst {
        "Typst"
    } else {
        "TeX"
    };
    let src_file = engine.source_filename();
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
        let mut pending_dels: Vec<String> = Vec::new();
        let mut pending_adds: Vec<String> = Vec::new();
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
            match ln.kind {
                DiffLineKind::Context => {
                    flush_split_run(
                        &mut left_col,
                        &mut right_col,
                        &mut pending_dels,
                        &mut pending_adds,
                    );
                    left_col.push_str(&format!(r#"<div class="ms-dsline is-ctx">{txt}</div>"#));
                    right_col.push_str(&format!(r#"<div class="ms-dsline is-ctx">{txt}</div>"#));
                }
                DiffLineKind::Del => pending_dels.push(txt),
                DiffLineKind::Add => pending_adds.push(txt),
            }
        }
        flush_split_run(
            &mut left_col,
            &mut right_col,
            &mut pending_dels,
            &mut pending_adds,
        );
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
        let right_hd = format!("Canonical card ({})", escape_html(&slot.upstream_hash));
        split_html.push_str(&format!(
            r#"<div class="ms-diff-hunk-lbl">## {sec_esc}</div><div class="ms-diff-split"><div class="ms-diff-col"><div class="ms-diff-col-hd">{left_hd}</div>{left_col}</div><div class="ms-diff-col"><div class="ms-diff-col-hd">{right_hd}</div>{right_col}</div></div>"#
        ));
    }

    let foot_note = if is_conflict {
        format!("Local {lang} edit detected inside this fenced block. Bulk sync skips conflicts.")
    } else if is_override {
        format!(
            "Local wording override in {src_file}. Card files under threads/ and Merkle hashes stay unchanged."
        )
    } else if slot.diff_scope.contains("Statement") {
        "Canonical card statement changed. Review adjacent prose after accepting.".to_string()
    } else {
        "Clean fast-forward inside fenced card block. Surrounding prose stays untouched."
            .to_string()
    };

    let slot_esc = escape_html(&slot.slot);
    let actions = if ro {
        String::new()
    } else if is_override {
        format!(
            r#"<button type="button" class="btn ms-xs ghost" data-ms-jump-slot-tex="{slot_esc}" title="Jump to this fenced card block in Raw {lang} view">View in {lang}</button><button type="button" class="btn ms-xs" data-ms-close-diff="{slot_esc}" title="Keep local paper wording and close diff">Keep local wording</button><button type="button" class="btn ms-xs primary" data-ms-accept-slot="{slot_esc}" title="Discard local edits and restore canonical card wording">Revert to card</button>"#
        )
    } else {
        let merge_btn = if is_conflict {
            format!(
                r#"<button type="button" class="btn ms-xs ghost" data-ms-jump-slot-tex="{slot_esc}" title="Open this block in Raw {lang} to merge manually">Merge in {lang}</button>"#
            )
        } else {
            String::new()
        };
        format!(
            r#"{merge_btn}<button type="button" class="btn ms-xs" data-ms-keep-local="{slot_esc}" title="Keep local paper wording and clear the card sync conflict">Keep local</button><button type="button" class="btn ms-xs primary" data-ms-accept-slot="{slot_esc}" title="Overwrite local wording with the updated canonical card">Accept card</button>"#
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
        <button type="button" class="is-active" data-ms-dmode="unified" title="Show unified inline diff">Unified</button>
        <button type="button" data-ms-dmode="split" title="Compare paper wording and canonical card side-by-side">Side-by-side</button>
      </div>
      <button type="button" class="btn ms-icon-xs" data-ms-close-diff="{slot_esc}" aria-label="Close diff" title="Close diff">&times;</button>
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

pub(super) fn render_tex_view(insp: &ManuscriptInspection, mode: AccessMode) -> String {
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

    let lang = if insp.manifest.engine == ManuscriptEngine::Typst {
        "Typst"
    } else {
        "TeX"
    };
    let edit_ctrl = if ro {
        String::new()
    } else {
        format!(
            r#"<button type="button" class="btn ms-xs" id="ms-raw-edit-toggle" title="Toggle editable raw {lang} source">Edit raw {lang}</button><button type="button" class="btn ms-xs primary" id="ms-raw-save-btn" title="Save whole-file raw {lang} edits" hidden>Save {lang}</button>"#
        )
    };
    let raw_ta = if ro {
        String::new()
    } else {
        format!(
            r#"<textarea id="ms-raw-source-ta" class="ms-raw-ta mono" spellcheck="false" hidden>{}</textarea>"#,
            escape_html(&insp.source_raw)
        )
    };

    format!(
        r##"<div class="ms-tex-subbar">
  <div class="ms-tex-subbar-left">
    <button type="button" class="btn ms-xs ghost" data-ms-toggle-raw="1" title="Return to structured paper view">&larr; Back to Paper</button>
    <span class="mono">{rel_esc}</span>
    <span class="ms-jump-chip" id="ms-jump-chip" hidden><span id="ms-jump-chip-lbl"></span><button type="button" class="ms-jump-chip-x" id="ms-jump-clear" aria-label="Clear highlight" title="Clear highlight (Esc)">&times;</button></span>
  </div>
  <div class="ms-tex-subbar-right">
    {edit_ctrl}
  </div>
</div>
<div class="ms-raw-host">
  <div class="ms-code-pane diff-view" id="ms-code-pane"></div>
  {raw_ta}
  <script type="application/json" id="ms-tex-meta">{tex_meta_json}</script>
</div>"##,
        rel_esc = escape_html(&insp.manifest.rel_source_path(&insp.slug)),
    )
}
