use super::shell::thread_katex_macros;
use super::ui::badge_class;
use crate::markdown::{escape_html, render_markdown_for_card};
use crate::merkle::WorkspaceEvaluation;
use crate::model::{CardKind, EpistemicState, ThreadStatus};
use crate::web::state::json_for_script;
use crate::workspace::Workspace;

fn render_katex_macros_script(ws: &Workspace, thread: &str) -> String {
    let macros = thread_katex_macros(ws, thread);
    format!(
        r#"<script type="application/json" data-katex-macros="1">{}</script>"#,
        json_for_script(&macros)
    )
}

const LOCK_ICON_10: &str = r#"<svg class="pm-lock-ic" width="10" height="10" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5" aria-hidden="true"><rect x="3" y="7" width="10" height="7" rx="1"/><path d="M5.5 7V5a2.5 2.5 0 0 1 5 0v2"/></svg>"#;

/// Extract the rendered statement body for a premise peek (keeps prose crisp and bounded).
fn render_statement_snippet(ws: &Workspace, thread: &str, card_id: &str) -> String {
    let Some(doc) = ws.card(thread, card_id) else {
        return r#"<span class="small muted">Card statement unavailable.</span>"#.into();
    };
    let raw = if !doc.statement_section.trim().is_empty() {
        doc.statement_section.as_str()
    } else {
        doc.body.as_str()
    };
    render_markdown_for_card(raw, ws, thread, card_id)
}

/// Inline cross-thread premise peek box (`GET /t/{thread}/c/{claim}/premise-peek`), injected
/// directly below a clicked cross-thread wikilink inside Workbench prose without leaving the card.
pub fn render_premise_peek_fragment(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    thread: &str,
    card_id: &str,
) -> String {
    let Some(td) = ws.threads.get(thread) else {
        return r#"<div class="wb-premise-peek small muted">Thread not found.</div>"#.into();
    };
    let Some(doc) = td.claims.get(card_id) else {
        return r#"<div class="wb-premise-peek small muted">Card not found.</div>"#.into();
    };
    let Some(st) = ws_eval.card(thread, card_id) else {
        return r#"<div class="wb-premise-peek small muted">Card state unavailable.</div>"#.into();
    };
    let is_settled = td.config.status == ThreadStatus::Settled;
    let glyph = crate::graph::card_status_glyph(st);
    let peek_cls = if is_settled && !st.is_blocked() {
        "wb-premise-peek is-settled"
    } else if st.is_blocked() {
        "wb-premise-peek is-unsettled is-blocked"
    } else {
        "wb-premise-peek is-unsettled"
    };
    let lock = if is_settled || st.statement_locked {
        LOCK_ICON_10
    } else {
        ""
    };
    let (chip_cls, chip_lbl) = if st.is_blocked() {
        ("err", format!("{} &middot; {}", td.config.status, st.label))
    } else if is_settled {
        ("ok", "Settled".to_string())
    } else {
        ("warn", format!("Active &middot; {}", st.label))
    };
    let stmt_html = render_statement_snippet(ws, thread, card_id);
    let convs = if doc.frontmatter.conventions.is_empty() {
        String::new()
    } else {
        format!(
            "conv: {}",
            escape_html(&doc.frontmatter.conventions.join(", "))
        )
    };
    let lock_txt = if st.statement_locked {
        "locked"
    } else {
        "unlocked"
    };
    let status_meta = if st.state == EpistemicState::RefereeGap {
        r#"<span class="pm-st-err">open referee GAP</span>"#.to_string()
    } else if st.is_blocked() {
        format!(
            r#"<span class="pm-st-err">{}</span>"#,
            escape_html(&st.label)
        )
    } else if !convs.is_empty() {
        format!(r#"<span>{convs}</span>"#)
    } else {
        format!(
            r#"<span>thread {}</span>"#,
            escape_html(td.config.status.label())
        )
    };
    let te = escape_html(thread);
    let ce = escape_html(card_id);
    let title_e = escape_html(&doc.frontmatter.title);
    let dot_cls = glyph.tone;

    let macros_script = render_katex_macros_script(ws, thread);
    format!(
        r#"<div class="{peek_cls} katex-macro-scope" data-peek-key="{te}/{ce}">
  {macros_script}
  <div class="wb-premise-peek-head">
    <span class="wb-premise-peek-id">
      <span class="st-dot {dot_cls}"></span>
      {lock}
      <span class="mono">{te}/{ce}</span>
      <span class="pm-status-chip {chip_cls}">{chip_lbl}</span>
    </span>
    <span class="wb-premise-peek-acts">
      <a href="/t/{te}/c/{ce}" class="mini-peek-btn">Open in {te} &rarr;</a>
      <button type="button" class="mini-peek-btn" data-peek-close="1">Hide</button>
    </span>
  </div>
  <div class="wb-premise-peek-title">{title_e}</div>
  <div class="wb-premise-peek-body prose">{stmt_html}</div>
  <div class="wb-premise-peek-meta mono">
    <span>{hash} &middot; {lock_txt} &middot; {tstatus}</span>
    {status_meta}
  </div>
</div>"#,
        hash = escape_html(&st.short_hash),
        tstatus = escape_html(td.config.status.label()),
    )
}

/// Compact expandable `<details>` row inside Workbench's right-rail `Premises` tab for a
/// cross-thread dependency (`dep_t != active_thread`), letting you read the statement in place.
pub fn render_cross_thread_premise_item(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    dep_t: &str,
    dep_c: &str,
    unlink_html: &str,
) -> Option<String> {
    let td = ws.threads.get(dep_t)?;
    let dc = td.claims.get(dep_c)?;
    let dst = ws_eval.card(dep_t, dep_c)?;

    let is_settled = td.config.status == ThreadStatus::Settled;
    let bcls = badge_class(dst.tone);
    let ktag = dc
        .frontmatter
        .kind
        .short_badge()
        .map(|b| format!(r#"<span class="rr-tag-prefix">[{b}]</span>"#))
        .unwrap_or_default();
    let lock = if is_settled || dst.statement_locked {
        LOCK_ICON_10
    } else {
        ""
    };
    let item_cls = if !is_settled && dst.is_blocked() {
        "premise-item premise-cross is-unsettled-blocked"
    } else if !is_settled {
        "premise-item premise-cross is-unsettled"
    } else {
        "premise-item premise-cross is-settled"
    };
    let stmt_html = render_statement_snippet(ws, dep_t, dep_c);
    let note_txt = if is_settled {
        "settled &middot; locked".to_string()
    } else if dst.is_blocked() {
        format!(
            r#"<span class="pm-warn-txt">active &middot; {}</span>"#,
            escape_html(&dst.label)
        )
    } else {
        format!("active &middot; {}", escape_html(&dst.label))
    };
    let kind_hint = if dc.frontmatter.kind == CardKind::Claim {
        ""
    } else {
        " &middot; non-claim"
    };
    let dt_e = escape_html(dep_t);
    let dc_e = escape_html(dep_c);
    let foot = if unlink_html.is_empty() {
        String::new()
    } else {
        format!(r#"<div class="premise-foot">{unlink_html}</div>"#)
    };

    let macros_script = render_katex_macros_script(ws, dep_t);
    Some(format!(
        r#"<div class="{item_cls}">
  <details class="premise-peek-details">
    <summary class="link-row premise-peek-summary">
      <span class="premise-peek-label">{lock}<span class="rr-tag-prefix">{dt_e}/</span>{ktag}{title}</span>
      <span class="rr-status-inline {bcls}"><span class="rr-dot {bcls}"></span>{lbl}</span>
    </summary>
    <div class="premise-peek-expand katex-macro-scope">
      {macros_script}
      <div class="prose premise-peek-prose">{stmt_html}</div>
      <div class="premise-peek-bar mono">
        <span>{hash} &middot; {note_txt}{kind_hint}</span>
        <a href="/t/{dt_e}/c/{dc_e}">Open &rarr;</a>
      </div>
    </div>
  </details>
  {foot}
</div>"#,
        title = escape_html(&dc.frontmatter.title),
        lbl = escape_html(&dst.label),
        hash = escape_html(&dst.short_hash),
    ))
}
