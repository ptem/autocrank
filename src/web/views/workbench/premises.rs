use super::super::ui::badge_class;
use super::ClaimPaneCtx;
use crate::library::parse_source_ref;
use crate::markdown::{escape_html, render_markdown_in_workspace};
use crate::merkle::{CardKey, parse_card_ref};
use crate::model::*;
use std::collections::BTreeSet;

pub(super) fn render_upstream_cards(ctx: &ClaimPaneCtx<'_>) -> String {
    let mut upstream_html = String::new();
    for d in &ctx.doc.frontmatter.deps {
        let (dep_t, dep_c) = parse_card_ref(&ctx.td.slug, d);
        if let (Some(dc), Some(dst)) = (ctx.ws.card(dep_t, dep_c), ctx.ws_eval.card(dep_t, dep_c)) {
            let disp_title = if dep_t != ctx.td.slug {
                format!("{dep_t}: {}", dc.frontmatter.title)
            } else {
                dc.frontmatter.title.clone()
            };
            let unlink = ctx.unlink_form("deps", d, "upstream card", &disp_title);
            if dep_t != ctx.td.slug
                && let Some(cross_html) =
                    super::super::premise_peek::render_cross_thread_premise_item(
                        ctx.ws,
                        ctx.ws_eval,
                        dep_t,
                        dep_c,
                        &unlink,
                    )
            {
                upstream_html.push_str(&cross_html);
                continue;
            }
            let foot = if unlink.is_empty() {
                String::new()
            } else {
                format!(r#"<div class="premise-foot">{unlink}</div>"#)
            };
            let ktag = dc
                .frontmatter
                .kind
                .short_badge()
                .map(|b| format!(r#"<span class="rr-tag-prefix">[{b}]</span>"#))
                .unwrap_or_default();
            let bcls = badge_class(dst.tone);
            upstream_html.push_str(&format!(
                r#"<div class="premise-item">
  <div class="link-row">
    <a href="/t/{dt}/c/{dc}">{ktag}{title}</a>
    <span class="rr-status-inline {bcls}"><span class="rr-dot {bcls}"></span>{lbl}</span>
  </div>
  {foot}
</div>"#,
                dt = escape_html(dep_t),
                dc = escape_html(dep_c),
                title = escape_html(&dc.frontmatter.title),
                lbl = escape_html(&dst.label),
            ));
        } else {
            let unlink = ctx.unlink_form("deps", d, "upstream card", d);
            let foot = if unlink.is_empty() {
                String::new()
            } else {
                format!(r#"<div class="premise-foot">{unlink}</div>"#)
            };
            upstream_html.push_str(&format!(
                r#"<div class="premise-item"><div class="link-row"><span class="rr-status-inline error"><code>{}</code> (missing)</span></div>{foot}</div>"#,
                escape_html(d)
            ));
        }
    }
    if upstream_html.is_empty() {
        upstream_html.push_str(r#"<div class="small muted">No upstream cards linked.</div>"#);
    }
    upstream_html
}

pub(super) fn render_cited_sources(ctx: &ClaimPaneCtx<'_>) -> String {
    let mut sources_html = String::new();
    let lib_t_q = ctx.lib_thread_query();
    for raw_ref in &ctx.doc.frontmatter.sources {
        let (sid, ex_opt) = parse_source_ref(raw_ref);
        if let Some(ex) = ex_opt {
            if let Some(ex_doc) = ctx.ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) {
                let glyph = crate::graph::excerpt_status_glyph(&ctx.ws.library, sid, ex, ex_doc);
                let bcls = if ex_doc.frontmatter.has_erratum() {
                    "error"
                } else {
                    match glyph.tone {
                        "ok" => "success",
                        "warn" => "warning",
                        "err" => "error",
                        _ => "muted",
                    }
                };
                let status_label = if ex_doc.frontmatter.suspect {
                    "suspect"
                } else if ex_doc.frontmatter.has_erratum() {
                    "erratum"
                } else {
                    ctx.ws
                        .library
                        .effective_excerpt_status(sid, ex)
                        .short_label()
                };
                let ex_rendered = render_markdown_in_workspace(&ex_doc.body, ctx.ws, &ctx.td.slug);
                let src_entry = ctx.ws.library.index.sources.get(sid);
                let src_cit = src_entry.map_or(sid, |s| s.citation.as_str());
                let flag_note = super::super::source_flags::source_scan_flags_for(ctx.ws, sid);
                let loc_suffix = ex_doc
                    .frontmatter
                    .display_locator()
                    .map(|l| format!(" &middot; {}", escape_html(&l)))
                    .unwrap_or_default();
                let open_lbl = if src_entry.is_some_and(|s| s.expects_pdf_blob()) {
                    "Open side-by-side PDF verifier"
                } else {
                    "Open excerpt verifier"
                };
                let is_static = ctx.mode.is_static_export();
                let eff = ctx.ws.library.effective_excerpt_status(sid, ex);
                let thread_opt = (!is_static).then_some(ctx.td.slug.as_str());
                let from_card = format!("{}/{}", ctx.td.slug, ctx.cid_raw);
                let from_opt = (!is_static).then_some(from_card.as_str());
                let reader_href = crate::web::urls::library_excerpt_url_with_opts(
                    sid, ex, thread_opt, None, from_opt,
                );
                let verifier_tab = (!is_static && !eff.is_verified()).then_some("verify");
                let verifier_href = crate::web::urls::library_excerpt_url_with_opts(
                    sid,
                    ex,
                    thread_opt,
                    verifier_tab,
                    from_opt,
                );
                let unlink = ctx.unlink_form(
                    "sources",
                    raw_ref,
                    "cited excerpt",
                    &ex_doc.frontmatter.title,
                );
                sources_html.push_str(&format!(
                    r#"<div class="premise-item">
  <div class="link-row">
    <a href="{r_href}">{t}</a>
    <span class="rr-status-inline {bcls}"><span class="rr-dot {bcls}"></span>{st}</span>
  </div>
  <div class="small muted">{cit}{loc_suffix}</div>
  {flag_note}
  <details class="rr-subform">
    <summary class="small">Read excerpt inline</summary>
    <div class="excerpt-inline">{ex_rendered}
      <div class="conv-foot">
        <a href="{v_href}">{open_lbl} &rarr;</a>
        {unlink}
      </div>
    </div>
  </details>
</div>"#,
                    r_href = escape_html(&reader_href),
                    v_href = escape_html(&verifier_href),
                    t = escape_html(&ex_doc.frontmatter.title),
                    st = status_label,
                    cit = escape_html(src_cit),
                ));
            } else {
                let unlink = ctx.unlink_form("sources", raw_ref, "cited excerpt", raw_ref);
                let foot = if unlink.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="premise-foot">{unlink}</div>"#)
                };
                sources_html.push_str(&format!(
                    r#"<div class="premise-item"><div class="link-row"><span class="rr-status-inline error"><code>{}</code> (missing excerpt)</span></div>{foot}</div>"#,
                    escape_html(raw_ref)
                ));
            }
        } else if let Some(resolved) = ctx.ws.resolve_source(&ctx.td.slug, sid) {
            let bcls = if resolved.provenance().is_tainted() {
                "warning"
            } else {
                "muted"
            };
            let unlink = ctx.unlink_form("sources", raw_ref, "cited source", resolved.citation());
            let foot = if unlink.is_empty() {
                String::new()
            } else {
                format!(r#"<div class="premise-foot">{unlink}</div>"#)
            };
            let (href, flag_note) = match resolved {
                crate::workspace::ResolvedSource::ThreadLocal(_) => {
                    (format!("/t/{}/ledger", ctx.slug), String::new())
                }
                crate::workspace::ResolvedSource::Library(s) => (
                    format!("/library/{}{lib_t_q}", escape_html(sid)),
                    super::super::source_flags::render_source_scan_flags_inline(&s.scan_flags),
                ),
            };
            sources_html.push_str(&format!(
                r#"<div class="premise-item">
  <div class="link-row">
    <a href="{href}">{cit}</a>
    <span class="rr-status-inline {bcls}"><span class="rr-dot {bcls}"></span>{prov}</span>
  </div>
  {flag_note}{foot}
</div>"#,
                cit = escape_html(resolved.citation()),
                prov = resolved.provenance().label(),
            ));
        } else {
            let unlink = ctx.unlink_form("sources", raw_ref, "cited source", raw_ref);
            let foot = if unlink.is_empty() {
                String::new()
            } else {
                format!(r#"<div class="premise-foot">{unlink}</div>"#)
            };
            sources_html.push_str(&format!(
                r#"<div class="premise-item"><div class="link-row"><span class="rr-status-inline error"><code>{}</code> (undefined)</span></div>{foot}</div>"#,
                escape_html(raw_ref)
            ));
        }
    }
    if sources_html.is_empty() {
        sources_html.push_str(r#"<div class="small muted">No sources or excerpts linked.</div>"#);
    }
    sources_html
}

pub(super) fn render_dead_end_targets(ctx: &ClaimPaneCtx<'_>) -> String {
    if ctx.doc.frontmatter.kind != CardKind::DeadEnd {
        return String::new();
    }
    let mut t_html = String::new();
    for t_raw in &ctx.doc.frontmatter.targets {
        let (tgt_t, tgt_c) = parse_card_ref(&ctx.td.slug, t_raw);
        if let (Some(tc), Some(tst)) = (ctx.ws.card(tgt_t, tgt_c), ctx.ws_eval.card(tgt_t, tgt_c)) {
            let disp_title = if tgt_t != ctx.td.slug {
                format!("{tgt_t}: {}", tc.frontmatter.title)
            } else {
                tc.frontmatter.title.clone()
            };
            let unlink = ctx.unlink_form("targets", t_raw, "target claim", &disp_title);
            let foot = if unlink.is_empty() {
                String::new()
            } else {
                format!(r#"<div class="premise-foot">{unlink}</div>"#)
            };
            let thread_prefix = if tgt_t != ctx.td.slug {
                format!(
                    r#"<span class="rr-tag-prefix">{}/</span>"#,
                    escape_html(tgt_t)
                )
            } else {
                String::new()
            };
            let bcls = badge_class(tst.tone);
            t_html.push_str(&format!(
                r#"<div class="premise-item">
  <div class="link-row">
    <a href="/t/{tt}/c/{tc}">{thread_prefix}{title}</a>
    <span class="rr-status-inline {bcls}"><span class="rr-dot {bcls}"></span>{lbl}</span>
  </div>
  {foot}
</div>"#,
                tt = escape_html(tgt_t),
                tc = escape_html(tgt_c),
                title = escape_html(&tc.frontmatter.title),
                lbl = escape_html(&tst.label),
            ));
        } else {
            let unlink = ctx.unlink_form("targets", t_raw, "target claim", t_raw);
            let foot = if unlink.is_empty() {
                String::new()
            } else {
                format!(r#"<div class="premise-foot">{unlink}</div>"#)
            };
            t_html.push_str(&format!(
                r#"<div class="premise-item"><div class="link-row"><span class="rr-status-inline warning"><code>{}</code> (missing target)</span></div>{foot}</div>"#,
                escape_html(t_raw)
            ));
        }
    }
    if t_html.is_empty() {
        t_html
            .push_str(r#"<div class="small muted">Thread-wide (no specific target claim).</div>"#);
    }
    format!(
        r#"<div class="rr-section">
        <div class="rr-head-row"><h2>Targets (attacked claims)</h2><span class="tabular">{nt}</span></div>
        {t_html}
      </div>"#,
        nt = ctx.doc.frontmatter.targets.len(),
    )
}

pub(super) fn render_downstream_users(ctx: &ClaimPaneCtx<'_>) -> (String, usize) {
    let mut downstream: Vec<(&str, &str, &ClaimDoc)> = Vec::new();
    for (ot_slug, otd) in &ctx.ws.threads {
        for (oid, other) in &otd.claims {
            if other.frontmatter.kind == CardKind::DeadEnd {
                continue;
            }
            if other
                .frontmatter
                .deps
                .iter()
                .any(|x| parse_card_ref(ot_slug, x) == (ctx.td.slug.as_str(), ctx.cid_raw))
            {
                downstream.push((ot_slug.as_str(), oid.as_str(), other));
            }
        }
    }
    let downstream_count = downstream.len();
    let is_dead_end = ctx.doc.frontmatter.kind == CardKind::DeadEnd;
    if is_dead_end && downstream_count == 0 {
        return (String::new(), 0);
    }
    let mut downstream_html = String::new();
    for (ot_slug, oid, odoc) in downstream {
        let prefix = if ot_slug != ctx.td.slug {
            format!(
                r#"<span class="rr-tag-prefix">{}/</span>"#,
                escape_html(ot_slug)
            )
        } else {
            String::new()
        };
        downstream_html.push_str(&format!(
            r#"<div class="premise-item"><a href="/t/{ot}/c/{o}">{prefix}{t}</a></div>"#,
            ot = escape_html(ot_slug),
            o = escape_html(oid),
            t = escape_html(&odoc.frontmatter.title),
        ));
    }
    if downstream_html.is_empty() {
        downstream_html
            .push_str(r#"<div class="small muted">Nothing depends on this card yet.</div>"#);
    }
    let heading = if is_dead_end {
        "Used by (blocked — active cards depend on this DEAD card)"
    } else {
        "Used by (staled on edit)"
    };
    let section = format!(
        r#"<div class="rr-section">
        <div class="rr-head-row"><h2>{heading}</h2><span class="tabular">{nu}</span></div>
        {downstream_html}
      </div>"#,
        nu = downstream_count,
    );
    (section, downstream_count)
}

pub(super) fn render_pruned_approaches(ctx: &ClaimPaneCtx<'_>) -> String {
    if ctx.doc.frontmatter.kind == CardKind::DeadEnd {
        return String::new();
    }
    let mut seen_dead: BTreeSet<(String, String)> = BTreeSet::new();
    let mut pruned_rows: Vec<(String, String, &'static str, &ClaimDoc)> = Vec::new();
    for (dt, dc, ddoc) in ctx.ws.dead_ends_targeting(&ctx.td.slug, ctx.cid_raw) {
        if seen_dead.insert((dt.to_string(), dc.to_string())) {
            pruned_rows.push((dt.to_string(), dc.to_string(), "×", ddoc));
        }
    }
    for (dt, dc, ddoc) in ctx.ws.dead_ends_branching_from(&ctx.td.slug, ctx.cid_raw) {
        if seen_dead.insert((dt.to_string(), dc.to_string())) {
            pruned_rows.push((dt.to_string(), dc.to_string(), "↘", ddoc));
        }
    }
    let mut pruned_list_html = String::new();
    for (dt, dc, role_glyph, ddoc) in &pruned_rows {
        let prefix = if dt != &ctx.td.slug {
            format!(r#"<span class="rr-tag-prefix">{}/</span>"#, escape_html(dt))
        } else {
            String::new()
        };
        let cx_tag = ctx
            .ws_eval
            .card(dt, dc)
            .map(|dst| crate::graph::card_status_glyph(dst).quiet_code)
            .filter(|c| !c.is_empty())
            .map(|c| format!(r#"<span class="mono t-mute dead-cx-tag">{c}</span>"#))
            .unwrap_or_default();
        let role_title = if *role_glyph == "×" {
            "Failed attack targeting this card"
        } else {
            "Failed branch depending on this card"
        };
        pruned_list_html.push_str(&format!(
            r#"<div class="premise-item premise-dead-row">
  <div class="link-row">
    <a href="/t/{dt_e}/c/{dc_e}"><span class="mono t-mute dead-role-glyph" title="{role_title}">{role_glyph}</span>{prefix}{title}</a>
    {cx_tag}
  </div>
</div>"#,
            dt_e = escape_html(dt),
            dc_e = escape_html(dc),
            title = escape_html(&ddoc.frontmatter.title),
        ));
    }
    if pruned_list_html.is_empty() {
        pruned_list_html.push_str(
            r#"<div class="small muted">No pruned approaches logged for this card.</div>"#,
        );
    }
    let log_dead_form = if ctx.mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<details class="rr-subform rr-dead-add">
  <summary class="small"><span class="link-like">+ Log dead end</span></summary>
  <form method="post" action="/t/{slug}/cards/new-dead-end" class="form-stack" style="margin-top:6px">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    <input type="hidden" name="source_card" value="{cid}" />
    <select name="relation" aria-label="Relation to current card">
      <option value="target">Failed attack on this card (target)</option>
      <option value="dep">Failed branch from this card (dep)</option>
    </select>
    <input type="text" name="title" placeholder="Dead-end approach title..." required />
    <textarea name="obstruction" rows="2" placeholder="Concrete obstruction or counterexample (optional)..."></textarea>
    <input type="text" name="revisit_when" placeholder="Revisit when... (optional)" />
    <button type="submit" class="rr-btn-compact">Log dead end</button>
  </form>
</details>"#,
            slug = ctx.slug,
            cid = ctx.cid,
            csrf_esc = ctx.csrf_esc,
        )
    };
    format!(
        r#"<div class="rr-section">
        <div class="rr-head-row"><h2>Pruned approaches</h2><span class="small muted">hidden from referee &middot; <span class="tabular">{np}</span></span></div>
        {pruned_list_html}
        {log_dead_form}
      </div>"#,
        np = pruned_rows.len(),
    )
}

pub(super) fn render_audited_excerpt_section(ctx: &ClaimPaneCtx<'_>) -> String {
    let Some(ref raw_ae) = ctx.doc.frontmatter.audited_excerpt else {
        return String::new();
    };
    let (ae_sid, ae_ex_opt) = parse_source_ref(raw_ae);
    let resolved_ex = ae_ex_opt.and_then(|ex_slug| {
        if ctx.ws.library.index.sources.contains_key(ae_sid) {
            ctx.ws
                .library
                .excerpts
                .get(ae_sid)
                .and_then(|m| m.get(ex_slug))
                .map(|ex_doc| (ex_slug, ex_doc))
        } else {
            None
        }
    });
    let lib_t_q = ctx.lib_thread_query();
    let inner = if let Some((ex_slug, ex_doc)) = resolved_ex {
        let flag_note = super::super::source_flags::source_scan_flags_for(ctx.ws, ae_sid);
        format!(
            r#"<div class="premise-item"><div class="link-row"><a href="/library/{s}/e/{e}{lib_t_q}">{t}</a><span class="small muted"><code>{s}#{e}</code></span></div>{flag_note}</div>"#,
            s = escape_html(ae_sid),
            e = escape_html(ex_slug),
            t = escape_html(&ex_doc.frontmatter.title),
        )
    } else {
        format!(
            r#"<div class="premise-item"><div class="link-row"><span class="rr-status-inline error"><code>{}</code> (missing excerpt)</span></div></div>"#,
            escape_html(raw_ae),
        )
    };
    format!(
        r#"<div class="rr-section">
        <div class="rr-head-row"><h2>Audited excerpt</h2></div>
        {inner}
      </div>"#
    )
}

pub(super) fn render_premise_link_picker(ctx: &ClaimPaneCtx<'_>) -> String {
    if ctx.mode.is_read_only() {
        return String::new();
    }
    let is_dead_end = ctx.doc.frontmatter.kind == CardKind::DeadEnd;
    let mut premise_optgroups = String::new();
    let existing_deps: BTreeSet<CardKey> = ctx
        .doc
        .frontmatter
        .deps
        .iter()
        .map(|raw| {
            let (dt, dc) = parse_card_ref(&ctx.td.slug, raw);
            CardKey::new(dt, dc)
        })
        .collect();
    if is_dead_end {
        let existing_targets: BTreeSet<CardKey> = ctx
            .doc
            .frontmatter
            .targets
            .iter()
            .map(|raw| {
                let (tt, tc) = parse_card_ref(&ctx.td.slug, raw);
                CardKey::new(tt, tc)
            })
            .collect();
        let mut tgt_opts: String = ctx
            .td
            .claims
            .iter()
            .filter(|(k, c)| {
                k.as_str() != ctx.cid_raw
                    && c.frontmatter.kind != CardKind::DeadEnd
                    && !existing_targets.contains(&CardKey::new(&ctx.td.slug, k.as_str()))
            })
            .map(|(k, c)| {
                format!(
                    r#"<option value="targets:{k}">{t}</option>"#,
                    k = escape_html(k),
                    t = escape_html(&c.frontmatter.title)
                )
            })
            .collect();
        for (ot_slug, otd) in &ctx.ws.threads {
            if ot_slug == &ctx.td.slug {
                continue;
            }
            for (ok, oc) in &otd.claims {
                if oc.frontmatter.kind != CardKind::DeadEnd
                    && !existing_targets.contains(&CardKey::new(ot_slug.as_str(), ok.as_str()))
                {
                    tgt_opts.push_str(&format!(
                        r#"<option value="targets:{ot}/{ok}">{ot}: {t}</option>"#,
                        ot = escape_html(ot_slug),
                        ok = escape_html(ok),
                        t = escape_html(&oc.frontmatter.title)
                    ));
                }
            }
        }
        if !tgt_opts.is_empty() {
            premise_optgroups.push_str(&format!(
                r#"<optgroup label="Target claims (attacked)">{tgt_opts}</optgroup>"#
            ));
        }
    }
    let dep_opts: String = ctx
        .td
        .claims
        .iter()
        .filter(|(k, c)| {
            k.as_str() != ctx.cid_raw
                && c.frontmatter.kind != CardKind::DeadEnd
                && !existing_deps.contains(&CardKey::new(&ctx.td.slug, k.as_str()))
        })
        .map(|(k, c)| {
            format!(
                r#"<option value="deps:{k}">{t}</option>"#,
                k = escape_html(k),
                t = escape_html(&c.frontmatter.title)
            )
        })
        .collect();
    if !dep_opts.is_empty() {
        premise_optgroups.push_str(&format!(
            r#"<optgroup label="Upstream cards (this thread)">{dep_opts}</optgroup>"#
        ));
    }

    let mut xdep_opts = String::new();
    for (ot_slug, otd) in &ctx.ws.threads {
        if ot_slug == &ctx.td.slug {
            continue;
        }
        for (ok, oc) in &otd.claims {
            if oc.frontmatter.kind != CardKind::DeadEnd
                && !existing_deps.contains(&CardKey::new(ot_slug.as_str(), ok.as_str()))
            {
                xdep_opts.push_str(&format!(
                    r#"<option value="deps:{ot}/{ok}">{ot}: {t}</option>"#,
                    ot = escape_html(ot_slug),
                    ok = escape_html(ok),
                    t = escape_html(&oc.frontmatter.title)
                ));
            }
        }
    }
    if !xdep_opts.is_empty() {
        premise_optgroups.push_str(&format!(
            r#"<optgroup label="Upstream cards (other threads)">{xdep_opts}</optgroup>"#
        ));
    }

    let mut src_opts = String::new();
    for (sid, s) in &ctx.td.sources.sources {
        if !ctx.doc.frontmatter.sources.contains(sid) {
            src_opts.push_str(&format!(
                r#"<option value="sources:{sid}">{sid} — {cit}</option>"#,
                sid = escape_html(sid),
                cit = escape_html(&s.citation)
            ));
        }
    }
    let audited_pair = ctx
        .doc
        .frontmatter
        .audited_excerpt
        .as_deref()
        .and_then(|ae| {
            let (s, e) = parse_source_ref(ae);
            e.map(|ex| (s, ex))
        });
    for (sid, ls) in &ctx.ws.library.index.sources {
        if let Some(ex_map) = ctx.ws.library.excerpts.get(sid) {
            for (ex, ex_doc) in ex_map {
                let full = format!("{sid}#{ex}");
                let is_audited_self = audited_pair == Some((sid.as_str(), ex.as_str()));
                if !is_audited_self && !ctx.doc.frontmatter.sources.contains(&full) {
                    src_opts.push_str(&format!(
                        r#"<option value="sources:{full}">{full} — {t}</option>"#,
                        full = escape_html(&full),
                        t = escape_html(&ex_doc.frontmatter.title)
                    ));
                }
            }
        }
        if !ctx.doc.frontmatter.sources.contains(sid) && !ctx.td.sources.sources.contains_key(sid) {
            src_opts.push_str(&format!(
                r#"<option value="sources:{sid}">{sid} — {cit}</option>"#,
                sid = escape_html(sid),
                cit = escape_html(&ls.citation)
            ));
        }
    }
    if !src_opts.is_empty() {
        premise_optgroups.push_str(&format!(
            r#"<optgroup label="Excerpts &amp; sources">{src_opts}</optgroup>"#
        ));
    }

    if premise_optgroups.is_empty() {
        return String::new();
    }
    format!(
        r#"<div class="rr-section">
  <details>
    <summary class="small"><span class="link-like">+ Link premise or source</span></summary>
    <form method="post" action="/t/{slug}/c/{cid}/links" class="inline-picker">
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="op" value="add" />
      <select name="packed" aria-label="Link premise">{premise_optgroups}</select>
      <button type="submit">Add</button>
    </form>
  </details>
</div>"#,
        slug = ctx.slug,
        cid = ctx.cid,
        csrf_esc = ctx.csrf_esc,
    )
}

pub(super) fn render_notation_tab(ctx: &ClaimPaneCtx<'_>) -> (String, String) {
    let slug = &ctx.slug;
    let mut notation_html = String::new();
    if !ctx.doc.frontmatter.conventions.is_empty() {
        notation_html.push_str(r#"<div class="conv-list">"#);
        for k in &ctx.doc.frontmatter.conventions {
            let k_esc = escape_html(k);
            let unlink_form = ctx.unlink_form("conventions", k, "convention", k);
            if let Some((cv, is_shared)) = ctx.ws.resolve_convention(&ctx.td.slug, k) {
                let def_html = render_markdown_in_workspace(&cv.definition, ctx.ws, &ctx.td.slug);
                let src_html = cv
                    .source_notation
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|sn| {
                        format!(
                            r#"<div class="conv-src">Source: {}</div>"#,
                            render_markdown_in_workspace(sn.trim(), ctx.ws, &ctx.td.slug)
                        )
                    })
                    .unwrap_or_default();
                let scope_lbl = if is_shared { "shared" } else { "thread" };
                let anchor = format!("{}-{k}", if is_shared { "shared-conv" } else { "conv" });
                let ledger_url = crate::web::urls::thread_ledger_url(&ctx.td.slug, Some(&anchor));
                let ledger_href = escape_html(&ledger_url);
                notation_html.push_str(&format!(
                    r#"<details class="conv-row">
  <summary class="conv-summary">
    <span class="conv-sym">{sym}</span>
    <span class="conv-key">{k_esc} &middot; {scope_lbl}</span>
  </summary>
  <div class="conv-detail">
    <div class="conv-def">{def_html}</div>
    {src_html}
    <div class="conv-foot">
      <a href="{ledger_href}">View in ledger &rarr;</a>
      {unlink_form}
    </div>
  </div>
</details>"#,
                    sym = escape_html(&cv.symbol),
                ));
            } else {
                notation_html.push_str(&format!(
                    r#"<details class="conv-row">
  <summary class="conv-summary rr-status-inline error">
    <span class="conv-sym"><code>{k_esc}</code></span>
    <span class="conv-key">undefined</span>
  </summary>
  <div class="conv-detail">
    <div class="small muted">Not declared in <code>conventions.toml</code>.</div>
    <div class="conv-foot">
      <a href="/t/{slug}/ledger">Open ledger &rarr;</a>
      {unlink_form}
    </div>
  </div>
</details>"#,
                ));
            }
        }
        notation_html.push_str("</div>");
    } else {
        notation_html.push_str(r#"<div class="small muted">No conventions linked yet.</div>"#);
    }

    let link_conv_section = if ctx.mode.is_read_only() {
        String::new()
    } else {
        let conv_opts: String = ctx
            .ws
            .effective_conventions(&ctx.td.slug)
            .into_iter()
            .filter(|(k, _)| !ctx.doc.frontmatter.conventions.contains(k))
            .map(|(k, (cv, is_shared, _))| {
                let lbl = if is_shared {
                    format!("{} — {k} [shared]", cv.symbol)
                } else {
                    format!("{} — {k}", cv.symbol)
                };
                format!(
                    r#"<option value="conventions:{k}">{lbl}</option>"#,
                    k = escape_html(&k),
                    lbl = escape_html(&lbl)
                )
            })
            .collect();
        if conv_opts.is_empty() {
            String::new()
        } else {
            format!(
                r#"<div class="rr-section">
  <details>
    <summary class="small"><span class="link-like">+ Link convention</span></summary>
    <form method="post" action="/t/{slug}/c/{cid}/links" class="inline-picker">
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="op" value="add" />
      <select name="packed" aria-label="Link convention">{conv_opts}</select>
      <button type="submit">Add</button>
    </form>
  </details>
</div>"#,
                cid = ctx.cid,
                csrf_esc = ctx.csrf_esc,
            )
        }
    };
    (notation_html, link_conv_section)
}
