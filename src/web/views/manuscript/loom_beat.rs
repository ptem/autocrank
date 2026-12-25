use super::prose_render::{CanvasRefMap, render_tex_prose_preview_with_refs};
use super::slab_editor::render_slot_audit_bar;
use crate::manuscript::{
    CardEnvKind, CardRenderMode, CardSlotInspection, CardSyncState, ManuscriptInspection,
    SlotAuditEval, make_proof_sketch,
};
use crate::markdown::escape_html;
use crate::web::types::AccessMode;
use std::collections::BTreeMap;

pub(super) const DRAG_GRIP_SVG: &str = r#"<svg class="ms-grip-svg" width="10" height="14" viewBox="0 0 10 14" fill="currentColor" aria-hidden="true"><circle cx="3" cy="3" r="1.15"/><circle cx="7" cy="3" r="1.15"/><circle cx="3" cy="7" r="1.15"/><circle cx="7" cy="7" r="1.15"/><circle cx="3" cy="11" r="1.15"/><circle cx="7" cy="11" r="1.15"/></svg>"#;

pub(super) struct BeatRenderCtx<'a> {
    pub insp: &'a ManuscriptInspection,
    pub mode: AccessMode,
    pub slot_evals: &'a BTreeMap<String, SlotAuditEval>,
    pub has_drivers: bool,
    pub primary_slot_by_card: &'a BTreeMap<String, String>,
    pub deferred_proof_by_card: &'a BTreeMap<String, String>,
    pub used_by_by_card: &'a BTreeMap<String, Vec<String>>,
    pub refs: &'a CanvasRefMap,
}

pub(super) fn render_prose_beat(
    ctx: &BeatRenderCtx<'_>,
    ckey: &str,
    idx: usize,
    prose_id: &str,
    label: Option<&str>,
    setup: bool,
) -> String {
    let insp = ctx.insp;
    let ro = ctx.mode.is_read_only();
    let raw = insp
        .parsed
        .prose_blocks
        .get(prose_id)
        .map(|p| p.text.as_str())
        .unwrap_or("");
    let has_text = !raw.trim().is_empty();
    let pid_esc = escape_html(prose_id);
    let ck_esc = escape_html(ckey);
    let rendered = if has_text {
        render_tex_prose_preview_with_refs(raw, Some(ctx.refs))
    } else {
        r#"<span class="subtle">Click to write prose...</span>"#.to_string()
    };
    let setup_tag = if setup {
        r#"<span class="ms-setup-tag mono" title="Standing setup prose hashed into downstream statement fidelity checks">SETUP</span> "#
    } else {
        ""
    };
    let body_sig = crate::merkle::sha256_bytes(raw.as_bytes())[..12].to_string();
    let label_sig = crate::merkle::sha256_bytes(label.unwrap_or("").as_bytes())[..8].to_string();
    let block_sig = format!(
        "{body_sig}:{}:{idx}:{label_sig}",
        if setup { "1" } else { "0" },
    );

    let grip = if ro {
        String::new()
    } else {
        format!(
            r#"<span class="ms-drag-grip ms-prose-gutter" data-ms-ptr-drag="item|{ck_esc}|{idx}" data-ms-drag-title="Prose" title="Drag to reorder">{DRAG_GRIP_SVG}</span>"#
        )
    };
    let acts = if ro {
        String::new()
    } else {
        format!(
            r#"<div class="ms-beat-acts">
  <button type="button" class="ms-txt-act" data-ms-start-move="item|{ck_esc}|{idx}" data-ms-move-label="Prose block" title="Move this prose block to another seam or section">Move</button>
  <button type="button" class="ms-txt-act" data-ms-open-prose="{pid_esc}" title="Edit prose inline">Edit</button>
  <button type="button" class="ms-txt-act" data-ms-ask-del-prose="{ck_esc}|{idx}" data-ms-has-text="{}" aria-label="Remove or stash prose" title="Remove or stash prose">&times;</button>
</div>"#,
            if has_text { "1" } else { "0" }
        )
    };
    let open_attr = if ro {
        String::new()
    } else {
        format!(r#" data-ms-open-prose="{pid_esc}""#)
    };
    let edit_wrap = if ro {
        String::new()
    } else {
        let setup_chk = if setup { " checked" } else { "" };
        let lang = if insp.manifest.engine == crate::manuscript::ManuscriptEngine::Typst {
            "Typst"
        } else {
            "TeX"
        };
        format!(
            r#"<div class="ms-prose-edit-wrap" hidden>
  <textarea class="ms-prose-editor" data-ms-prose-ta="{pid_esc}" rows="4">{}</textarea>
  <div class="ms-prose-live-preview" data-ms-prose-preview="{pid_esc}" hidden></div>
  <div class="ms-prose-edit-bar">
    <span class="mono"><span data-ms-prose-status="{pid_esc}" role="status" aria-live="polite">synced to {}</span></span>
    <div class="ms-prose-edit-acts">
      <button type="button" class="ms-txt-act mono" data-ms-prose-trig="{pid_esc}|ref" title="Insert \ref{{...}} with theorem autocomplete">+\ref</button>
      <button type="button" class="ms-txt-act mono" data-ms-prose-trig="{pid_esc}|cite" title="Insert \cite{{...}} with Library BibTeX autocomplete">+\cite</button>
      <button type="button" class="ms-txt-act" data-ms-prose-prev-toggle="{pid_esc}" aria-pressed="false" title="Toggle live KaTeX preview of this prose block">Preview</button>
      <label class="small ms-setup-chk" title="Include this prose as standing hypotheses in Statement Fidelity audits"><input type="checkbox" data-ms-prose-setup="{pid_esc}"{setup_chk} /> Standing setup</label>
      <button type="button" class="btn ms-xs ghost" data-ms-jump-prose="{pid_esc}" data-ms-jump-label="Prose" title="Jump to this prose block in Raw {lang} view">Raw {lang}</button>
      <button type="button" class="btn ms-xs primary" data-ms-prose-done="{pid_esc}" title="Close inline editor (changes are saved automatically)">Done</button>
    </div>
  </div>
</div>"#,
            escape_html(raw),
            escape_html(insp.manifest.engine.source_filename()),
        )
    };

    format!(
        r#"<div class="ms-prose-block ms-paper-beat ms-reorder-item" data-ms-prose-id="{pid_esc}" data-ms-container="{ck_esc}" data-ms-idx="{idx}" data-ms-block-sig="{block_sig}" data-ms-item-key="prose:{pid_esc}">
  <div class="ms-prose-row">
    {grip}
    <div class="ms-prose-rendered" data-ms-body-sig="{body_sig}"{open_attr}>{setup_tag}{rendered}</div>
    {acts}
  </div>
  {edit_wrap}
</div>"#
    )
}

pub(super) fn render_card_beat(
    ctx: &BeatRenderCtx<'_>,
    ckey: &str,
    idx: usize,
    slot: &CardSlotInspection,
) -> String {
    let ro = ctx.mode.is_read_only();
    let slot_esc = escape_html(&slot.slot);
    let card_ref_esc = escape_html(&slot.card_ref);
    let ck_esc = escape_html(ckey);
    let title_esc = escape_html(&slot.effective_title);
    let env_esc = escape_html(&slot.env_label);
    let num_esc = escape_html(&slot.display_number);
    let is_def = slot.resolved_env == Some(CardEnvKind::Definition);
    let is_proof_only = slot.mode == CardRenderMode::Proof;
    let deferred_slot = ctx.deferred_proof_by_card.get(&slot.card_ref);
    let has_deferred_proof = !is_proof_only && deferred_slot.is_some();

    let state_cls = match slot.state {
        CardSyncState::LocalConflict | CardSyncState::MissingCard => " is-conflict",
        CardSyncState::CleanUpdate => " is-stale",
        CardSyncState::LocalOverride => " is-override",
        CardSyncState::Synced => "",
    };

    let mode_note = if is_proof_only {
        r#" <span class="ms-beat-note mono">&middot; deferred proof</span>"#
    } else if has_deferred_proof {
        r#" <span class="ms-beat-note mono">&middot; proof in &sect;A</span>"#
    } else if slot.mode == CardRenderMode::Statement && !is_def {
        r#" <span class="ms-beat-note mono">&middot; statement only</span>"#
    } else if slot.mode == CardRenderMode::Sketch {
        r#" <span class="ms-beat-note mono">&middot; sketch</span>"#
    } else {
        ""
    };
    let sync_note = match slot.state {
        CardSyncState::LocalConflict => {
            r#" <span class="ms-beat-note mono t-err">&middot; conflict</span>"#
        }
        CardSyncState::CleanUpdate => {
            r#" <span class="ms-beat-note mono t-warn">&middot; updated</span>"#
        }
        CardSyncState::LocalOverride => {
            r#" <span class="ms-beat-note mono t-live">&middot; local</span>"#
        }
        CardSyncState::MissingCard => {
            r#" <span class="ms-beat-note mono t-err">&middot; missing card</span>"#
        }
        CardSyncState::Synced => "",
    };

    let heading_label = if is_proof_only {
        format!("Proof of {env_esc} {num_esc}.")
    } else {
        format!("{env_esc} {num_esc}.")
    };

    let grip = if ro {
        String::new()
    } else {
        format!(
            r#"<span class="ms-drag-grip" data-ms-ptr-drag="item|{ck_esc}|{idx}" data-ms-drag-title="{env_esc} {num_esc}: {title_esc}" title="Drag to reorder">{DRAG_GRIP_SVG}</span>"#
        )
    };

    let card_link = if let Some((th, cid)) = slot.card_ref.split_once('/') {
        let th_e = escape_html(th);
        let cid_e = escape_html(cid);
        if ctx.mode.is_static_export() {
            format!(
                r#"<a class="ms-txt-act" href="/t/{th_e}/c/{cid_e}" title="Open source card">Card &nearr;</a>"#
            )
        } else {
            format!(
                r#"<a class="ms-txt-act" href="/t/{th_e}/c/{cid_e}" data-card-modal="{th_e}/{cid_e}" title="Open card (Ctrl/middle-click for permalink)">Card</a>"#
            )
        }
    } else {
        String::new()
    };

    let lang_full = if ctx.insp.manifest.engine == crate::manuscript::ManuscriptEngine::Typst {
        "Typst"
    } else {
        "LaTeX"
    };
    let hover_acts = if ro {
        format!(
            r#"<div class="ms-beat-acts">
  <button type="button" class="ms-txt-act" data-ms-pin-slot="{slot_esc}" title="Pin card statement in floating reference dock">Pin</button>
  {card_link}
</div>"#
        )
    } else {
        format!(
            r#"<div class="ms-beat-acts">
  <button type="button" class="ms-txt-act" data-ms-start-move="item|{ck_esc}|{idx}" data-ms-move-label="{env_esc} {num_esc}" title="Enter click-to-place move mode (or drag the left grip)">Move</button>
  <button type="button" class="ms-txt-act" data-ms-pin-slot="{slot_esc}" title="Pin card statement in floating reference dock">Pin</button>
  <button type="button" class="ms-txt-act" data-ms-edit-slot="{slot_esc}" title="Edit local {lang_full} wording, environment, title, and backing helpers">Edit {lang_full}</button>
  <button type="button" class="ms-txt-act" data-ms-ask-del-card="{ck_esc}|{idx}" data-ms-title="{title_esc}" data-ms-local-edit="{}" aria-label="Return card to pool" title="Return card to pool">&times;</button>
</div>"#,
            if matches!(
                slot.state,
                CardSyncState::LocalOverride | CardSyncState::LocalConflict
            ) {
                "1"
            } else {
                "0"
            }
        )
    };

    let focused_acts = if ro {
        format!(
            r#"<div class="ms-beat-acts-focused">
  <button type="button" class="ms-txt-act" data-ms-show-pdf="{slot_esc}" title="Jump Split PDF preview to this item" hidden>Show in PDF</button>
  <button type="button" class="ms-txt-act" data-ms-pin-slot="{slot_esc}" title="Pin card statement in floating reference dock">Pin</button>
  {card_link}
</div>"#
        )
    } else {
        format!(
            r#"<div class="ms-beat-acts-focused">
  <button type="button" class="ms-txt-act" data-ms-show-pdf="{slot_esc}" title="Jump Split PDF preview to this item" hidden>Show in PDF</button>
  <button type="button" class="ms-txt-act" data-ms-start-move="item|{ck_esc}|{idx}" data-ms-move-label="{env_esc} {num_esc}" title="Enter click-to-place move mode (or drag the left grip)">Move</button>
  <button type="button" class="ms-txt-act" data-ms-pin-slot="{slot_esc}" title="Pin card statement in floating reference dock">Pin</button>
  <button type="button" class="ms-txt-act is-primary-act" data-ms-edit-slot="{slot_esc}" title="Edit local {lang_full} wording, environment, title, and backing helpers">Edit {lang_full}</button>
  {card_link}
  <button type="button" class="ms-txt-act" data-ms-ask-del-card="{ck_esc}|{idx}" data-ms-title="{title_esc}" data-ms-local-edit="{}" aria-label="Return card to pool" title="Return card to pool">&times;</button>
</div>"#,
            if matches!(
                slot.state,
                CardSyncState::LocalOverride | CardSyncState::LocalConflict
            ) {
                "1"
            } else {
                "0"
            }
        )
    };

    let conflict_strip = render_conflict_strip(slot, &slot_esc, &card_ref_esc, ro);

    // Statement + proof rendered bodies.
    let stmt_html = if !is_proof_only {
        let src_stmt = if !slot.current_statement_tex.trim().is_empty() {
            slot.current_statement_tex.as_str()
        } else {
            slot.fresh_statement_tex.as_str()
        };
        if !src_stmt.trim().is_empty() {
            format!(
                r#"<div class="ms-slab-stmt{}">{}</div>"#,
                if is_def { " is-upright" } else { "" },
                render_tex_prose_preview_with_refs(src_stmt, Some(ctx.refs))
            )
        } else {
            String::new()
        }
    } else {
        String::new()
    };

    let proof_divider = render_proof_divider(
        ctx,
        slot,
        &slot_esc,
        is_def,
        is_proof_only,
        deferred_slot,
        ro,
    );

    let proof_src = if !slot.current_proof_tex.trim().is_empty() {
        slot.current_proof_tex.as_str()
    } else {
        slot.fresh_proof_tex.as_str()
    };
    let proof_html = match slot.mode {
        CardRenderMode::Full | CardRenderMode::Proof | CardRenderMode::Appendix => {
            if !proof_src.trim().is_empty() {
                let rendered_proof = render_tex_prose_preview_with_refs(proof_src, Some(ctx.refs));
                if is_proof_only {
                    format!(
                        r#"<div class="ms-slab-proof"><span class="ms-proof-lead-ro">Proof.</span><div class="ms-proof-body">{rendered_proof}</div></div>"#
                    )
                } else {
                    format!(
                        r#"<div class="ms-slab-proof"><button type="button" class="ms-proof-lead" data-ms-fold-proof="{slot_esc}" aria-expanded="true" title="Collapse/expand proof in editor (view only; does not change paper source)"><span class="ms-fold-chev" aria-hidden="true">&#9662;</span>Proof.<span class="ms-fold-hint mono">collapsed</span></button><div class="ms-proof-body">{rendered_proof}</div></div>"#
                    )
                }
            } else {
                String::new()
            }
        }
        CardRenderMode::Sketch => {
            let generated;
            let sk = if !slot.current_proof_tex.trim().is_empty() {
                slot.current_proof_tex.as_str()
            } else {
                generated = make_proof_sketch(proof_src);
                generated.as_str()
            };
            if !sk.trim().is_empty() {
                let rendered_sk = render_tex_prose_preview_with_refs(sk, Some(ctx.refs));
                format!(
                    r#"<div class="ms-slab-proof"><button type="button" class="ms-proof-lead" data-ms-fold-proof="{slot_esc}" aria-expanded="true" title="Collapse/expand proof sketch in editor (view only; does not change paper source)"><span class="ms-fold-chev" aria-hidden="true">&#9662;</span>Proof sketch.<span class="ms-fold-hint mono">collapsed</span></button><div class="ms-proof-body">{rendered_sk}</div></div>"#
                )
            } else {
                String::new()
            }
        }
        CardRenderMode::Statement => {
            if let Some(ps) = deferred_slot {
                format!(
                    r#"<div class="ms-deferred-inline"><span class="subtle">Proof deferred to Appendix A.</span> <button type="button" class="ms-link-btn" data-ms-jump-slot="{}">Open proof &rarr;</button></div>"#,
                    escape_html(ps)
                )
            } else {
                String::new()
            }
        }
    };

    let body_sig = crate::merkle::sha256_bytes(
        format!(
            "{}|{}|{}|{}",
            slot.mode.as_str(),
            slot.current_statement_tex,
            slot.current_proof_tex,
            has_deferred_proof
        )
        .as_bytes(),
    )[..12]
        .to_string();

    let eval_opt = ctx.slot_evals.get(&slot.slot);
    let audit_bar = render_slot_audit_bar(slot, eval_opt, ctx.mode, ctx.has_drivers);

    // Focused footer band: highlight-only USES pin chips, USED BY chips, order-knot Fix button, missing dep button.
    let footer_html = render_focused_footer(ctx, ckey, idx, slot);

    let miss_ct = ctx
        .insp
        .missing_deps
        .get(&slot.card_ref)
        .map_or(0, Vec::len);
    let ooo_ct = ctx
        .insp
        .out_of_order_deps
        .get(&slot.card_ref)
        .map_or(0, Vec::len);
    let title_sig = crate::merkle::sha256_bytes(slot.effective_title.as_bytes())[..8].to_string();
    let slab_sig = format!(
        "{body_sig}:{}:{}:{}:{title_sig}:{}:{miss_ct}:{ooo_ct}:{idx}",
        slot.state as u8,
        slot.env.as_str(),
        escape_html(&slot.display_number),
        slot.backing.len(),
    );

    let editor_host = if ro {
        String::new()
    } else {
        format!(
            r#"<div class="ms-slab-editor-host" data-ms-slab-editor-host="{slot_esc}" data-ms-container="{ck_esc}" data-ms-idx="{idx}" hidden></div>"#
        )
    };

    let fold_env_btn = format!(
        r#"<button type="button" class="ms-beat-env" data-ms-fold-beat="{slot_esc}" aria-expanded="true" title="Collapse/expand this item in editor"><span class="ms-fold-chev" aria-hidden="true">&#9662;</span>{heading_label}</button>"#
    );

    format!(
        r##"<article class="ms-card-slab ms-paper-beat ms-reorder-item{state_cls}" data-ms-slot="{slot_esc}" data-ms-container="{ck_esc}" data-ms-idx="{idx}" data-ms-slab-sig="{slab_sig}" data-ms-item-key="slot:{slot_esc}" data-loom-node="{slot_esc}">
  <div class="ms-beat-calm-head">
    <div class="ms-beat-title-line">{grip}{fold_env_btn} <span class="ms-slab-title">{title_esc}</span><span class="ms-beat-fold-hint mono">&middot; collapsed</span>{mode_note}{sync_note}</div>
    {hover_acts}
  </div>
  <div class="ms-focused-head">
    <div class="ms-beat-title-line">{grip}{fold_env_btn} <span class="ms-slab-title">{title_esc}</span><span class="ms-beat-fold-hint mono">&middot; collapsed</span>{sync_note}</div>
    {focused_acts}
  </div>
  {conflict_strip}
  <div class="ms-card-slab-body" data-ms-body-sig="{body_sig}">
    {stmt_html}
    {proof_divider}
    {proof_html}
    {audit_bar}
  </div>
  {editor_host}
  {footer_html}
  <div class="ms-diff-slot" data-ms-diff-slot="{slot_esc}" hidden></div>
</article>"##,
    )
}

fn render_focused_footer(
    ctx: &BeatRenderCtx<'_>,
    ckey: &str,
    idx: usize,
    slot: &CardSlotInspection,
) -> String {
    let ro = ctx.mode.is_read_only();
    let ck_esc = escape_html(ckey);
    let mut parts = String::new();

    let ooo_deps = ctx
        .insp
        .out_of_order_deps
        .get(&slot.card_ref)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let miss_deps = ctx
        .insp
        .missing_deps
        .get(&slot.card_ref)
        .map(Vec::as_slice)
        .unwrap_or(&[]);

    // USES chips (placed direct deps -> highlight-only pin toggle chips!)
    let mut uses_chips = String::new();
    for dep in &slot.direct_deps {
        if let Some(dep_slot_id) = ctx.primary_slot_by_card.get(dep)
            && let Some(dep_slot) = ctx.insp.slots.get(dep_slot_id)
        {
            let lbl = format!("{} {}", dep_slot.env_label, dep_slot.display_number);
            let is_ooo = ooo_deps.contains(dep);
            let cls = if is_ooo { " is-ooo" } else { "" };
            uses_chips.push_str(&format!(
                r#"<button type="button" class="ms-ref-chip{cls}" data-ms-pin-slot="{}" title="Toggle floating reference pin for {}">{}</button>"#,
                escape_html(dep_slot_id),
                escape_html(&dep_slot.effective_title),
                escape_html(&lbl),
            ));
        }
    }
    if !uses_chips.is_empty() {
        parts.push_str(&format!(
            r#"<span class="ms-foot-grp"><span class="mono subtle">USES:</span>{uses_chips}</span>"#
        ));
    }

    // USED BY chips
    if let Some(consumers) = ctx.used_by_by_card.get(&slot.card_ref)
        && !consumers.is_empty()
    {
        let mut by_chips = String::new();
        for c_slot_id in consumers {
            if let Some(cs) = ctx.insp.slots.get(c_slot_id) {
                let lbl = format!("{} {}", cs.env_label, cs.display_number);
                by_chips.push_str(&format!(
                    r#"<button type="button" class="ms-ref-chip" data-ms-jump-slot="{}" title="Jump to {}">{}</button>"#,
                    escape_html(c_slot_id),
                    escape_html(&cs.effective_title),
                    escape_html(&lbl),
                ));
            }
        }
        if !by_chips.is_empty() {
            parts.push_str(&format!(
                r#"<span class="ms-foot-grp"><span class="mono subtle">USED BY:</span>{by_chips}</span>"#
            ));
        }
    }

    // Backing helper chips (open Card Modal on click)
    if !slot.backing.is_empty() {
        let mut back_chips = String::new();
        for b in &slot.backing {
            if let Some((bt, bc)) = b.split_once('/') {
                let bt_e = escape_html(bt);
                let bc_e = escape_html(bc);
                let modal_attr = if ctx.mode.is_static_export() {
                    String::new()
                } else {
                    format!(r#" data-card-modal="{bt_e}/{bc_e}""#)
                };
                back_chips.push_str(&format!(
                    r#"<a class="ms-ref-chip" href="/t/{bt_e}/c/{bc_e}"{modal_attr} title="Inspect backing helper {bt_e}/{bc_e} (Ctrl/middle-click opens permalink)">{bc_e}</a>"#
                ));
            } else {
                back_chips.push_str(&format!(
                    r#"<span class="ms-ref-chip">{}</span>"#,
                    escape_html(b)
                ));
            }
        }
        parts.push_str(&format!(
            r#"<span class="ms-foot-grp"><span class="mono subtle">BACKING:</span>{back_chips}</span>"#
        ));
    }

    // Quick inline fixes for out-of-order and missing deps (LocalEdit only)
    if !ro {
        for dep in ooo_deps {
            let short = dep.split('/').next_back().unwrap_or(dep);
            parts.push_str(&format!(
                r#"<button type="button" class="ms-txt-act err" data-ms-move-dep="{}|{ck_esc}|{idx}" title="Move {} directly before this card">&uarr; Fix {}</button>"#,
                escape_html(dep),
                escape_html(dep),
                escape_html(short),
            ));
        }
        for dep in miss_deps {
            let short = dep.split('/').next_back().unwrap_or(dep);
            parts.push_str(&format!(
                r#"<button type="button" class="ms-txt-act warn" data-ms-place-dep="{}|{ck_esc}|{idx}" title="Place missing prerequisite {} before this card">+ Place {}</button>"#,
                escape_html(dep),
                escape_html(dep),
                escape_html(short),
            ));
        }
    }

    if parts.is_empty() {
        return String::new();
    }
    format!(r#"<div class="ms-focused-foot">{parts}</div>"#)
}

fn render_conflict_strip(
    slot: &CardSlotInspection,
    slot_esc: &str,
    card_ref_esc: &str,
    ro: bool,
) -> String {
    match slot.state {
        CardSyncState::LocalConflict => {
            let btns = if ro {
                String::new()
            } else {
                format!(
                    r#"<div class="ms-conflict-acts">
  <button type="button" class="ms-txt-act" data-ms-toggle-diff="{slot_esc}" data-ms-card-ref="{card_ref_esc}" title="Compare local paper wording against canonical card">Diff</button>
  <button type="button" class="ms-txt-act" data-ms-keep-local="{slot_esc}" title="Keep local paper wording and clear the card sync conflict banner">Keep local</button>
  <button type="button" class="ms-txt-act err" data-ms-accept-slot="{slot_esc}" title="Overwrite local slot wording with the latest canonical card">Accept card</button>
</div>"#
                )
            };
            format!(
                r#"<div class="ms-inline-conflict is-err"><span class="t-err fw-500">Local wording + canonical card changed</span>{btns}</div>"#
            )
        }
        CardSyncState::CleanUpdate => {
            let btns = if ro {
                String::new()
            } else {
                format!(
                    r#"<div class="ms-conflict-acts">
  <button type="button" class="ms-txt-act" data-ms-toggle-diff="{slot_esc}" data-ms-card-ref="{card_ref_esc}" title="Compare paper wording against the updated canonical card">Diff</button>
  <button type="button" class="ms-txt-act warn" data-ms-accept-slot="{slot_esc}" title="Fast-forward this slot to the latest canonical card wording">Accept card</button>
</div>"#
                )
            };
            format!(
                r#"<div class="ms-inline-conflict is-warn"><span class="t-warn fw-500">Canonical card {} updated</span>{btns}</div>"#,
                escape_html(&slot.diff_scope)
            )
        }
        _ => String::new(),
    }
}

fn render_proof_divider(
    ctx: &BeatRenderCtx<'_>,
    slot: &CardSlotInspection,
    slot_esc: &str,
    is_def: bool,
    is_proof_only: bool,
    deferred_slot: Option<&String>,
    ro: bool,
) -> String {
    if is_def {
        return String::new();
    }
    if is_proof_only {
        let stmt_jump = ctx
            .primary_slot_by_card
            .get(&slot.card_ref)
            .map(|ps| {
                format!(
                    r#"<button type="button" class="ms-txt-act" data-ms-jump-slot="{}" title="Jump to this card's statement in the main body">&larr; Go to statement</button>"#,
                    escape_html(ps)
                )
            })
            .unwrap_or_default();
        let ret_btn = if ro {
            String::new()
        } else {
            format!(
                r#"<button type="button" class="ms-txt-act" data-ms-proof-mode="{slot_esc}|included" title="Move this proof back inline under its statement">Return proof inline</button>"#
            )
        };
        return format!(
            r#"<div class="ms-proof-divider"><span class="mono subtle">DEFERRED PROOF</span><div class="ms-proof-divider-acts">{stmt_jump}{ret_btn}</div></div>"#
        );
    }
    let active_p = if deferred_slot.is_some() {
        "deferred"
    } else {
        match slot.mode {
            CardRenderMode::Full | CardRenderMode::Appendix => "included",
            CardRenderMode::Sketch => "sketch",
            CardRenderMode::Statement => "omit",
            CardRenderMode::Proof => "included",
        }
    };
    let seg = if ro {
        format!(r#"<span class="mono subtle">{active_p}</span>"#)
    } else {
        let mut pills = String::new();
        for (code, lbl, tip) in [
            (
                "included",
                "Included",
                "Include the full proof inline right after the statement",
            ),
            (
                "sketch",
                "Sketch",
                "Show a short inline proof sketch instead of the full proof",
            ),
            (
                "deferred",
                "Defer to &sect;A",
                "Keep the statement here and move the full proof to Appendix A",
            ),
            ("omit", "Omit", "Show only the statement and omit the proof"),
        ] {
            let act = if code == active_p { " is-active" } else { "" };
            pills.push_str(&format!(
                r#"<button type="button" class="ms-proof-pill{act}" data-ms-proof-mode="{slot_esc}|{code}" title="{tip}">{lbl}</button>"#
            ));
        }
        format!(
            r#"<div class="ms-proof-seg" role="group" aria-label="Proof placement">{pills}</div>"#
        )
    };
    let app_jump = deferred_slot
        .map(|ps| {
            format!(
                r#"<button type="button" class="ms-txt-act" data-ms-jump-slot="{}" title="Jump to the deferred proof in Appendix A">Open in &sect;A &rarr;</button>"#,
                escape_html(ps)
            )
        })
        .unwrap_or_default();
    format!(
        r#"<div class="ms-proof-divider{col_cls}"><div class="ms-proof-divider-left"><span class="mono subtle">PROOF</span>{seg}</div><div class="ms-proof-divider-acts">{app_jump}</div></div>"#,
        col_cls = if matches!(active_p, "omit" | "deferred") {
            " is-collapsed"
        } else {
            ""
        }
    )
}
