use super::super::ui::render_status_chip;
use crate::library::parse_source_ref;
use crate::markdown::{escape_html, render_markdown_in_workspace};
use crate::merkle::WorkspaceEvaluation;
use crate::model::{CardKind, TaintCategory};
use crate::workspace::{ThreadData, Workspace};

pub(crate) fn spool_ref_dot_tone(ws: &Workspace, mount: &str, item_id: &str) -> &'static str {
    if ws.spools.get_mount(mount).is_none() || ws.spools.get_suspect(mount, item_id).is_some() {
        "err"
    } else if ws.spools.get_pin(mount, item_id).is_some() {
        "ok"
    } else {
        "warn"
    }
}

fn append_preview_sources(ctx_html: &mut String, ws: &Workspace, sources: &[String]) {
    if sources.is_empty() {
        return;
    }
    ctx_html.push_str(&format!(
        r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">CITED EXCERPTS ({})</div><div class="cb-prev-chips">"#,
        sources.len()
    ));
    for raw in sources {
        let dot_tone = if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw) {
            spool_ref_dot_tone(ws, mount, item_id)
        } else {
            let (sid, ex_opt) = parse_source_ref(raw);
            if let Some(ex) = ex_opt {
                if let Some(ed) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) {
                    crate::graph::excerpt_status_glyph(&ws.library, sid, ex, ed).tone
                } else {
                    "err"
                }
            } else {
                "mute"
            }
        };
        ctx_html.push_str(&format!(
            r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="src:{raw_esc}"><span class="st-dot {dot_tone}"></span><span>{raw_esc}</span></button>"#,
            raw_esc = escape_html(raw),
        ));
    }
    ctx_html.push_str("</div>");
}

fn append_preview_deps(
    ctx_html: &mut String,
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    td_slug: &str,
    deps: &[String],
    is_dead_end: bool,
) {
    if deps.is_empty() {
        return;
    }
    let up_lbl = if is_dead_end {
        "BRANCHED FROM"
    } else {
        "PREREQUISITES"
    };
    ctx_html.push_str(&format!(
        r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">{up_lbl} ({})</div><div class="cb-prev-chips">"#,
        deps.len()
    ));
    for raw_dep in deps {
        if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw_dep) {
            let tone = spool_ref_dot_tone(ws, mount, item_id);
            let raw_esc = escape_html(raw_dep);
            ctx_html.push_str(&format!(
                r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="src:{raw_esc}"><span class="st-dot {tone}"></span><span>{raw_esc}</span></button>"#,
            ));
            continue;
        }
        let (dt, dc) = crate::merkle::parse_card_ref(td_slug, raw_dep);
        let tone = ws_eval
            .card(dt, dc)
            .map(|s| crate::graph::card_status_glyph(s).tone)
            .unwrap_or("err");
        let label = if dt == td_slug {
            dc.to_string()
        } else {
            format!("{dt}/{dc}")
        };
        ctx_html.push_str(&format!(
            r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="card:{dt_e}/{dc_e}"><span class="st-dot {tone}"></span><span>{lbl}</span></button>"#,
            dt_e = escape_html(dt),
            dc_e = escape_html(dc),
            lbl = escape_html(&label),
        ));
    }
    ctx_html.push_str("</div>");
}

/// Collect active blocker/attention lines (`(is_error, message)`) for a non-dead-end card.
/// Shared by Board's `#cb-preview-drawer` and the global floating Card Modal.
pub(crate) fn collect_card_blockers(
    td: &ThreadData,
    st: &crate::model::DerivedClaimState,
    card_id: &str,
) -> Vec<(bool, String)> {
    let mut blockers: Vec<(bool, String)> = Vec::new();
    if st.statement_lock_broken {
        blockers.push((true, "Statement lock broken.".into()));
    }
    if let Some(r) = td.evidence.get(card_id).and_then(|e| e.referee.as_ref())
        && st.referee_current
        && matches!(
            r.verdict,
            crate::model::RefereeVerdict::Fail
                | crate::model::RefereeVerdict::Gap
                | crate::model::RefereeVerdict::Abstain
        )
        && let Some(lead) = r.lead_finding(200)
    {
        let prefix = if r.is_precheck() {
            "Pre-check"
        } else if r.verdict == crate::model::RefereeVerdict::Fail {
            "Referee FAIL"
        } else if r.verdict == crate::model::RefereeVerdict::Abstain {
            "Referee ABSTAIN"
        } else {
            "Referee GAP"
        };
        blockers.push((
            r.verdict != crate::model::RefereeVerdict::Abstain,
            format!("{prefix}: {lead}"),
        ));
    }
    if st.check_modified_since_referee {
        blockers.push((
            false,
            "Check script modified since last referee pass.".into(),
        ));
    }
    for te in &st.taint_entries {
        let is_err = matches!(
            te.category,
            TaintCategory::Structural | TaintCategory::SuspectSource
        );
        let already_summarized = te.kind == crate::model::TaintKind::StatementLockBroken
            || (te.kind == crate::model::TaintKind::DependencyCycle
                && st.state == crate::model::EpistemicState::Cycle)
            || (te.kind == crate::model::TaintKind::FormalCheckModified
                && st.check_modified_since_referee)
            || (te.kind == crate::model::TaintKind::OpenRefereeGap
                && st.state == crate::model::EpistemicState::RefereeGap)
            || (te.kind == crate::model::TaintKind::AbstainSignoffNoteRequired
                && st.state == crate::model::EpistemicState::RefereeAbstain);
        if !already_summarized {
            blockers.push((is_err, te.message.clone()));
        }
    }
    blockers
}

/// Collect direct live downstream dependents (`(thread, card_id, tone)`) for a card.
/// Shared by Board's `#cb-preview-drawer` and the global floating Card Modal.
pub(crate) fn collect_card_downstream(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    thread_slug: &str,
    card_id: &str,
) -> Vec<(String, String, &'static str)> {
    let mut down_cards: Vec<(String, String, &'static str)> = Vec::new();
    for (ot, otd) in &ws.threads {
        for (oc, odoc) in &otd.claims {
            if odoc.frontmatter.lifecycle != crate::model::Lifecycle::Active
                || odoc.frontmatter.kind == CardKind::DeadEnd
            {
                continue;
            }
            if odoc.frontmatter.deps.iter().any(|raw| {
                let (dt, dc) = crate::merkle::parse_card_ref(ot, raw);
                dt == thread_slug && dc == card_id
            }) {
                let tone = ws_eval
                    .card(ot, oc)
                    .map(|s| crate::graph::card_status_glyph(s).tone)
                    .unwrap_or("mute");
                down_cards.push((ot.clone(), oc.clone(), tone));
            }
        }
    }
    down_cards
}

/// Collect dead ends targeting or branching from a card (`(thread, card_id, glyph, title)`).
pub(crate) fn collect_card_dead_ends<'a>(
    ws: &'a Workspace,
    thread_slug: &str,
    card_id: &str,
) -> Vec<(String, String, &'static str, &'a str)> {
    let mut seen_d = std::collections::BTreeSet::new();
    let mut dead_links: Vec<(String, String, &'static str, &'a str)> = Vec::new();
    for (dt, dc, ddoc) in ws.dead_ends_targeting(thread_slug, card_id) {
        if seen_d.insert((dt.to_string(), dc.to_string())) {
            dead_links.push((dt.to_string(), dc.to_string(), "×", &ddoc.frontmatter.title));
        }
    }
    for (dt, dc, ddoc) in ws.dead_ends_branching_from(thread_slug, card_id) {
        if seen_d.insert((dt.to_string(), dc.to_string())) {
            dead_links.push((dt.to_string(), dc.to_string(), "↘", &ddoc.frontmatter.title));
        }
    }
    dead_links
}

/// Read-only 2-column KaTeX preview drawer fragment for a workspace card (`GET /t/{t}/c/{c}/preview-drawer`).
pub fn render_card_preview_drawer(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    card_id: &str,
) -> String {
    let Some(doc) = td.claims.get(card_id) else {
        return r#"<div class="cb-preview-math-col small muted">Card not found.</div>"#.into();
    };
    let Some(st) = ws_eval.card(&td.slug, card_id) else {
        return r#"<div class="cb-preview-math-col small muted">Card state unavailable.</div>"#
            .into();
    };
    let rendered = crate::markdown::render_markdown_for_card(&doc.body, ws, &td.slug, card_id);

    // Right column: active blockers (or dead-end metadata) + cited SRC excerpts + upstream/downstream jump buttons
    let mut ctx_html = String::new();
    let is_dead_end = doc.frontmatter.kind == CardKind::DeadEnd;
    if is_dead_end {
        ctx_html.push_str(r#"<div class="cb-prev-sec-lbl mono">DEAD END</div>"#);
        let st_msg = if st.has_failed_check {
            "Check error on dead-end script (fix script before counting as a counterexample witness)."
        } else if st.has_cx_witness {
            "Confirmed counterexample witness (excluded from Frontier &amp; Referee)."
        } else {
            "Pruned approach (excluded from Frontier &amp; Referee)."
        };
        ctx_html.push_str(&format!(
            r#"<div class="small muted" style="margin-bottom:8px">{st_msg}</div>"#
        ));
        if let Some(rev) = doc
            .frontmatter
            .revisit_when
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            ctx_html.push_str(&format!(
                r#"<div class="cb-prev-sec-lbl mono" style="margin-top:8px">REVISIT WHEN</div><div class="ctx-line">{}</div>"#,
                escape_html(rev)
            ));
        }
        if !doc.frontmatter.targets.is_empty() {
            ctx_html.push_str(&format!(
                r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">TARGETS ({})</div><div class="cb-prev-chips">"#,
                doc.frontmatter.targets.len()
            ));
            for raw_t in &doc.frontmatter.targets {
                let (tt, tc) = crate::merkle::parse_card_ref(&td.slug, raw_t);
                let tone = ws_eval
                    .card(tt, tc)
                    .map(|s| crate::graph::card_status_glyph(s).tone)
                    .unwrap_or("warn");
                let label = if tt == td.slug {
                    tc.to_string()
                } else {
                    format!("{tt}/{tc}")
                };
                ctx_html.push_str(&format!(
                    r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="card:{tt_e}/{tc_e}"><span class="st-dot {tone}"></span><span>&times; {lbl}</span></button>"#,
                    tt_e = escape_html(tt),
                    tc_e = escape_html(tc),
                    lbl = escape_html(&label),
                ));
            }
            ctx_html.push_str("</div>");
        }
        if let Some(ev) = td.evidence.get(card_id) {
            for ch in &doc.frontmatter.checks {
                if let Some(rec) = ev.checks.get(&ch.id) {
                    let out = if !rec.stderr_tail.trim().is_empty() {
                        rec.stderr_tail.trim()
                    } else {
                        rec.stdout_tail.trim()
                    };
                    if !out.is_empty() {
                        let snippet: String = out.chars().take(360).collect();
                        ctx_html.push_str(&format!(
                            r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">WITNESS OUTPUT (exit {})</div><pre class="rr-code-pre">{}</pre>"#,
                            rec.exit_code,
                            escape_html(&snippet)
                        ));
                        break;
                    }
                }
            }
        }
    } else {
        ctx_html.push_str(r#"<div class="cb-prev-sec-lbl mono">ATTENTION &amp; BLOCKERS</div>"#);
        let blockers = collect_card_blockers(td, st, card_id);
        if blockers.is_empty() {
            ctx_html.push_str(
                r#"<div class="small t-ok" style="margin-bottom:10px">Clean on current revision.</div>"#,
            );
        } else {
            for (is_err, msg) in blockers.iter().take(6) {
                let cls = if *is_err { "ctx-line err" } else { "ctx-line" };
                ctx_html.push_str(&format!(r#"<div class="{cls}">{}</div>"#, escape_html(msg)));
            }
        }
        if doc.frontmatter.kind == CardKind::Claim
            && st.human_current
            && let Some(hs) = td
                .evidence
                .get(card_id)
                .and_then(|e| e.human_signoff.as_ref())
        {
            let by_html = hs
                .signed_by
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!(" by {}", escape_html(s.trim())))
                .unwrap_or_default();
            let waived_html = if st.referee_gap_waived {
                " &middot; waived gap"
            } else {
                ""
            };
            let note_html = if hs.note.trim().is_empty() {
                String::new()
            } else {
                format!(" ({})", escape_html(hs.note.trim()))
            };
            ctx_html.push_str(&format!(
                r#"<div class="small muted" style="margin-bottom:8px">Human sign-off: <code>{}</code>{by_html}{waived_html}{note_html}</div>"#,
                escape_html(&st.short_hash)
            ));
        }
    }

    // Cited SRC excerpts & spool refs
    append_preview_sources(&mut ctx_html, ws, &doc.frontmatter.sources);

    // Direct upstream deps (or Branched from on DEAD cards)
    append_preview_deps(
        &mut ctx_html,
        ws,
        ws_eval,
        &td.slug,
        &doc.frontmatter.deps,
        is_dead_end,
    );

    // Direct dependents (live cards only)
    let down_cards = collect_card_downstream(ws, ws_eval, &td.slug, card_id);
    if !down_cards.is_empty() {
        ctx_html.push_str(&format!(
            r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">DEPENDENTS ({})</div><div class="cb-prev-chips">"#,
            down_cards.len()
        ));
        for (ot, oc, tone) in &down_cards {
            let lbl = if ot == &td.slug {
                oc.clone()
            } else {
                format!("{ot}/{oc}")
            };
            ctx_html.push_str(&format!(
                r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="card:{ot_e}/{oc_e}"><span class="st-dot {tone}"></span><span>{lbl_e}</span></button>"#,
                ot_e = escape_html(ot),
                oc_e = escape_html(oc),
                lbl_e = escape_html(&lbl),
            ));
        }
        ctx_html.push_str("</div>");
    }

    if !is_dead_end {
        let dead_links = collect_card_dead_ends(ws, &td.slug, card_id);
        if !dead_links.is_empty() {
            ctx_html.push_str(&format!(
                r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">PRUNED APPROACHES ({})</div><div class="cb-prev-chips">"#,
                dead_links.len()
            ));
            for (dt, dc, glyph_ch, title) in &dead_links {
                ctx_html.push_str(&format!(
                    r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="dead:{dt_e}/{dc_e}"><span class="mono t-mute">{glyph_ch}</span><span>{title_e}</span></button>"#,
                    dt_e = escape_html(dt),
                    dc_e = escape_html(dc),
                    title_e = escape_html(title),
                ));
            }
            ctx_html.push_str("</div>");
        }
    }

    format!(
        r#"<div class="cb-preview-math-col prose">{rendered}</div>
<div class="cb-preview-ctx-col">{ctx_html}</div>"#
    )
}

/// Read-only KaTeX preview drawer fragment for a library `SRC` excerpt (`GET /library/{s}/e/{e}/preview-drawer`).
pub fn render_excerpt_preview_drawer(
    ws: &Workspace,
    default_thread: &str,
    source_id: &str,
    excerpt_slug: &str,
) -> String {
    let Some(ex_doc) = ws
        .library
        .excerpts
        .get(source_id)
        .and_then(|m| m.get(excerpt_slug))
    else {
        return r#"<div class="cb-preview-math-col small muted">Excerpt not found.</div>"#.into();
    };
    let pg = ex_doc
        .frontmatter
        .display_locator()
        .map(|loc| format!(" &middot; {}", escape_html(&loc)))
        .unwrap_or_default();
    let rendered = crate::web::views::ui::render_excerpt_display_html(
        &ex_doc.verbatim_body,
        ws,
        default_thread,
    );
    let notes_html = if ex_doc.notes_section.trim().is_empty() {
        String::new()
    } else {
        format!(
            r#"<div class="cb-prev-sec-lbl mono" style="margin-top:12px">NOTES (UNHASHED)</div><div class="small muted">{}</div>"#,
            render_markdown_in_workspace(&ex_doc.notes_section, ws, default_thread)
        )
    };

    let mut ctx_html = String::new();
    if ex_doc.frontmatter.suspect {
        ctx_html.push_str(r#"<div class="ctx-line err" style="margin-bottom:8px">Flagged suspect: dependent frontier paused until human review.</div>"#);
    } else {
        match ws.library.effective_excerpt_status(source_id, excerpt_slug) {
            crate::library::EffectiveExcerptStatus::UnreadableReceipt => {
                ctx_html.push_str(r#"<div class="ctx-line err" style="margin-bottom:8px">Verification receipt is unreadable. Re-verify against source.</div>"#);
            }
            crate::library::EffectiveExcerptStatus::ModifiedAfterVerify => {
                ctx_html.push_str(r#"<div class="ctx-line" style="margin-bottom:8px">Modified after PDF verification. Re-verify against PDF.</div>"#);
            }
            crate::library::EffectiveExcerptStatus::MissingReceipt => {
                ctx_html.push_str(r#"<div class="ctx-line" style="margin-bottom:8px">Marked verified without a receipt in .evidence/_excerpts/. Re-verify in Library or run autocrank migrate-hashes interactively.</div>"#);
            }
            crate::library::EffectiveExcerptStatus::Verified => {
                if let Some(rec) = ws
                    .library
                    .excerpt_receipts
                    .get(source_id)
                    .and_then(|m| m.get(excerpt_slug))
                {
                    let date_s = rec.verified_at.format("%Y-%m-%d").to_string();
                    let line = match rec.method {
                        crate::model::ExcerptVerifyMethod::HumanVerified => {
                            let by_html = rec
                                .signed_by
                                .as_deref()
                                .filter(|s| !s.trim().is_empty())
                                .map(|s| format!(" by {}", escape_html(s.trim())))
                                .unwrap_or_default();
                            format!("Verified (human){by_html} &middot; {date_s}")
                        }
                        crate::model::ExcerptVerifyMethod::OpenedTexExact => {
                            format!("Verified (opened TeX exact) &middot; {date_s}")
                        }
                    };
                    ctx_html.push_str(&format!(
                        r#"<div class="small muted" style="margin-bottom:8px">{line}</div>"#
                    ));
                }
            }
            crate::library::EffectiveExcerptStatus::Draft
            | crate::library::EffectiveExcerptStatus::OcrUnverified
            | crate::library::EffectiveExcerptStatus::Missing => {}
        }
    }

    // Used by cards
    let mut users: Vec<(String, String)> = Vec::new();
    for (t, td) in &ws.threads {
        for (c, cdoc) in &td.claims {
            if cdoc.frontmatter.lifecycle != crate::model::Lifecycle::Active {
                continue;
            }
            if cdoc.frontmatter.sources.iter().any(|raw| {
                let (s, e) = parse_source_ref(raw);
                s == source_id && e == Some(excerpt_slug)
            }) {
                users.push((t.clone(), c.clone()));
            }
        }
    }
    ctx_html.push_str(&format!(
        r#"<div class="cb-prev-sec-lbl mono">USED BY ({})</div>"#,
        users.len()
    ));
    if users.is_empty() {
        ctx_html.push_str(r#"<div class="small muted">Not directly cited on active cards.</div>"#);
    } else {
        ctx_html.push_str(r#"<div class="cb-prev-chips">"#);
        for (t, c) in &users {
            ctx_html.push_str(&format!(
                r#"<button type="button" class="chip-hairline cb-prev-jump" data-cb-jump="card:{t_e}/{c_e}">{t_e}/{c_e}</button>"#,
                t_e = escape_html(t),
                c_e = escape_html(c),
            ));
        }
        ctx_html.push_str("</div>");
    }

    let t_q = if default_thread.is_empty() {
        String::new()
    } else {
        format!("?t={}", escape_html(default_thread))
    };
    if !ex_doc.frontmatter.context.is_empty() {
        ctx_html.push_str(r#"<div class="cb-prev-sec-lbl mono" style="margin-top:10px">CONTEXT EXCERPTS</div><div class="cb-prev-chips">"#);
        for raw in &ex_doc.frontmatter.context {
            let (cs, ce) = crate::library::resolve_excerpt_context_ref(source_id, raw);
            ctx_html.push_str(&format!(
                r#"<a class="chip-hairline" href="/library/{s}/e/{e}{t_q}" data-excerpt-modal="{s}#{e}">{s}#{e}</a>"#,
                s = escape_html(cs),
                e = escape_html(ce),
            ));
        }
        ctx_html.push_str("</div>");
    }

    let title_esc = escape_html(&ex_doc.frontmatter.title);
    let src_esc = escape_html(source_id);
    let ex_esc = escape_html(excerpt_slug);
    format!(
        r#"<div class="cb-preview-math-col prose" data-excerpt-title="{title_esc}" data-excerpt-source="{src_esc}" data-excerpt-slug="{ex_esc}">
  <div class="cb-prev-sec-lbl mono">VERBATIM EXCERPT{pg}</div>
  {rendered}
  {notes_html}
</div>
<div class="cb-preview-ctx-col">{ctx_html}</div>"#
    )
}

/// Read-only preview drawer fragment for a collapsed source paper stack (`GET /library/{s}/preview-drawer`).
pub fn render_source_preview_drawer(
    ws: &Workspace,
    default_thread: &str,
    source_id: &str,
) -> String {
    let Some(src) = ws.library.index.sources.get(source_id) else {
        return r#"<div class="cb-preview-math-col small muted">Source not found.</div>"#.into();
    };
    let sid_esc = escape_html(source_id);
    let t_q = if default_thread.is_empty() {
        String::new()
    } else {
        format!("?t={}", escape_html(default_thread))
    };
    let mut rows = String::new();
    let mut total = 0usize;
    let mut ver = 0usize;
    let mut susp = 0usize;
    if let Some(ex_map) = ws.library.excerpts.get(source_id) {
        for (ex_slug, doc) in ex_map {
            total += 1;
            if doc.frontmatter.suspect {
                susp += 1;
            } else if ws.library.is_excerpt_verified(source_id, ex_slug) {
                ver += 1;
            }
            let glyph = crate::graph::excerpt_status_glyph(&ws.library, source_id, ex_slug, doc);
            let chip = render_status_chip(glyph.tone, glyph.header_code, false);
            let pg = doc
                .frontmatter
                .display_locator()
                .map(|loc| format!(r#" <span class="mono t-sub">{}</span>"#, escape_html(&loc)))
                .unwrap_or_default();
            rows.push_str(&format!(
                r#"<div class="cb-stack-prev-row">
  <a href="/library/{sid_esc}/e/{es}{t_q}"><strong>{t}</strong>{pg}</a>
  {chip}
</div>"#,
                es = escape_html(ex_slug),
                t = escape_html(&doc.frontmatter.title),
            ));
        }
    }
    if rows.is_empty() {
        rows.push_str(
            r#"<div class="small muted">No excerpts clipped from this source yet.</div>"#,
        );
    }
    let summary = format!(
        "{ver}/{total} verified{}",
        if susp > 0 {
            format!(" · {susp} suspect")
        } else {
            String::new()
        }
    );
    format!(
        r#"<div class="cb-preview-math-col">
  <div class="cb-prev-sec-lbl mono">SOURCE EXCERPTS ({total}) &middot; {sid_esc}</div>
  <div class="cb-stack-prev-list">{rows}</div>
</div>
<div class="cb-preview-ctx-col">
  <div class="cb-prev-sec-lbl mono">PAPER STACK</div>
  <div class="small" style="margin-bottom:6px"><strong>{cit}</strong></div>
  <div class="small muted">{summary} &middot; {prov}</div>
  <div class="small muted" style="margin-top:8px">Click the chevron on this source stack to expand individual excerpts and their citation edges.</div>
</div>"#,
        cit = escape_html(&src.citation),
        prov = escape_html(src.provenance.label()),
    )
}
