use crate::drivers::DriversFile;
use crate::manuscript::{
    CardSyncState, ManuscriptInspection, ManuscriptPrecheckReport, ManuscriptVerdict,
    ManuscriptVerifyReceipt, ProseStashFile, heading_kind_label,
};
use crate::markdown::escape_html;
use crate::merkle::WorkspaceEvaluation;
use crate::model::{CardKind, EffortLevel, Lifecycle};
use crate::web::state::AccessMode;
use crate::web::views::ui::{card_kind_code, render_driver_options};
use crate::workspace::Workspace;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn render_left_rail_inner(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    insp: &ManuscriptInspection,
    stash: &ProseStashFile,
    mode: AccessMode,
) -> String {
    let ro = mode.is_read_only();
    let placed_cards: BTreeSet<String> = insp
        .manifest
        .placed_cards()
        .into_iter()
        .map(|(c, _, _, _)| c)
        .collect();

    // Group unplaced non-dead-end active cards by thread.
    let mut by_thread: BTreeMap<&str, Vec<(&str, &crate::model::ClaimDoc)>> = BTreeMap::new();
    let mut unplaced_total = 0usize;
    for (th_slug, td) in &ws.threads {
        for (cid, card) in &td.claims {
            if card.frontmatter.kind == CardKind::DeadEnd
                || card.frontmatter.lifecycle != Lifecycle::Active
            {
                continue;
            }
            let full_ref = format!("{th_slug}/{cid}");
            if !placed_cards.contains(&full_ref) {
                by_thread
                    .entry(th_slug.as_str())
                    .or_default()
                    .push((cid.as_str(), card));
                unplaced_total += 1;
            }
        }
    }

    let heading_count = insp.manifest.sections.len();
    let top_sec_count = insp.manifest.top_level_section_count();
    let placed_count = placed_cards.len();
    let metas = insp.manifest.heading_metas();
    let mut pool_rows = String::new();
    if unplaced_total == 0 {
        pool_rows.push_str(
            r#"<div class="ms-empty-note small muted">All active workspace cards are placed in this manuscript.</div>"#,
        );
    } else {
        for (th, cards) in &by_thread {
            let th_esc = escape_html(th);
            pool_rows.push_str(&format!(
                r#"<div class="ms-thread-head" data-ms-thread-group="{th_esc}"><span>{th_esc}</span><span class="tabular">{}</span></div>"#,
                cards.len()
            ));
            for (cid, card) in cards {
                let card_ref = format!("{th}/{cid}");
                let is_missing = insp.missing_dep_pool.contains(&card_ref);
                let is_clean = ws_eval.card(th, cid).is_some_and(|ev| ev.is_clean_green);
                let has_flag = card.frontmatter.sources.iter().any(|rs| {
                    let (sid, _) = crate::library::parse_source_ref(rs);
                    ws.library
                        .index
                        .sources
                        .get(sid)
                        .is_some_and(|s| !s.scan_flags.is_empty())
                });
                let status_html = if is_missing {
                    r#"<span class="ms-st warn"><span class="ms-dot warn"></span>Missing dep</span>"#
                        .to_string()
                } else if has_flag {
                    r#"<span class="ms-st warn"><span class="ms-dot warn"></span>Flagged src</span>"#
                        .to_string()
                } else if !is_clean && card.frontmatter.kind == CardKind::Claim {
                    r#"<span class="ms-st mute"><span class="ms-dot mute"></span>Unverified</span>"#
                        .to_string()
                } else {
                    format!(
                        r#"<span class="ms-st mute">{}</span>"#,
                        card_kind_code(card.frontmatter.kind)
                    )
                };

                let place_btn = if ro {
                    String::new()
                } else {
                    format!(
                        r#"<button type="button" class="btn ms-xs" data-ms-place-card="{}">+ Place</button>"#,
                        escape_html(&card_ref)
                    )
                };
                let drag_attr = if ro {
                    String::new()
                } else {
                    format!(
                        r#" draggable="true" data-ms-drag-card="{}""#,
                        escape_html(&card_ref)
                    )
                };
                let search_hay = escape_html(
                    &format!("{} {}", card.frontmatter.title, card_ref).to_ascii_lowercase(),
                );
                pool_rows.push_str(&format!(
                    r#"<div class="ms-tray-item{miss_cls}" data-ms-pool-item="1" data-ms-missing="{miss_flag}" data-ms-clean="{clean_flag}" data-ms-hay="{search_hay}"{drag_attr}>
  <div class="ms-tray-top">
    <span class="ms-tray-title" title="{title_esc}">{title_esc}</span>
    {place_btn}
  </div>
  <div class="ms-tray-top">
    <span class="mono subtle truncate ms-tray-slug">{slug_esc}</span>
    {status_html}
  </div>
</div>"#,
                    miss_cls = if is_missing { " is-missing-dep" } else { "" },
                    miss_flag = if is_missing { "1" } else { "0" },
                    clean_flag = if is_clean && !has_flag { "1" } else { "0" },
                    title_esc = escape_html(&card.frontmatter.title),
                    slug_esc = escape_html(cid),
                ));
            }
        }
    }

    // Quiet collapsible Stashed prose tray (hidden completely when empty).
    let stash_html = if stash.entries.is_empty() {
        String::new()
    } else {
        let mut srows = String::new();
        for entry in &stash.entries {
            let preview_line = entry
                .text
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("(empty snippet)");
            let actions = if ro {
                String::new()
            } else {
                format!(
                    r#"<button type="button" class="btn ms-xs" data-ms-restore-stash="{}">+ Restore</button><button type="button" class="btn ms-icon-xs" data-ms-ask-delete-stash="{}" data-ms-label="{}" title="Delete stashed prose permanently">&times;</button>"#,
                    escape_html(&entry.id),
                    escape_html(&entry.id),
                    escape_html(&entry.label)
                )
            };
            srows.push_str(&format!(
                r#"<div class="ms-stash-item">
  <div class="ms-tray-top">
    <span class="ms-tray-title" title="{prev_esc}">{prev_esc}</span>
    <span class="ms-stash-acts">{actions}</span>
  </div>
  <div class="small subtle truncate">From {from_esc}</div>
</div>"#,
                prev_esc = escape_html(preview_line),
                from_esc = escape_html(&entry.from_section),
            ));
        }
        format!(
            r#"<details class="ms-stash-box" open>
  <summary class="ms-thread-head"><span>Stashed prose</span><span class="tabular">{}</span></summary>
  <div class="ms-stash-list">{srows}</div>
</details>"#,
            stash.entries.len()
        )
    };

    // Hierarchical Navigation pane with inline promote/demote and + child/section actions.
    let mut nav_rows = String::new();
    for (si, sec) in insp.manifest.sections.iter().enumerate() {
        let meta = &metas[si];
        let lvl = meta.level;
        let sid = escape_html(&sec.id);
        let title_esc = escape_html(&sec.title);
        let num_esc = escape_html(&meta.number);
        let drag_attr = if ro {
            String::new()
        } else {
            format!(r#" draggable="true" data-ms-drag-sec="{si}""#)
        };
        let nav_acts = if ro {
            String::new()
        } else {
            let mut acts = String::from(r#"<span class="ms-nav-acts">"#);
            if meta.can_promote {
                acts.push_str(&format!(
                    r#"<button type="button" class="ms-nav-act" data-ms-promote-sec="{sid}" title="Promote to {}" aria-label="Promote heading">&larr;</button>"#,
                    heading_kind_label(lvl - 1)
                ));
            }
            if meta.can_demote {
                acts.push_str(&format!(
                    r#"<button type="button" class="ms-nav-act" data-ms-demote-sec="{sid}" title="Demote to {}" aria-label="Demote heading">&rarr;</button>"#,
                    heading_kind_label(lvl + 1)
                ));
            }
            let (add_lvl, add_title) = match lvl {
                1 => (2u8, format!("Add subsection under {}", meta.number)),
                2 => (3u8, format!("Add subsubsection under {}", meta.number)),
                _ => (3u8, format!("Add subsubsection below {}", meta.number)),
            };
            acts.push_str(&format!(
                r#"<button type="button" class="ms-nav-act is-add" data-ms-add-child="{sid}|{add_lvl}" title="{}" aria-label="{}">+</button>"#,
                escape_html(&add_title),
                escape_html(&add_title)
            ));
            acts.push_str("</span>");
            acts
        };
        nav_rows.push_str(&format!(
            r#"<div class="ms-nav-row is-l{lvl}" data-ms-nav-sec="{sid}" data-ms-sec-idx="{si}" data-ms-sec-level="{lvl}"{drag_attr}>
  <button type="button" class="ms-nav-jump" data-ms-jump-sec="{sid}" title="{num_esc} {title_esc}"><span class="ms-nav-num mono">{num_esc}</span><span class="ms-nav-title">{title_esc}</span></button>
  {nav_acts}
</div>"#
        ));
        for it in &sec.items {
            if let Some(slot_id) = it.effective_slot_id()
                && let Some(slot) = insp.slots.get(&slot_id)
            {
                nav_rows.push_str(&render_nav_card_row(slot, lvl));
            }
        }
    }
    let nav_add_head = if ro {
        String::new()
    } else {
        format!(
            r#"<button type="button" class="btn ms-xs ghost" data-ms-insert-sec="{heading_count}" title="Add top-level section">+ Section</button>"#
        )
    };
    let nav_add_foot = if ro {
        String::new()
    } else {
        format!(
            r#"<div class="ms-nav-foot"><button type="button" class="ms-nav-add-foot" data-ms-insert-sec="{heading_count}">+ Add section</button></div>"#
        )
    };
    let toc_html = format!(
        r#"<div class="ms-nav-head"><span class="mono subtle">{top_sec_count} sec &middot; {placed_count} cards</span>{nav_add_head}</div>
<div class="ms-pane-scroll"><nav class="ms-nav-list" id="ms-nav-list" aria-label="Manuscript navigation">{nav_rows}{nav_add_foot}</nav></div>"#
    );

    format!(
        r##"<div class="ms-rail-tabs" role="tablist">
  <button type="button" class="ms-rail-tab is-active" data-ms-ltab="pool" role="tab" aria-selected="true">Card pool <span class="mono subtle tabular">{unplaced_total}</span></button>
  <button type="button" class="ms-rail-tab" data-ms-ltab="map" role="tab" aria-selected="false">Navigation <span class="mono subtle tabular">{heading_count}</span></button>
</div>
<div class="ms-rail-panel" data-ms-lpanel="pool">
  <div class="ms-tray-controls">
    <input type="text" id="ms-pool-search" class="ms-inp" placeholder="Filter cards or threads..." aria-label="Filter unplaced cards" />
    <div class="ms-seg ms-seg-full" id="ms-pool-filter">
      <button type="button" data-ms-pfilter="all" class="is-active">All</button>
      <button type="button" data-ms-pfilter="missing">Missing</button>
      <button type="button" data-ms-pfilter="clean">Clean</button>
    </div>
  </div>
  <div class="ms-pane-scroll">{pool_rows}{stash_html}</div>
</div>
<div class="ms-rail-panel" data-ms-lpanel="map" hidden>{toc_html}</div>"##
    )
}

fn render_nav_card_row(slot: &crate::manuscript::CardSlotInspection, parent_level: u8) -> String {
    let dot = match slot.state {
        CardSyncState::LocalConflict | CardSyncState::MissingCard => {
            r#"<span class="ms-dot err" title="Conflict"></span>"#
        }
        CardSyncState::CleanUpdate => {
            r#"<span class="ms-dot warn" title="Upstream update"></span>"#
        }
        CardSyncState::LocalOverride => {
            r#"<span class="ms-dot live" title="Local paper wording"></span>"#
        }
        CardSyncState::Synced => "",
    };
    format!(
        r#"<button type="button" class="ms-nav-card is-under-l{parent_level}" data-ms-jump-slot="{slot_esc}" title="{env} {num}: {title}"><span class="ms-nav-card-code mono">{kind} {num}</span><span class="ms-nav-title">{title}</span>{dot}</button>"#,
        slot_esc = escape_html(&slot.slot),
        env = escape_html(&slot.env_label),
        kind = escape_html(&slot.kind_code),
        num = escape_html(&slot.display_number),
        title = escape_html(&slot.title),
    )
}

pub(super) fn count_right_rail_issues(
    insp: &ManuscriptInspection,
    pre: &ManuscriptPrecheckReport,
) -> usize {
    pre.blockers.len()
        + insp.clean_update_slots().len()
        + insp.conflict_slots().len()
        + insp.missing_deps.values().map(Vec::len).sum::<usize>()
        + insp.out_of_order_deps.values().map(Vec::len).sum::<usize>()
        + insp.flagged_source_placed.len()
        + insp.unverified_backing.len()
        + insp.macro_conflicts().len()
}

pub(super) struct RightRailCtx<'a> {
    pub receipt: Option<&'a ManuscriptVerifyReceipt>,
    pub drivers: &'a DriversFile,
    pub default_referee: &'a str,
    pub default_effort: EffortLevel,
    pub active_job: Option<&'a str>,
    pub mode: AccessMode,
    pub csrf_token: &'a str,
}

pub(super) fn render_right_rail_inner(
    insp: &ManuscriptInspection,
    pre: &ManuscriptPrecheckReport,
    ctx: RightRailCtx<'_>,
) -> String {
    let RightRailCtx {
        receipt,
        drivers,
        default_referee,
        default_effort,
        active_job,
        mode,
        csrf_token,
    } = ctx;
    let ro = mode.is_read_only();
    let slug_esc = escape_html(&insp.slug);
    let csrf_esc = escape_html(csrf_token);
    let issue_count = count_right_rail_issues(insp, pre);
    let has_err = !pre.blockers.is_empty() || !insp.conflict_slots().is_empty();

    let clean_slots = insp.clean_update_slots();
    let conflict_slots = insp.conflict_slots();
    let override_slots: Vec<&str> = insp
        .slots
        .values()
        .filter(|s| s.state == CardSyncState::LocalOverride)
        .map(|s| s.slot.as_str())
        .collect();

    // 1. Checks tab body.
    let mut checks_html = String::new();
    let accept_all_btn = if !ro && !clean_slots.is_empty() {
        format!(
            r#"<button type="button" class="btn ms-xs" data-ms-accept-clean="1">Accept {} clean</button>"#,
            clean_slots.len()
        )
    } else {
        format!(
            r#"<span class="mono tabular">{} placed</span>"#,
            insp.slots.len()
        )
    };
    checks_html.push_str(&format!(
        r#"<div class="ms-rr-sec"><div class="ms-rr-head"><span>Upstream card sync</span>{accept_all_btn}</div>"#
    ));

    let has_sync_or_order = !conflict_slots.is_empty()
        || !clean_slots.is_empty()
        || !insp.missing_deps.is_empty()
        || !insp.out_of_order_deps.is_empty()
        || !insp.macro_conflicts().is_empty();

    if !has_sync_or_order {
        checks_html.push_str(
            r#"<div class="ms-gate-row is-ok"><span class="ms-st ok"><span class="ms-dot ok"></span>All placed cards synced and ordered.</span></div>"#,
        );
    } else {
        for slot_id in &conflict_slots {
            if let Some(s) = insp.slots.get(*slot_id) {
                let jump = if ro {
                    String::new()
                } else {
                    format!(
                        r#"<button type="button" class="btn ms-xs err-quiet" data-ms-open-diff="{}">Review</button>"#,
                        escape_html(&s.slot)
                    )
                };
                checks_html.push_str(&format!(
                    r#"<div class="ms-gate-row is-err"><div class="ms-gate-top"><span class="t-err fw-500">Local + upstream conflict</span>{jump}</div><div class="mono subtle ms-gate-sub">{}</div></div>"#,
                    escape_html(&s.card_ref)
                ));
            }
        }
        for slot_id in &clean_slots {
            if let Some(s) = insp.slots.get(*slot_id) {
                let jump = if ro {
                    String::new()
                } else {
                    format!(
                        r#"<button type="button" class="btn ms-xs warn-quiet" data-ms-open-diff="{}">Diff</button>"#,
                        escape_html(&s.slot)
                    )
                };
                checks_html.push_str(&format!(
                    r#"<div class="ms-gate-row is-warn"><div class="ms-gate-top"><span class="fw-500">{} updated</span>{jump}</div><div class="mono subtle ms-gate-sub">{}</div></div>"#,
                    escape_html(&s.diff_scope),
                    escape_html(&s.card_ref)
                ));
            }
        }
        for (cid, deps) in &insp.missing_deps {
            for dep in deps {
                checks_html.push_str(&format!(
                    r#"<div class="ms-gate-row is-warn"><span class="muted">Missing dep:</span> <span class="mono">{}</span> <span class="subtle">for {}</span></div>"#,
                    escape_html(dep),
                    escape_html(cid.split('/').next_back().unwrap_or(cid))
                ));
            }
        }
        for (cid, deps) in &insp.out_of_order_deps {
            for dep in deps {
                checks_html.push_str(&format!(
                    r#"<div class="ms-gate-row is-warn"><span class="muted">Forward ref:</span> <span class="mono">{}</span> appears after <span class="mono">{}</span></div>"#,
                    escape_html(dep.split('/').next_back().unwrap_or(dep)),
                    escape_html(cid.split('/').next_back().unwrap_or(cid))
                ));
            }
        }
        for mc in insp.macro_conflicts() {
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-warn"><span class="muted">Macro clash:</span> <span class="mono">{}</span> differs across placed threads.</div>"#,
                escape_html(&mc.command)
            ));
        }
    }
    for slot_id in &override_slots {
        if let Some(s) = insp.slots.get(*slot_id) {
            let jump = if ro {
                String::new()
            } else {
                format!(
                    r#"<button type="button" class="btn ms-xs ghost" data-ms-open-diff="{}">Diff</button>"#,
                    escape_html(&s.slot)
                )
            };
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-live"><div class="ms-gate-top"><span class="fw-500">Local paper wording</span>{jump}</div><div class="mono subtle ms-gate-sub">{}</div></div>"#,
                escape_html(&s.card_ref)
            ));
        }
    }
    checks_html.push_str("</div>");

    // Precheck section.
    checks_html.push_str(
        r#"<div class="ms-rr-sec"><div class="ms-rr-head"><span>Precheck</span><span class="mono">offline</span></div>"#,
    );
    if pre.blockers.is_empty()
        && pre.warnings.is_empty()
        && insp.flagged_source_placed.is_empty()
        && insp.unverified_placed.is_empty()
        && insp.unverified_backing.is_empty()
    {
        checks_html.push_str(
            r#"<div class="ms-gate-row is-ok"><span class="ms-st ok"><span class="ms-dot ok"></span>0 blockers &middot; citations &amp; refs clean.</span></div>"#,
        );
    } else {
        for b in &pre.blockers {
            let strip_btn = if !ro && b.code == "llm_artifact" {
                r#"<button type="button" class="btn ms-xs err-quiet" data-ms-strip-llm="1">Strip</button>"#
            } else {
                ""
            };
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-err"><div class="ms-gate-top"><span class="t-err fw-500">BLOCKER &middot; {}</span>{strip_btn}</div><div class="muted ms-gate-sub">{}</div></div>"#,
                escape_html(&b.code),
                escape_html(&b.message)
            ));
        }
        for w in &pre.warnings {
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-warn"><div class="fw-500">WARN &middot; {}</div><div class="muted ms-gate-sub">{}</div></div>"#,
                escape_html(&w.code),
                escape_html(&w.message)
            ));
        }
        for (card_ref, sid) in &insp.flagged_source_placed {
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-warn"><span class="muted">Flagged source:</span> <span class="mono">{}</span> cited by <span class="mono">{}</span></div>"#,
                escape_html(sid),
                escape_html(card_ref)
            ));
        }
        for unv in &insp.unverified_placed {
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-warn"><span class="muted">Unverified card:</span> <span class="mono">{}</span></div>"#,
                escape_html(unv)
            ));
        }
        for (owner, backing) in &insp.unverified_backing {
            checks_html.push_str(&format!(
                r#"<div class="ms-gate-row is-warn"><span class="muted">Unverified backing helper:</span> <span class="mono">{}</span> <span class="subtle">for {}</span></div>"#,
                escape_html(backing),
                escape_html(owner.split('/').next_back().unwrap_or(owner))
            ));
        }
    }
    checks_html.push_str("</div>");

    // 2. Seam audit tab body.
    let (seam_tone, seam_html) = render_right_rail_seam_pane(
        insp,
        pre,
        &slug_esc,
        &csrf_esc,
        &RightRailCtx {
            receipt,
            drivers,
            default_referee,
            default_effort,
            active_job,
            mode,
            csrf_token,
        },
    );

    // 3. Export tab body.
    let src_name = insp.manifest.engine.source_filename();
    let export_html = render_right_rail_export_pane(insp, &slug_esc, src_name, ro);

    let active_seam = active_job.is_some();
    let checks_badge = if issue_count > 0 {
        let tone = if has_err { "err" } else { "warn" };
        format!(r#" <span class="ms-st {tone} tabular">{issue_count}</span>"#)
    } else {
        String::new()
    };
    let seam_dot = if !pre.blockers.is_empty() || pre.is_over_seam_budget() || seam_tone == "err" {
        r#" <span class="ms-dot err"></span>"#
    } else {
        ""
    };

    format!(
        r##"<div class="ms-rail-tabs" role="tablist">
  <button type="button" class="ms-rail-tab{c_act}" data-ms-rtab="checks" role="tab">Checks{checks_badge}</button>
  <button type="button" class="ms-rail-tab{s_act}" data-ms-rtab="seam" role="tab">Seam audit{seam_dot}</button>
  <button type="button" class="ms-rail-tab" data-ms-rtab="export" role="tab">Export</button>
</div>
<div class="ms-pane-scroll">
  <div data-ms-rpanel="checks"{c_hid}>{checks_html}</div>
  <div data-ms-rpanel="seam"{s_hid}>{seam_html}</div>
  <div data-ms-rpanel="export" hidden>{export_html}</div>
</div>
<div class="ms-rr-footer">
  <span class="ms-st ok"><span class="ms-dot ok"></span>{src_name} live</span>
  <span class="mono subtle">prose bidirectional</span>
</div>"##,
        c_act = if active_seam { "" } else { " is-active" },
        s_act = if active_seam { " is-active" } else { "" },
        c_hid = if active_seam { " hidden" } else { "" },
        s_hid = if active_seam { "" } else { " hidden" },
    )
}

fn render_right_rail_seam_pane(
    insp: &ManuscriptInspection,
    pre: &ManuscriptPrecheckReport,
    slug_esc: &str,
    csrf_esc: &str,
    ctx: &RightRailCtx<'_>,
) -> (&'static str, String) {
    let ro = ctx.mode.is_read_only();
    let (seam_tone, seam_label) = match ctx.receipt {
        None => ("mute", "NOT RUN"),
        Some(r) if r.file_hash != insp.source_sha256 => ("warn", "STALE"),
        Some(r) => match r.verdict {
            ManuscriptVerdict::Pass => ("ok", "PASS"),
            ManuscriptVerdict::NeedsRevision => ("warn", "NEEDS_REVISION"),
            ManuscriptVerdict::Fail => ("err", "FAIL"),
        },
    };
    let mut seam_html = format!(
        r#"<div class="ms-rr-sec"><div class="ms-rr-head"><span>Blind standalone referee</span><span class="ms-st {seam_tone}">{seam_label}</span></div><p class="small muted">Reads compiled source with zero card-side context and stripped marker comments to catch dropped hypotheses and notation drift.</p>"#
    );
    let adjust_cap_btn = if !ro && !ctx.mode.is_static_export() {
        r#"<a href="/settings?section=drivers" class="btn ms-xs ghost" data-settings-open="drivers">Adjust cap</a>"#
    } else {
        ""
    };
    if let Some(sb) = pre.seam_budget_blocker() {
        seam_html.push_str(&format!(
            r#"<div class="ms-gate-row is-err"><div class="ms-gate-top"><span class="t-err fw-500">SEAM GATE &middot; {}</span>{adjust_cap_btn}</div><div class="muted ms-gate-sub">{}</div></div>"#,
            escape_html(&sb.code),
            escape_html(&sb.message),
        ));
    } else {
        let size_str = crate::settings::format_int_commas(pre.body_chars);
        let budget_text = match pre.char_budget {
            Some(cap) => format!(
                "{size_str} / {} chars",
                crate::settings::format_int_commas(cap)
            ),
            None => format!("{size_str} chars &middot; unlimited"),
        };
        let cap_link = if !ro && !ctx.mode.is_static_export() {
            r#"<a href="/settings?section=drivers" class="small muted" data-settings-open="drivers">Cap settings</a>"#
        } else {
            ""
        };
        seam_html.push_str(&format!(
            r#"<div class="ms-gate-top small muted"><span>Size: <span class="mono">{budget_text}</span></span>{cap_link}</div>"#
        ));
    }
    if !ro {
        let mut drv_list: Vec<(&str, &crate::drivers::DriverConfig)> = ctx
            .drivers
            .drivers
            .iter()
            .map(|(k, v)| (k.as_str(), v))
            .collect();
        drv_list.sort_by_key(|(k, _)| *k);
        let opts = render_driver_options(&drv_list, ctx.default_referee);
        if !drv_list.is_empty() {
            let mut effort_opts = String::new();
            for lvl in [
                EffortLevel::Low,
                EffortLevel::Medium,
                EffortLevel::High,
                EffortLevel::Max,
            ] {
                let sel = if lvl == ctx.default_effort {
                    " selected"
                } else {
                    ""
                };
                effort_opts.push_str(&format!(
                    r#"<option value="{v}"{sel}>{v}</option>"#,
                    v = lvl.as_str()
                ));
            }
            let run_disabled = if pre.is_over_seam_budget() {
                r#" disabled title="Manuscript exceeds configured Seam Audit char cap; adjust cap in Settings -> Drivers & Sync""#
            } else {
                ""
            };
            seam_html.push_str(&format!(
                r##"<form method="post" action="/manuscript/{slug_esc}/verify" class="form-stack" data-ms-seam-form="1" data-no-dirty="1">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <label class="small">Referee driver
    <select name="driver">{opts}</select>
  </label>
  <div class="ms-seam-opts">
    <label class="small">Model (optional)
      <input type="text" name="model" placeholder="default" />
    </label>
    <label class="small">Effort
      <select name="effort">{effort_opts}</select>
    </label>
  </div>
  <button type="submit" class="btn"{run_disabled}>Run seam audit</button>
</form>"##
            ));
        } else {
            seam_html.push_str(
                r#"<div class="small subtle">Configure a driver in Settings to run blind seam audits.</div>"#,
            );
        }
    }
    if let Some(jid) = ctx.active_job {
        let jid_esc = escape_html(jid);
        let cancel_btn = if ro {
            String::new()
        } else {
            format!(
                r#"<button type="button" class="btn ms-xs err-quiet" id="ms-job-cancel-btn" data-ms-cancel-job="{jid_esc}">Cancel</button>"#
            )
        };
        seam_html.push_str(&format!(
            r#"<div class="ms-job-box" id="ms-live-job-box"><div class="ms-job-head"><span class="small muted" id="ms-job-label">Live seam audit output</span>{cancel_btn}</div><pre id="job-live-log" data-job-id="{jid_esc}" class="mono small"></pre></div>"#
        ));
    }
    seam_html.push_str("</div>");

    if let Some(rec) = ctx.receipt {
        let report_btn = if ctx.mode.is_static_export() {
            String::new()
        } else {
            r#"<button type="button" class="btn ms-xs ghost" data-ms-open-report="seam">Full report</button>"#
                .to_string()
        };
        seam_html.push_str(&format!(
            r#"<div class="ms-rr-sec"><div class="ms-rr-head"><span>Findings</span>{report_btn}</div>"#
        ));
        if rec.must_fix.is_empty() && rec.ignorable.is_empty() {
            seam_html.push_str(&format!(
                r#"<div class="ms-gate-row is-ok">{}</div>"#,
                escape_html(rec.summary.trim())
            ));
        } else {
            for m in &rec.must_fix {
                seam_html.push_str(&format!(
                    r#"<div class="ms-gate-row is-err"><div class="t-err fw-500">MUST_FIX</div><div class="muted ms-gate-sub">{}</div></div>"#,
                    escape_html(m)
                ));
            }
            for ig in &rec.ignorable {
                seam_html.push_str(&format!(
                    r#"<div class="ms-gate-row is-warn"><div class="fw-500">NOTE</div><div class="muted ms-gate-sub">{}</div></div>"#,
                    escape_html(ig)
                ));
            }
        }
        seam_html.push_str("</div>");
    }
    (seam_tone, seam_html)
}

fn render_right_rail_export_pane(
    insp: &ManuscriptInspection,
    slug_esc: &str,
    src_name: &str,
    ro: bool,
) -> String {
    let pdf_row = if insp.has_pdf && insp.pdf_is_stale {
        format!(
            r#"<div class="ms-gate-row is-warn"><div class="mono ms-gate-sub">paper.pdf</div><div class="t-warn small">Older than {src_name} &middot; recompile to refresh</div></div>"#
        )
    } else if insp.has_pdf {
        r#"<div class="ms-gate-row is-ok"><div class="mono ms-gate-sub">paper.pdf</div><div class="subtle small">Compiled PDF up to date</div></div>"#.to_string()
    } else {
        r#"<div class="ms-gate-row"><div class="mono ms-gate-sub">paper.pdf</div><div class="subtle small">Not compiled yet</div></div>"#.to_string()
    };
    let open_pdf_link = if insp.has_pdf {
        format!(
            r#"<a class="btn" href="/manuscript/{slug_esc}/pdf" target="_blank" rel="noopener">Open PDF</a>"#
        )
    } else {
        String::new()
    };
    let build_btns = if ro {
        open_pdf_link
    } else {
        format!(
            r#"<button type="button" class="btn primary" data-ms-compile="1">Compile PDF</button>
{open_pdf_link}
<button type="button" class="btn" data-ms-accept-clean="1">Sync clean card updates</button>
<button type="button" class="btn" data-ms-open-format="1">Paper formatting...</button>"#
        )
    };
    let gerby_sec = if ro {
        String::new()
    } else {
        format!(
            r#"<div class="ms-rr-sec"><div class="ms-rr-head"><span>Gerby / Stacks export</span><span class="mono subtle">tags/tags</span></div>
  <div class="subtle small ms-gerby-desc">One-way chapter <code>.tex</code> tree + append-only 4-char tags under <span class="mono">manuscripts/{slug_esc}/gerby/</span>.</div>
  <label class="ms-gerby-opt small"><input type="checkbox" id="ms-gerby-verified" /> Verified claims only</label>
  <label class="ms-gerby-opt small"><input type="checkbox" id="ms-gerby-backing" /> Include backing helper cards</label>
  <div class="ms-btn-stack ms-gerby-actions"><button type="button" class="btn" id="ms-gerby-btn" data-ms-export-gerby="1">Export Gerby fileset</button></div>
  <div id="ms-gerby-status" class="small muted ms-compile-status" role="status" aria-live="polite"></div>
</div>"#
        )
    };
    format!(
        r#"<div class="ms-rr-sec"><div class="ms-rr-head"><span>Manuscript files</span><span class="mono">{slug_esc}</span></div>
  <div class="ms-gate-row"><div class="mono ms-gate-sub">{src_name}</div><div class="subtle small">Fenced cards + live prose</div></div>
  <div class="ms-gate-row"><div class="mono ms-gate-sub">paper.toml</div><div class="subtle small">Sections, subsections &amp; modes</div></div>
  <div class="ms-gate-row"><div class="mono ms-gate-sub">references.bib</div><div class="subtle small">From library/index.toml</div></div>
  {pdf_row}
</div>
<div class="ms-rr-sec"><div class="ms-rr-head"><span>Actions</span></div>
  <div class="ms-btn-stack">{build_btns}</div>
  <div id="ms-compile-status" class="small muted ms-compile-status" role="status" aria-live="polite"></div>
</div>
{gerby_sec}"#
    )
}
