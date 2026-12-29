mod audit;
pub mod diff;
mod read;
mod static_page;

pub use diff::render_claim_diff_fragment;
pub use static_page::render_static_card_page;

use crate::drivers::DriversFile;
use crate::markdown::escape_html;
use crate::merkle::{WorkspaceEvaluation, is_check_receipt_current_cached, sha256_bytes};
use crate::model::{CardKind, ClaimDoc, DerivedClaimState, Lifecycle};
use crate::web::types::{AccessMode, CardModalActiveJobs, json_for_script};
use crate::web::views::graph::collect_card_blockers;
use crate::web::views::referee_report::build_referee_report_payload;
use crate::web::views::shell::thread_katex_macros;
use crate::web::views::ui::{card_kind_code, render_status_chip};
use crate::workspace::{ThreadData, Workspace, split_body_sections_for_kind};
use std::collections::BTreeMap;

pub struct CardModalRenderReq<'a> {
    pub ws: &'a Workspace,
    pub td: &'a ThreadData,
    pub ws_eval: &'a WorkspaceEvaluation,
    pub card_id: &'a str,
    pub mode: AccessMode,
    pub drivers: Option<&'a DriversFile>,
    pub default_referee_driver: Option<&'a str>,
    pub active_jobs: &'a CardModalActiveJobs,
    pub auto_fidelity_label: Option<&'a str>,
    pub manuscript_slots: usize,
}

pub(super) struct CardModalCtx<'a> {
    pub ws: &'a Workspace,
    pub td: &'a ThreadData,
    pub ws_eval: &'a WorkspaceEvaluation,
    pub doc: &'a ClaimDoc,
    pub st: &'a DerivedClaimState,
    pub card_id: &'a str,
    pub mode: AccessMode,
    pub drivers: Option<&'a DriversFile>,
    pub default_referee_driver: Option<&'a str>,
    pub active_jobs: &'a CardModalActiveJobs,
    pub auto_fidelity_label: Option<&'a str>,
    pub manuscript_slots: usize,
}

fn collect_link_catalogs(
    ws: &Workspace,
    td: &ThreadData,
    card_id: &str,
) -> (
    Vec<String>,
    Vec<String>,
    Vec<String>,
    BTreeMap<String, bool>,
) {
    let mut deps = Vec::new();
    for (t_slug, t_data) in &ws.threads {
        for c_slug in t_data.claims.keys() {
            if t_slug == &td.slug && c_slug == card_id {
                continue;
            }
            if t_slug == &td.slug {
                deps.push(c_slug.clone());
            } else {
                deps.push(format!("{t_slug}/{c_slug}"));
            }
        }
    }
    let mut sources = Vec::new();
    let mut suspect_sources = BTreeMap::new();
    for (sid, ex_map) in &ws.library.excerpts {
        for (ex_slug, ex_doc) in ex_map {
            let key = format!("{sid}#{ex_slug}");
            if ex_doc.frontmatter.suspect {
                suspect_sources.insert(key.clone(), true);
            }
            sources.push(key);
        }
    }
    for (mount, pf) in &ws.spools.pins {
        let is_cards = ws
            .spools
            .get_mount(mount)
            .is_some_and(|m| m.kind.eq_ignore_ascii_case("cards"));
        for (item_id, pin) in &pf.pins {
            let key = format!("@{mount}/{item_id}");
            if pf.suspect.contains_key(item_id) {
                suspect_sources.insert(key.clone(), true);
            }
            if is_cards && crate::spool::SpoolItem::is_known_dep_kind(&pin.kind) {
                deps.push(key.clone());
            }
            sources.push(key);
        }
    }
    let conventions: Vec<String> = ws.effective_conventions(&td.slug).keys().cloned().collect();
    (deps, sources, conventions, suspect_sources)
}

fn build_modal_state_json(ctx: &CardModalCtx<'_>) -> String {
    let (stmt_raw, proof_raw, notes_raw) =
        split_body_sections_for_kind(&ctx.doc.body, ctx.doc.frontmatter.kind);
    let (primary_lbl, secondary_lbl) = read::card_section_labels(ctx.doc.frontmatter.kind);
    let raw_sha256 = sha256_bytes(ctx.doc.raw_text.as_bytes());
    let stale_dependents = crate::graph::count_direct_card_uses(ctx.ws, &ctx.td.slug, ctx.card_id);
    let manuscript_slots = ctx.manuscript_slots;
    let ev = ctx.td.evidence.get(ctx.card_id);
    let has_current_referee =
        ev.and_then(|e| e.referee.as_ref()).is_some() && !ctx.st.referee_stale;
    let first_failing_check = ctx
        .doc
        .frontmatter
        .checks
        .iter()
        .find(|ch| {
            ev.and_then(|e| e.checks.get(&ch.id)).is_some_and(|r| {
                !r.passed && is_check_receipt_current_cached(ctx.td, ch, r, ctx.st)
            })
        })
        .map(|ch| ch.id.clone());

    let (cat_deps, cat_sources, cat_convs, suspect_sources) = if ctx.mode.is_read_only() {
        (Vec::new(), Vec::new(), Vec::new(), BTreeMap::new())
    } else {
        collect_link_catalogs(ctx.ws, ctx.td, ctx.card_id)
    };

    let mut spool_titles: BTreeMap<String, String> = BTreeMap::new();
    for raw in ctx
        .doc
        .frontmatter
        .deps
        .iter()
        .chain(ctx.doc.frontmatter.sources.iter())
    {
        if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw)
            && let Some(pin) = ctx.ws.spools.get_pin(mount, item_id)
        {
            let lbl = if !pin.locator.trim().is_empty() && pin.locator.trim() != pin.title.trim() {
                format!("{} ({})", pin.title.trim(), pin.locator.trim())
            } else {
                pin.title.trim().to_string()
            };
            if !lbl.is_empty() {
                spool_titles.insert(raw.clone(), lbl);
            }
        }
    }
    let state = serde_json::json!({
        "thread": ctx.td.slug,
        "card": ctx.card_id,
        "kind": ctx.doc.frontmatter.kind.label(),
        "primaryLabel": primary_lbl,
        "secondaryLabel": secondary_lbl,
        "readOnly": ctx.mode.is_read_only(),
        "locked": ctx.st.statement_locked || ctx.st.statement_lock_broken,
        "lockBroken": ctx.st.statement_lock_broken,
        "rawSha256": raw_sha256,
        "merkleHash": ctx.st.short_hash,
        "title": ctx.doc.frontmatter.title,
        "statement": stmt_raw,
        "proof": proof_raw,
        "notes": notes_raw,
        "proofFile": ctx.doc.frontmatter.proof_file,
        "revisitWhen": ctx.doc.frontmatter.revisit_when.as_deref().unwrap_or(""),
        "deps": ctx.doc.frontmatter.deps,
        "targets": ctx.doc.frontmatter.targets,
        "sources": ctx.doc.frontmatter.sources,
        "conventions": ctx.doc.frontmatter.conventions,
        "rawText": if ctx.mode.is_read_only() { "" } else { ctx.doc.raw_text.as_str() },
        "checksCount": ctx.doc.frontmatter.checks.len(),
        "firstFailingCheck": first_failing_check,
        "hasCurrentReferee": has_current_referee,
        "hasCurrentHumanSignoff": ctx.st.human_current,
        "staleDependents": stale_dependents,
        "manuscriptSlots": manuscript_slots,
        "catalog": {
            "deps": cat_deps,
            "targets": cat_deps,
            "sources": cat_sources,
            "conventions": cat_convs,
        },
        "suspectSources": suspect_sources,
        "spoolTitles": spool_titles,
        "activeJobs": ctx.active_jobs,
    });
    json_for_script(&state)
}

fn render_header(ctx: &CardModalCtx<'_>, is_static_page: bool) -> String {
    let glyph = crate::graph::card_status_glyph(ctx.st);
    let kind_lbl = card_kind_code(ctx.doc.frontmatter.kind);
    let status_chip = render_status_chip(glyph.tone, glyph.quiet_code, glyph.human_verified);
    let lock_tag = if ctx.st.statement_lock_broken {
        r#"<span class="cm-lock-tag is-err" title="Statement lock broken">LOCK BROKEN</span>"#
    } else if ctx.st.statement_locked {
        r#"<span class="cm-lock-tag" title="Statement locked">LOCKED</span>"#
    } else {
        ""
    };
    let ro_tag = if ctx.mode.is_read_only() && !is_static_page {
        r#"<span class="c-kind" title="Server is running in read-only mode">READ-ONLY</span>"#
    } else {
        ""
    };
    let lifecycle_tag = match ctx.doc.frontmatter.lifecycle {
        Lifecycle::Active => String::new(),
        other => format!(
            r#"<span class="cm-inline-tag mono">{}</span>"#,
            escape_html(&other.to_string())
        ),
    };

    let t_esc = escape_html(&ctx.td.slug);
    let c_esc = escape_html(ctx.card_id);
    let title_esc = escape_html(&ctx.doc.frontmatter.title);
    let state_label = if ctx.st.statement_lock_broken {
        ctx.st
            .label
            .strip_suffix(" [lock broken]")
            .unwrap_or(&ctx.st.label)
    } else {
        ctx.st.label.as_str()
    };
    let state_esc = escape_html(state_label);
    let hash_esc = escape_html(&ctx.st.short_hash);

    let back_btn = if is_static_page {
        String::new()
    } else {
        r#"<button type="button" class="btn xs ghost cm-back-btn" data-cm-back="1" title="Return to previous card (Alt+Left)" hidden>&larr; Back</button>"#.to_string()
    };
    let slug_html = if is_static_page {
        format!(r#"<span class="mono subtle cm-slug">{t_esc}/{c_esc}</span>"#)
    } else {
        format!(
            r#"<button type="button" class="cm-slug-btn" data-cm-copy-text="{t_esc}/{c_esc}" title="Copy card reference">{t_esc}/{c_esc}</button>"#
        )
    };
    let title_tag = if is_static_page {
        format!(r#"<h1 class="cm-title" id="card-modal-title">{title_esc}</h1>"#)
    } else {
        format!(r#"<h2 class="cm-title" id="card-modal-title">{title_esc}</h2>"#)
    };

    let has_expandable = ctx
        .ws
        .effective_conventions(&ctx.td.slug)
        .values()
        .any(|(cv, _, _)| cv.normalized_expanded_tex().is_some());
    let notation_btn = if has_expandable {
        r#"<button type="button" class="btn ctrl-sm ghost btn-topbar-notation" data-ac-notation-toggle="1" aria-pressed="false" title="Toggle compact or expanded math notation (Shift+E)"><span class="notation-glyph" aria-hidden="true">&harr;</span><span class="notation-label">Compact</span></button>"#
    } else {
        ""
    };
    let head_acts = if is_static_page {
        format!(
            r#"{notation_btn}<a class="btn ctrl-sm ghost" href="/t/{t_esc}/graph" title="Open Board">Board</a>"#
        )
    } else {
        let edit_btn = if !ctx.mode.is_read_only() {
            r#"<button type="button" class="btn ctrl-sm" data-cm-act="edit-card">Edit card</button>"#
        } else {
            ""
        };
        let show_board = format!(
            r#"<a class="btn ctrl-sm ghost" href="/t/{t_esc}/graph?select={c_esc}" data-cm-show-board="1" title="Focus this card on the Board">Show on Board</a>"#
        );
        format!(
            r#"{notation_btn}{edit_btn}{show_board}<button type="button" class="btn ctrl-sm ghost cm-close-btn" data-cm-close="1" aria-label="Close card modal" title="Close (Esc)">&times;</button>"#
        )
    };

    format!(
        r#"<div class="cm-head">
  <div class="cm-head-main">
    <div class="cm-head-meta">
      {back_btn}
      <span class="c-kind">{kind_lbl}</span>
      {status_chip}
      <span class="small muted">{state_esc}</span>
      {lock_tag}{ro_tag}{lifecycle_tag}
      {slug_html}
      <code class="cm-hash" title="Card revision hash">{hash_esc}</code>
    </div>
    {title_tag}
  </div>
  <div class="cm-head-acts">{head_acts}</div>
</div>"#
    )
}

pub(super) fn resolve_card_lean_file(doc: &ClaimDoc) -> Option<&str> {
    doc.frontmatter
        .lean_file
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            doc.frontmatter
                .checks
                .iter()
                .find(|c| c.kind == crate::model::CheckKind::FormalProof)
                .map(|c| c.path.trim())
                .filter(|s| !s.is_empty())
        })
}

pub(super) fn render_card_studio_inner(ctx: &CardModalCtx<'_>, is_static_page: bool) -> String {
    let header_html = render_header(ctx, is_static_page);
    let is_claim = ctx.doc.frontmatter.kind == CardKind::Claim;
    let has_lean = resolve_card_lean_file(ctx.doc).is_some();
    let ref_payload = build_referee_report_payload(ctx.td, ctx.ws_eval, ctx.card_id);
    let ref_count = ref_payload.as_ref().map_or(0, |p| p.total_runs());
    let blockers = if ctx.doc.frontmatter.kind == CardKind::DeadEnd {
        Vec::new()
    } else {
        collect_card_blockers(ctx.td, ctx.st, ctx.card_id)
    };
    let blk_badge = if !blockers.is_empty() {
        let tone = if crate::graph::card_status_glyph(ctx.st).tone == "err" {
            "err"
        } else {
            "warn"
        };
        format!(
            r#"<span class="cm-tab-cnt {tone}">({})</span>"#,
            blockers.len()
        )
    } else {
        String::new()
    };

    let preview_tab = if !ctx.mode.is_read_only() && !is_static_page {
        r#"<button type="button" class="cm-tab" data-cm-tab="preview" role="tab" aria-selected="false" hidden>Preview</button>"#
    } else {
        ""
    };
    let diff_tab = if !is_static_page {
        r#"<button type="button" class="cm-tab" data-cm-tab="diff" role="tab" aria-selected="false">Diff</button>"#
    } else {
        ""
    };
    let ref_tab = if is_claim && (!is_static_page || ref_payload.is_some()) {
        format!(
            r#"<button type="button" class="cm-tab" data-cm-tab="referee" role="tab" aria-selected="false">Referee<span class="cm-tab-cnt">({ref_count})</span></button>"#
        )
    } else {
        String::new()
    };
    let lean_tab = if has_lean {
        r#"<button type="button" class="cm-tab" data-cm-tab="lean" role="tab" aria-selected="false">Lean</button>"#
    } else {
        ""
    };
    let expand_btn = if !is_static_page {
        r#"<button type="button" class="btn xs ghost cm-expand-btn" data-cm-act="toggle-expand" title="Toggle full-width right pane" hidden>Expand</button>"#
    } else {
        ""
    };

    let right_tabs = format!(
        r#"<div class="cm-right-tabs">
  <div class="cm-right-tabs-l" role="tablist">
    {preview_tab}
    <button type="button" class="cm-tab is-active" data-cm-tab="audit" role="tab" aria-selected="true">Audit{blk_badge}</button>
    {diff_tab}{ref_tab}{lean_tab}
  </div>
  {expand_btn}
</div>"#
    );

    let read_col = read::render_read_column(ctx);
    let audit_panel = audit::render_audit_panel(ctx);
    let preview_panel = if !ctx.mode.is_read_only() && !is_static_page {
        r#"<div class="cm-right-pane" data-cm-panel="preview" hidden><div class="cm-right-scroll"><div class="cm-comp-pad" id="cm-live-preview"></div></div></div>"#
    } else {
        ""
    };
    let diff_panel = if !is_static_page {
        r#"<div class="cm-right-pane" data-cm-panel="diff" hidden><div class="cm-right-scroll"><div class="cm-comp-pad" id="cm-diff-body"><div class="small muted">Loading diff...</div></div></div></div>"#
    } else {
        ""
    };
    let ref_panel = if is_claim && (!is_static_page || ref_payload.is_some()) {
        audit::render_referee_panel(ctx, ref_payload.as_ref())
    } else {
        String::new()
    };
    let lean_panel = if has_lean {
        audit::render_lean_panel(ctx)
    } else {
        String::new()
    };

    let sash_html = if is_static_page {
        r#"<div class="cm-sash is-static" aria-hidden="true"></div>"#
    } else {
        r#"<div class="cm-sash" id="cm-sash" role="separator" aria-orientation="vertical" title="Drag to resize · Double-click to reset"></div>"#
    };

    let modal_data_scripts = if is_static_page {
        String::new()
    } else {
        let macros_json = json_for_script(&thread_katex_macros(ctx.ws, &ctx.td.slug));
        let origins_json = json_for_script(&super::shell::thread_symbol_origins_map(
            ctx.ws,
            &ctx.td.slug,
        ));
        let ac_convs_json =
            json_for_script(&super::shell::thread_ac_conventions(ctx.ws, &ctx.td.slug));
        format!(
            r#"<script type="application/json" data-cm-macros="1">{macros_json}</script>
  <script type="application/json" data-cm-origins="1">{origins_json}</script>
  <script type="application/json" data-cm-ac-conventions="1">{ac_convs_json}</script>
  <script type="application/json" data-cm-state="1">{}</script>"#,
            build_modal_state_json(ctx)
        )
    };
    let t_esc = escape_html(&ctx.td.slug);
    let c_esc = escape_html(ctx.card_id);
    let card_key_slash = format!("{}/{}", ctx.td.slug, ctx.card_id);
    let diags_html = if !ctx.ws_eval.diagnostics.is_empty() {
        let mut seen = std::collections::HashSet::new();
        let unique: Vec<&str> = ctx
            .ws_eval
            .diagnostics
            .iter()
            .map(String::as_str)
            .filter(|d| seen.insert(*d))
            .collect();
        let (local_diags, other_diags): (Vec<&str>, Vec<&str>) = unique
            .into_iter()
            .partition(|d| d.contains(&card_key_slash) || d.contains(ctx.card_id));
        let mut parts = String::new();
        if !local_diags.is_empty() {
            if local_diags.len() == 1 {
                parts.push_str(&format!(
                    r#"<div><strong>Workspace diagnostic:</strong> {}</div>"#,
                    escape_html(local_diags[0])
                ));
            } else {
                let items: String = local_diags
                    .iter()
                    .map(|d| format!("<li>{}</li>", escape_html(d)))
                    .collect();
                parts.push_str(&format!(
                    r#"<div><strong>Workspace diagnostics ({})</strong><ul class="cm-diag-list">{items}</ul></div>"#,
                    local_diags.len()
                ));
            }
        }
        if !other_diags.is_empty() {
            let items: String = other_diags
                .iter()
                .map(|d| format!("<li>{}</li>", escape_html(d)))
                .collect();
            let noun = if other_diags.len() == 1 {
                "other workspace diagnostic"
            } else {
                "other workspace diagnostics"
            };
            parts.push_str(&format!(
                r#"<details class="cm-diag-other"><summary class="small" style="cursor:pointer">{} {noun}</summary><ul class="cm-diag-list">{items}</ul></details>"#,
                other_diags.len()
            ));
        }
        format!(r#"<div class="alert warning cm-diag-bar">{parts}</div>"#)
    } else {
        String::new()
    };

    format!(
        r##"<div class="cm-shell" data-cm-card="{t_esc}/{c_esc}">
  {header_html}{diags_html}
  <div class="cm-body">
    <div class="cm-grid" id="cm-grid">
      <div class="cm-doc-col" data-cm-doc-col="1">{read_col}</div>
      {sash_html}
      <aside class="cm-right-col">
        {right_tabs}
        {preview_panel}{audit_panel}{diff_panel}{ref_panel}{lean_panel}
      </aside>
    </div>
  </div>
  <div id="cm-conflict-slot" style="display:contents"></div>
  <div id="cm-edit-foot-slot" style="display:contents"></div>
  {modal_data_scripts}
</div>"##
    )
}

/// Card Studio Modal HTML fragment (`GET /t/{thread}/c/{claim}/modal`).
/// Mounted into `<dialog id="card-modal"><div class="cm-mount">` by `assets/js/card-modal.js`.
pub fn render_card_modal_fragment(req: &CardModalRenderReq<'_>) -> String {
    let Some(doc) = req.td.claims.get(req.card_id) else {
        return r#"<div class="cm-shell"><div class="cm-loading">Card not found.</div></div>"#
            .to_string();
    };
    let Some(st) = req.ws_eval.card(&req.td.slug, req.card_id) else {
        return r#"<div class="cm-shell"><div class="cm-loading">Card state unavailable.</div></div>"#
            .to_string();
    };
    let ctx = CardModalCtx {
        ws: req.ws,
        td: req.td,
        ws_eval: req.ws_eval,
        doc,
        st,
        card_id: req.card_id,
        mode: req.mode,
        drivers: req.drivers,
        default_referee_driver: req.default_referee_driver,
        active_jobs: req.active_jobs,
        auto_fidelity_label: req.auto_fidelity_label,
        manuscript_slots: req.manuscript_slots,
    };
    render_card_studio_inner(&ctx, false)
}
