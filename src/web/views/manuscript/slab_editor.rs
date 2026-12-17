use super::editor::render_tex_prose_preview;
use crate::manuscript::{
    CardEnvKind, CardRenderMode, CardSlotInspection, CardSyncState, ManuscriptInspection,
    SlotAuditEval, SlotFidelityState, SlotProofState,
};
use crate::markdown::escape_html;
use crate::web::state::AccessMode;

/// Render the editable Title / Authors / Abstract header at the top of the Paper canvas.
/// Keeps the default read surface flat and clean while exposing inline metadata & abstract editing
/// in `LocalEdit` mode.
pub(super) fn render_paper_header_block(insp: &ManuscriptInspection, mode: AccessMode) -> String {
    let ro = mode.is_read_only();
    let title_esc = escape_html(&insp.manifest.title);
    let authors_str = insp.manifest.authors.join(", ");
    let authors_esc = escape_html(&authors_str);
    let has_abs = insp.manifest.abstract_prose.is_some();
    let abs_id = insp
        .manifest
        .abstract_prose
        .as_deref()
        .unwrap_or("abstract");
    let abs_raw = insp
        .manifest
        .abstract_prose
        .as_deref()
        .and_then(|id| insp.parsed.prose_blocks.get(id))
        .map(|p| p.text.as_str())
        .unwrap_or("");

    let edit_meta_btn = if ro {
        String::new()
    } else {
        r#"<button type="button" class="btn ms-xs ghost ms-hdr-edit-btn" data-ms-open-meta="1">Edit header</button>"#
            .to_string()
    };

    let authors_html = if !authors_str.is_empty() {
        format!(r#"<div class="ms-paper-authors">{authors_esc}</div>"#)
    } else if !ro {
        r#"<div class="ms-paper-authors is-empty subtle">No authors listed</div>"#.to_string()
    } else {
        String::new()
    };

    let meta_form = if ro {
        String::new()
    } else {
        let abs_chk = if has_abs { " checked" } else { "" };
        format!(
            r##"<div class="ms-meta-editor" id="ms-meta-editor" hidden>
  <div class="ms-meta-grid">
    <label class="small">Title
      <input type="text" class="ms-inp" id="ms-meta-title" value="{title_esc}" />
    </label>
    <label class="small">Authors (comma-separated)
      <input type="text" class="ms-inp" id="ms-meta-authors" value="{authors_esc}" placeholder="A. Author, B. Collaborator" />
    </label>
  </div>
  <div class="ms-meta-foot">
    <label class="small ms-setup-chk"><input type="checkbox" id="ms-meta-abs-en"{abs_chk} /> Include abstract</label>
    <div class="ms-prose-edit-acts">
      <button type="button" class="btn ms-xs ghost" data-ms-cancel-meta="1">Cancel</button>
      <button type="button" class="btn ms-xs primary" data-ms-save-meta="1">Save header</button>
    </div>
  </div>
</div>"##
        )
    };

    let abstract_html = if has_abs {
        let pid_esc = escape_html(abs_id);
        let rendered = if abs_raw.trim().is_empty() {
            r#"<span class="subtle">Click to write abstract...</span>"#.to_string()
        } else {
            render_tex_prose_preview(abs_raw)
        };
        let open_attr = if ro {
            String::new()
        } else {
            format!(r#" data-ms-open-prose="{pid_esc}" title="Click to edit abstract inline""#)
        };
        let edit_wrap = if ro {
            String::new()
        } else {
            format!(
                r#"<div class="ms-prose-edit-wrap" hidden>
  <textarea class="ms-prose-editor" data-ms-prose-ta="{pid_esc}" rows="4">{}</textarea>
  <div class="ms-prose-edit-bar">
    <span class="mono"><span data-ms-prose-status="{pid_esc}">synced to {}</span></span>
    <div class="ms-prose-edit-acts">
      <button type="button" class="btn ms-xs primary" data-ms-prose-done="{pid_esc}">Done</button>
    </div>
  </div>
</div>"#,
                escape_html(abs_raw),
                escape_html(insp.manifest.engine.source_filename()),
            )
        };
        format!(
            r#"<div class="ms-prose-block ms-abstract-block" data-ms-prose-id="{pid_esc}">
  <div class="ms-abstract-label mono subtle">Abstract</div>
  <div class="ms-prose-rendered"{open_attr}>{rendered}</div>
  {edit_wrap}
</div>"#
        )
    } else {
        String::new()
    };

    format!(
        r#"<header class="ms-paper-header" id="ms-paper-header">
  <div class="ms-paper-header-top">
    <div class="ms-paper-title">{title_esc}</div>
    {edit_meta_btn}
  </div>
  {authors_html}
  {meta_form}
  {abstract_html}
</header>"#
    )
}

pub struct SlotEditorFragmentSpec<'a> {
    pub slot_id: &'a str,
    pub mode: CardRenderMode,
    pub env: CardEnvKind,
    pub title: &'a str,
    pub display_title: Option<&'a str>,
    pub backing: &'a [String],
    pub raw_wrapper_fallback: bool,
    pub current_body_raw: &'a str,
    pub current_statement_tex: &'a str,
    pub current_proof_tex: &'a str,
    pub source_filename: &'a str,
    pub ckey: &'a str,
    pub idx: usize,
}

/// Render the inline inner-LaTeX/Typst editor drawer for a single card slab on demand.
pub(super) fn render_card_slab_editor(spec: &SlotEditorFragmentSpec<'_>) -> String {
    let slot_esc = escape_html(spec.slot_id);
    let ckey_esc = escape_html(spec.ckey);
    let src_name = escape_html(spec.source_filename);
    let idx = spec.idx;

    let mut env_opts = String::new();
    for e in [
        CardEnvKind::Auto,
        CardEnvKind::Theorem,
        CardEnvKind::Lemma,
        CardEnvKind::Proposition,
        CardEnvKind::Corollary,
        CardEnvKind::Definition,
        CardEnvKind::Example,
        CardEnvKind::Remark,
        CardEnvKind::Conjecture,
    ] {
        let sel = if e == spec.env { " selected" } else { "" };
        env_opts.push_str(&format!(
            r#"<option value="{}"{sel}>{}</option>"#,
            e.as_str(),
            e.as_str()
        ));
    }

    let hide_title_chk = if spec.display_title == Some("") {
        " checked"
    } else {
        ""
    };
    let disp_title_val = match spec.display_title {
        Some("") => String::new(),
        Some(t) => escape_html(t),
        None => String::new(),
    };
    let disp_title_ph = escape_html(spec.title);
    let backing_val = escape_html(&spec.backing.join(", "));

    let body_inputs = if spec.raw_wrapper_fallback {
        format!(
            r#"<div class="small muted">This slot uses a custom outer wrapper in <span class="mono">{src_name}</span>. Edit the raw fenced block below or switch to the TeX tab.</div>
<label class="small">Raw block body
  <textarea class="ms-prose-editor mono" data-ms-slot-raw="{slot_esc}" rows="6">{}</textarea>
</label>"#,
            escape_html(spec.current_body_raw)
        )
    } else {
        let mut fields = String::new();
        if spec.mode != CardRenderMode::Proof {
            fields.push_str(&format!(
                r#"<label class="small">Statement ({src_name} inner wording)
  <textarea class="ms-prose-editor mono" data-ms-slot-stmt="{slot_esc}" rows="4">{}</textarea>
</label>"#,
                escape_html(spec.current_statement_tex)
            ));
        }
        if spec.mode != CardRenderMode::Statement {
            fields.push_str(&format!(
                r#"<label class="small">Proof ({src_name} inner wording)
  <textarea class="ms-prose-editor mono" data-ms-slot-proof="{slot_esc}" rows="6">{}</textarea>
</label>"#,
                escape_html(spec.current_proof_tex)
            ));
        }
        fields
    };

    let splice_btn = if !spec.backing.is_empty() && spec.mode != CardRenderMode::Statement {
        format!(
            r#"<button type="button" class="btn ms-xs ghost" data-ms-splice-backing="{slot_esc}" title="Append formatted helper proofs from backing cards into this slot's local proof">Splice backing proofs</button>"#
        )
    } else {
        String::new()
    };

    format!(
        r##"<div class="ms-slab-editor" data-ms-slab-editor="{slot_esc}" data-ms-container="{ckey_esc}" data-ms-idx="{idx}">
  {body_inputs}
  <div class="ms-slab-meta-grid">
    <label class="small">Environment
      <select class="ms-sel-xs" data-ms-slot-env="{slot_esc}">{env_opts}</select>
    </label>
    <label class="small">Display title
      <input type="text" class="ms-inp" data-ms-slot-title="{slot_esc}" value="{disp_title_val}" placeholder="{disp_title_ph}" />
    </label>
    <label class="small ms-setup-chk"><input type="checkbox" data-ms-slot-hide-title="{slot_esc}"{hide_title_chk} /> Omit title</label>
  </div>
  <label class="small">Backing helpers (comma-separated <span class="mono">thread/card</span>, reference-only by default)
    <input type="text" class="ms-inp mono" data-ms-slot-backing="{slot_esc}" value="{backing_val}" placeholder="e.g. main/helper-lemma-1" />
  </label>
  <div class="ms-prose-edit-bar">
    <span class="small subtle">Edits stay local to {src_name}; canonical card under <span class="mono">threads/</span> stays untouched.</span>
    <div class="ms-prose-edit-acts">
      {splice_btn}
      <button type="button" class="btn ms-xs ghost" data-ms-slot-cancel="{slot_esc}">Cancel</button>
      <button type="button" class="btn ms-xs primary" data-ms-slot-save="{slot_esc}">Save wording</button>
    </div>
  </div>
</div>"##
    )
}

/// Render a quiet, progressive-disclosure per-slot audit bar ONLY on locally modified slabs (or
/// slots with an active blocking/recorded audit). Verbatim `Synced` slabs return an empty string.
pub(super) fn render_slot_audit_bar(
    slot: &CardSlotInspection,
    eval: Option<&SlotAuditEval>,
    mode: AccessMode,
    has_drivers: bool,
) -> String {
    let Some(ev) = eval else {
        return String::new();
    };
    let is_local_mod = matches!(
        slot.state,
        CardSyncState::LocalOverride | CardSyncState::LocalConflict
    );
    let has_blocking = matches!(ev.statement_state, SlotFidelityState::Current(v) if v.is_blocking())
        || matches!(ev.proof_state, SlotProofState::Current(v) if v.is_blocking());
    if !is_local_mod && !has_blocking {
        return String::new();
    }
    let show_stmt =
        ev.statement_state != SlotFidelityState::NotNeeded || ev.statement_record.is_some();
    let show_proof = ev.proof_state != SlotProofState::NotNeeded || ev.proof_record.is_some();
    if !show_stmt && !show_proof {
        return String::new();
    }

    let ro = mode.is_read_only();
    let is_static = mode.is_static_export();
    let slot_esc = escape_html(&slot.slot);
    let mut parts: Vec<String> = Vec::new();

    if show_stmt {
        let (tone, text) = match ev.statement_state {
            SlotFidelityState::Current(v) => (v.ui_tone(), format!("Statement: {v}")),
            SlotFidelityState::Stale(v) => ("warn", format!("Statement: stale ({v})")),
            SlotFidelityState::Unchecked => ("warn", "Statement: unchecked".into()),
            SlotFidelityState::NotNeeded => ("mute", "Statement: verbatim".into()),
        };
        let mut grp = format!(
            r#"<span class="ms-audit-grp"><span class="ms-st {tone}"><span class="ms-dot {tone}"></span>{}</span>"#,
            escape_html(&text)
        );
        if !ro && has_drivers {
            grp.push_str(&format!(
                r#"<button type="button" class="btn ms-xs ghost" data-ms-slot-fidelity="{slot_esc}" title="Run blind Statement Fidelity referee against canonical card">Check statement</button>"#
            ));
        }
        if !is_static && ev.statement_record.is_some() {
            grp.push_str(&format!(
                r#"<button type="button" class="btn ms-xs ghost" data-ms-open-report="fidelity" data-ms-report-slot="{slot_esc}">Report</button>"#
            ));
        }
        grp.push_str("</span>");
        parts.push(grp);
    }

    if show_proof {
        let (tone, text) = match ev.proof_state {
            SlotProofState::Current(v) => (v.ui_tone(), format!("Proof: {v}")),
            SlotProofState::Stale(v) => ("warn", format!("Proof: stale ({v})")),
            SlotProofState::Unchecked => ("warn", "Proof: unchecked".into()),
            SlotProofState::NotNeeded => ("mute", "Proof: verbatim".into()),
        };
        let mut grp = format!(
            r#"<span class="ms-audit-grp"><span class="ms-st {tone}"><span class="ms-dot {tone}"></span>{}</span>"#,
            escape_html(&text)
        );
        if !ro && has_drivers {
            grp.push_str(&format!(
                r#"<button type="button" class="btn ms-xs ghost" data-ms-slot-proof="{slot_esc}" title="Run blind Proof Audit referee against canonical and backing proofs">Audit proof</button>"#
            ));
        }
        if !is_static && ev.proof_record.is_some() {
            grp.push_str(&format!(
                r#"<button type="button" class="btn ms-xs ghost" data-ms-open-report="proof" data-ms-report-slot="{slot_esc}">Report</button>"#
            ));
        }
        grp.push_str("</span>");
        parts.push(grp);
    }

    format!(r#"<div class="ms-slot-audit-bar">{}</div>"#, parts.join(""))
}
