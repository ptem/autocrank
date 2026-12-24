use super::prose_render::{CanvasRefMap, render_tex_prose_preview_with_refs};
use crate::manuscript::{
    CardEnvKind, CardRenderMode, CardSlotInspection, CardSyncState, ManuscriptEngine,
    ManuscriptInspection, SlotAuditEval, SlotFidelityState, SlotProofState,
};
use crate::markdown::escape_html;
use crate::web::types::{AccessMode, json_for_script};

/// Render the editable Title / Authors / Abstract header at the top of the Paper canvas.
pub(super) fn render_paper_header_block(
    insp: &ManuscriptInspection,
    mode: AccessMode,
    refs: &CanvasRefMap,
) -> String {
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
        r#"<button type="button" class="btn ms-xs ghost ms-hdr-edit-btn" data-ms-open-meta="1" title="Edit manuscript title, authors, and abstract">Edit header</button>"#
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
            render_tex_prose_preview_with_refs(abs_raw, Some(refs))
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
    <span class="mono"><span data-ms-prose-status="{pid_esc}" role="status" aria-live="polite">synced to {}</span></span>
    <div class="ms-prose-edit-acts">
      <button type="button" class="btn ms-xs primary" data-ms-prose-done="{pid_esc}">Done</button>
    </div>
  </div>
</div>"#,
                escape_html(abs_raw),
                escape_html(insp.manifest.engine.source_filename()),
            )
        };
        let abs_edit_btn = if ro {
            String::new()
        } else {
            format!(
                r#"<button type="button" class="ms-txt-act" data-ms-open-prose="{pid_esc}" title="Edit abstract inline">Edit</button>"#
            )
        };
        format!(
            r#"<div class="ms-prose-block ms-abstract-block" data-ms-prose-id="{pid_esc}">
  <div class="ms-abstract-head"><div class="ms-abstract-label mono subtle">Abstract</div>{abs_edit_btn}</div>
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
    pub engine: ManuscriptEngine,
    pub title: &'a str,
    pub display_title: Option<&'a str>,
    pub backing: &'a [String],
    pub raw_wrapper_fallback: bool,
    pub current_body_raw: &'a str,
    pub current_statement_tex: &'a str,
    pub current_proof_tex: &'a str,
    pub canonical_statement_tex: &'a str,
    pub canonical_proof_tex: &'a str,
    pub available_refs: &'a [(String, String)],
    pub source_filename: &'a str,
    pub ckey: &'a str,
    pub idx: usize,
}

/// Render the `Edit LaTeX` inline drawer for a card beat with auto-growing textareas,
/// quick `\ref` insert chips, live symbol preservation feedback, and opt-in Split preview.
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
        Some("") | None => String::new(),
        Some(t) => escape_html(t),
    };
    let disp_title_ph = escape_html(spec.title);
    let backing_val = escape_html(&spec.backing.join(", "));

    let refs_bar = if !spec.available_refs.is_empty() && !spec.raw_wrapper_fallback {
        let mut chips = String::new();
        for (lkey, lbl) in spec.available_refs.iter().take(12) {
            chips.push_str(&format!(
                r#"<button type="button" class="ms-ref-chip mono" data-ms-ins-ref="{}" title="Insert \ref{{{}}} at cursor">{}</button>"#,
                escape_html(lkey),
                escape_html(lkey),
                escape_html(lbl),
            ));
        }
        format!(
            r#"<div class="ms-edit-refs-bar"><span class="mono subtle">REFS:</span>{chips}</div>"#
        )
    } else {
        String::new()
    };

    let is_typst = spec.engine == ManuscriptEngine::Typst;
    let lang = if is_typst { "Typst" } else { "TeX" };
    let lang_full = if is_typst { "Typst" } else { "LaTeX" };
    let lang_upper = if is_typst { "TYPST" } else { "LATEX" };
    let body_inputs = if spec.raw_wrapper_fallback {
        format!(
            r#"<div class="small muted ms-edit-note">This slot uses a custom outer wrapper in <span class="mono">{src_name}</span>. Edit the raw fenced block below or switch to Raw {lang}.</div>
<div class="ms-edit-field">
  <div class="ms-edit-field-lbl mono subtle">RAW BLOCK BODY</div>
  <textarea class="ms-tex-ta mono" data-ms-slot-raw="{slot_esc}" rows="6" spellcheck="false">{}</textarea>
</div>"#,
            escape_html(spec.current_body_raw)
        )
    } else {
        let mut fields = String::new();
        if spec.mode != CardRenderMode::Proof {
            fields.push_str(&format!(
                r#"<div class="ms-edit-field">
  <div class="ms-edit-field-lbl mono subtle">STATEMENT ({src_name})</div>
  <textarea class="ms-tex-ta mono" data-ms-slot-stmt="{slot_esc}" rows="4" spellcheck="false">{}</textarea>
</div>"#,
                escape_html(spec.current_statement_tex)
            ));
        }
        if spec.mode != CardRenderMode::Statement {
            fields.push_str(&format!(
                r#"<div class="ms-edit-field">
  <div class="ms-edit-field-lbl mono subtle">PROOF ({src_name})</div>
  <textarea class="ms-tex-ta mono" data-ms-slot-proof="{slot_esc}" rows="5" spellcheck="false">{}</textarea>
</div>"#,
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

    let meta_json = json_for_script(&serde_json::json!({
        "engine": spec.engine.as_str(),
        "mode": spec.mode.as_str(),
        "canonicalStmt": spec.canonical_statement_tex,
        "canonicalProof": spec.canonical_proof_tex,
    }));

    format!(
        r##"<div class="ms-slab-editor" data-ms-slab-editor="{slot_esc}" data-ms-container="{ckey_esc}" data-ms-idx="{idx}">
  <div class="ms-edit-topbar">
    <div class="ms-edit-topbar-left">
      <span class="mono subtle">EDIT {lang_upper}</span>
      <span class="mono ms-sym-status" data-ms-sym-status="{slot_esc}" role="status" aria-live="polite"></span>
    </div>
    <div class="ms-edit-topbar-right">
      <button type="button" class="btn ms-xs ms-split-tog" data-ms-toggle-split-edit="{slot_esc}" aria-pressed="false" title="Show a side-by-side companion pane (Live preview, Canonical card, or Diff)">Split preview</button>
      <button type="button" class="btn ms-xs" data-ms-slot-cancel="{slot_esc}" title="Discard unsaved local edits for this card">Cancel</button>
      <button type="button" class="btn ms-xs primary" data-ms-slot-save="{slot_esc}" title="Save local wording, environment, title, and backing helpers to {src_name} without editing the canonical card">Save wording</button>
    </div>
  </div>
  <div class="ms-sym-dropped" data-ms-sym-dropped="{slot_esc}" hidden></div>
  {refs_bar}
  <div class="ms-inbeat-grid" data-ms-inbeat-grid="{slot_esc}">
    <div class="ms-inbeat-editor">{body_inputs}</div>
    <div class="ms-inbeat-companion" data-ms-inbeat-companion="{slot_esc}" hidden>
      <div class="ms-inbeat-comp-head">
        <div class="ms-seg ms-seg-xs">
          <button type="button" class="is-active" data-ms-split-tab="{slot_esc}|preview" title="Rendered KaTeX preview of your current local {lang_full} edits">Live preview</button>
          <button type="button" data-ms-split-tab="{slot_esc}|canonical" title="Rendered statement and proof from the untouched card under threads/">Canonical</button>
          <button type="button" data-ms-split-tab="{slot_esc}|diff" title="Line diff between the canonical card and your local wording edits">Diff</button>
        </div>
      </div>
      <div class="ms-inbeat-comp-body" data-ms-split-pane="{slot_esc}|preview"></div>
      <div class="ms-inbeat-comp-body ms-inbeat-comp-canon" data-ms-split-pane="{slot_esc}|canonical" hidden></div>
      <div class="ms-inbeat-comp-body diff-view mono" data-ms-split-pane="{slot_esc}|diff" hidden></div>
    </div>
  </div>
  <div class="ms-slab-meta-section">
    <div class="ms-slab-meta-grid">
      <label class="small" title="{lang_full} theorem environment emitted for this card"><span>Environment</span>
        <select class="ms-sel-xs" data-ms-slot-env="{slot_esc}">{env_opts}</select>
      </label>
      <label class="small" title="Optional custom title shown in the manuscript instead of the card title"><span>Display title</span>
        <input type="text" class="ms-inp" data-ms-slot-title="{slot_esc}" value="{disp_title_val}" placeholder="{disp_title_ph}" />
      </label>
      <label class="small ms-setup-chk" title="Render the theorem environment without a bracketed title"><input type="checkbox" data-ms-slot-hide-title="{slot_esc}"{hide_title_chk} /> <span>Omit title</span></label>
    </div>
    <div class="ms-slab-backing-row">
      <label class="small ms-backing-lbl" title="Comma-separated helper card refs (thread/card) audited as supporting proof steps without placing them as standalone theorems"><span>Backing helpers (<span class="mono">thread/card</span>)</span>
        <input type="text" class="ms-inp mono" data-ms-slot-backing="{slot_esc}" value="{backing_val}" placeholder="e.g. main/helper-lemma-1" />
      </label>
      {splice_btn}
    </div>
    <div class="small subtle">Edits stay local to {src_name}; canonical card under <span class="mono">threads/</span> stays untouched.</div>
  </div>
  <script type="application/json" data-ms-slot-meta="{slot_esc}">{meta_json}</script>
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
                r#"<button type="button" class="btn ms-xs ghost" data-ms-open-report="fidelity" data-ms-report-slot="{slot_esc}" title="Open full Statement Fidelity referee report">Report</button>"#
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
                r#"<button type="button" class="btn ms-xs ghost" data-ms-open-report="proof" data-ms-report-slot="{slot_esc}" title="Open full Proof Audit referee report">Report</button>"#
            ));
        }
        grp.push_str("</span>");
        parts.push(grp);
    }

    format!(r#"<div class="ms-slot-audit-bar">{}</div>"#, parts.join(""))
}
