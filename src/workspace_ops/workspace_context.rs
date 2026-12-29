use super::{compute_thread_graph, summarize_thread};
use crate::merkle::WorkspaceEvaluation;
use crate::model::ThreadStatus;
use crate::workspace::Workspace;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn first_nonempty_compact_line(text: &str, max_chars: usize) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let mut out = String::new();
    for (idx, ch) in line.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    Some(out)
}

/// Append upstream thread interfaces and cross-thread consumer summaries to `autocrank context <thread>`.
pub(super) fn append_thread_interface_context(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    thread_slug: &str,
    out: &mut String,
) {
    let tg = compute_thread_graph(ws);
    if let Some(td) = ws.threads.get(thread_slug)
        && !td.config.exports.is_empty()
    {
        out.push_str(&format!("Exports: {}\n", td.config.exports.join(", ")));
    }

    let upstream_edges = tg.upstream_of(thread_slug);
    if !upstream_edges.is_empty() {
        out.push_str("\n## Upstream Thread Interfaces\n");
        for edge in upstream_edges {
            let Some(utd) = ws.threads.get(&edge.provider) else {
                continue;
            };
            let ueval = &ws_eval.threads[&edge.provider];
            let status_tag = utd.config.status.tag_suffix();
            let rel_desc = edge.summary();
            out.push_str(&format!(
                "- `{}`{status_tag} ({rel_desc}) — {}\n",
                edge.provider, utd.config.title
            ));
            let mut shown: BTreeSet<String> = edge.imported_cards.iter().cloned().collect();
            if let Some(iface) = tg.interfaces.get(&edge.provider) {
                shown.extend(iface.explicit_exports.iter().cloned());
            }
            for cid in shown {
                if let Some(udoc) = utd.claims.get(&cid) {
                    let ust = &ueval.states[&cid];
                    let kind_tag = udoc
                        .frontmatter
                        .kind
                        .short_badge()
                        .map(|b| format!("[{b}] "))
                        .unwrap_or_default();
                    let used_mark = if edge.imported_cards.contains(&cid) {
                        " (in use)"
                    } else {
                        " (export)"
                    };
                    out.push_str(&format!(
                        "  - {kind_tag}`{}/{cid}` [{} | {}] {}{used_mark}\n",
                        edge.provider, ust.label, ust.short_hash, udoc.frontmatter.title
                    ));
                }
            }
        }
    }

    let downstream_edges = tg.downstream_of(thread_slug);
    if !downstream_edges.is_empty() {
        out.push_str("\n## Used by Other Threads\n");
        for edge in downstream_edges {
            out.push_str(&format!("- `{}` ({})\n", edge.consumer, edge.summary()));
        }
    }
}

/// Render a compact, workspace-wide orientation dump across all threads for an agent chat.
pub fn render_workspace_context(ws: &Workspace) -> String {
    let ws_eval = crate::merkle::evaluate_workspace(ws);
    let tg = compute_thread_graph(ws);
    let frontier = crate::frontier::compute_next_frontier(ws, &ws_eval, None);
    let mut frontier_by_thread: BTreeMap<String, usize> = BTreeMap::new();
    for item in &frontier {
        *frontier_by_thread.entry(item.thread.clone()).or_default() += 1;
    }

    let mut out = String::new();
    out.push_str(&format!(
        "# Workspace Context: `{}` ({} thread(s))\n",
        ws.config.name,
        ws.threads.len()
    ));
    if !ws.config.description.trim().is_empty() {
        out.push_str(&format!("{}\n", ws.config.description.trim()));
    }
    if !ws.spools.config.spools.is_empty() {
        out.push_str("\n## Mounted Spools\n");
        for (mount, m) in &ws.spools.config.spools {
            let hydrated = crate::spool::find_hydrated_spool_blob(&m.file_sha256).is_some();
            let pin_cnt = ws.spools.pins.get(mount).map_or(0, |pf| pf.pins.len());
            let loc_lbl = if hydrated { "hydrated" } else { "unhydrated" };
            let flag_lbl = if m.scan_flags.is_empty() {
                ""
            } else {
                ", flagged"
            };
            out.push_str(&format!(
                "- `@{mount}` ({}, {}, v{}, {}, {pin_cnt} cited, {loc_lbl}{flag_lbl})\n",
                m.pack_name,
                m.kind,
                m.version,
                m.trust.label()
            ));
        }
    }
    if !ws.library.index.sources.is_empty() {
        let n_src = ws.library.index.sources.len();
        let mut n_ex = 0usize;
        let mut n_unv = 0usize;
        let mut n_susp = 0usize;
        for (sid, ex_map) in &ws.library.excerpts {
            for (ex_slug, doc) in ex_map {
                n_ex += 1;
                if doc.frontmatter.suspect {
                    n_susp += 1;
                }
                if !ws.library.is_excerpt_verified(sid, ex_slug) {
                    n_unv += 1;
                }
            }
        }
        let n_flagged = ws
            .library
            .index
            .sources
            .values()
            .filter(|s| !s.scan_flags.is_empty())
            .count();
        out.push_str(&format!(
            "Library: {n_src} source(s), {n_ex} excerpt(s) ({n_unv} unverified, {n_susp} suspect, {n_flagged} flagged)\n"
        ));
    }

    let groups = [
        ("Active Threads", ThreadStatus::Active),
        ("Settled Foundation Threads", ThreadStatus::Settled),
        ("Parked Threads", ThreadStatus::Parked),
    ];
    for (heading, want_status) in groups {
        let slugs: Vec<&String> = tg
            .topo_order
            .iter()
            .filter(|s| {
                ws.threads
                    .get(*s)
                    .is_some_and(|td| td.config.status == want_status)
            })
            .collect();
        if slugs.is_empty() {
            continue;
        }
        out.push_str(&format!("\n## {heading}\n"));
        for slug in slugs {
            let Some(summary) = summarize_thread(ws, &ws_eval, &tg, &frontier_by_thread, slug)
            else {
                continue;
            };
            let td = &ws.threads[slug];
            let eval = &ws_eval.threads[slug];
            out.push_str(&format!(
                "- `{slug}` ({}) [{}] — {}\n",
                summary.mode,
                summary.progress_label(),
                summary.title
            ));
            if !summary.question.trim().is_empty() {
                out.push_str(&format!("  Question: {}\n", summary.question.trim()));
            }
            let show_cards: &[String] = if want_status == ThreadStatus::Settled {
                summary.interface.collapsed_display_cards()
            } else {
                &summary.interface.explicit_exports
            };
            if !show_cards.is_empty() {
                out.push_str("  Interface:\n");
                for cid in show_cards {
                    if let Some(doc) = td.claims.get(cid) {
                        let st = &eval.states[cid];
                        let kind_tag = doc
                            .frontmatter
                            .kind
                            .short_badge()
                            .map(|b| format!("[{b}] "))
                            .unwrap_or_default();
                        out.push_str(&format!(
                            "    - {kind_tag}`{slug}/{cid}` [{} | {}] {}\n",
                            st.label, st.short_hash, doc.frontmatter.title
                        ));
                    }
                }
            }
        }
    }

    if !tg.edges.is_empty() || !tg.mutual_couplings.is_empty() {
        out.push_str("\n## Inter-Thread Dependencies\n");
        for e in &tg.edges {
            out.push_str(&format!(
                "- `{}` -> `{}` ({})\n",
                e.provider,
                e.consumer,
                e.summary()
            ));
        }
        let mut mutual_pairs: std::collections::BTreeSet<(&str, &str)> =
            std::collections::BTreeSet::new();
        for mc in &tg.mutual_couplings {
            mutual_pairs.insert((mc.thread_a.as_str(), mc.thread_b.as_str()));
            mutual_pairs.insert((mc.thread_b.as_str(), mc.thread_a.as_str()));
            out.push_str(&format!(
                "- [WARN] Mutual dependency: `{}` <-> `{}` ({} ->, {} <-)\n",
                mc.thread_a, mc.thread_b, mc.a_to_b_edges, mc.b_to_a_edges
            ));
        }
        for (prov, cons) in &tg.back_edges {
            if !mutual_pairs.contains(&(prov.as_str(), cons.as_str())) {
                out.push_str(&format!(
                    "- [WARN] Thread cycle back-edge: `{prov}` -> `{cons}`\n"
                ));
            }
        }
    }

    if !frontier.is_empty() {
        out.push_str("\n## Next Unblocked Frontier (Workspace)\n");
        for item in frontier.iter().take(8) {
            let unblocks = if item.unblocks_count > 0 {
                format!(" | unblocks {}", item.unblocks_count)
            } else {
                String::new()
            };
            out.push_str(&format!(
                "- `{}/{}` [{}]{unblocks} — {} ({})\n",
                item.thread, item.card, item.label, item.title, item.suggested_action
            ));
        }
    }

    out
}
