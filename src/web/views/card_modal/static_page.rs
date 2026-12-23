use super::{CardModalCtx, CardModalRenderReq, render_card_studio_inner};
use crate::merkle::WorkspaceEvaluation;
use crate::web::types::CardModalActiveJobs;
use crate::web::views::shell::{PageChrome, page_shell};
use crate::workspace::{ThreadData, Workspace};

/// Standalone read-only static HTML card page for `autocrank export` (`t/{slug}/c/{cid}/index.html`),
/// reusing the exact Card Studio Read, Audit, Referee, and Lean renderers without live `fetch()`.
pub fn render_static_card_page(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    card_id: &str,
    chrome: PageChrome<'_>,
) -> String {
    let empty_jobs = CardModalActiveJobs::default();
    let req = CardModalRenderReq {
        ws,
        td,
        ws_eval,
        card_id,
        mode: chrome.mode,
        drivers: None,
        default_referee_driver: None,
        active_jobs: &empty_jobs,
        auto_fidelity_label: None,
        manuscript_slots: 0,
    };
    let Some(doc) = td.claims.get(card_id) else {
        return page_shell(
            ws,
            td,
            "graph",
            "Card not found",
            chrome,
            r#"<main class="cm-static-page"><div class="cm-loading">Card not found.</div></main>"#,
        );
    };
    let Some(st) = ws_eval.card(&td.slug, card_id) else {
        return page_shell(
            ws,
            td,
            "graph",
            &doc.frontmatter.title,
            chrome,
            r#"<main class="cm-static-page"><div class="cm-loading">Card state unavailable.</div></main>"#,
        );
    };
    let ctx = CardModalCtx {
        ws: req.ws,
        td: req.td,
        ws_eval: req.ws_eval,
        doc,
        st,
        card_id,
        mode: req.mode,
        drivers: None,
        default_referee_driver: None,
        active_jobs: req.active_jobs,
        auto_fidelity_label: None,
        manuscript_slots: 0,
    };
    let inner = render_card_studio_inner(&ctx, true);
    let body = format!(r#"<main class="cm-static-page">{inner}</main>"#);
    page_shell(
        ws,
        td,
        "graph",
        &format!("{} \u{00b7} {}", doc.frontmatter.title, td.slug),
        chrome,
        &body,
    )
}
