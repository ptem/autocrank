use super::model::{CardEnvKind, CardRenderMode, PaperManifest};
use super::sync::CardSlotInspection;
use crate::library::parse_source_ref;
use crate::merkle::{WorkspaceEvaluation, parse_card_ref};
use crate::model::{CardKind, Lifecycle};
use crate::workspace::Workspace;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

#[derive(Debug, Clone, Serialize)]
pub struct UnplacedPoolCard {
    pub card_ref: String,
    pub thread: String,
    pub kind_code: String,
    pub title: String,
    pub gist: String,
    pub needed_by_slots: Vec<String>,
    pub extends_slots: Vec<String>,
    pub missing_cone_size: usize,
}

#[derive(Default)]
pub(super) struct ManuscriptDepDiagnostics {
    pub missing_deps: BTreeMap<String, Vec<String>>,
    pub out_of_order_deps: BTreeMap<String, Vec<String>>,
    pub missing_dep_pool: BTreeSet<String>,
    pub unverified_placed: Vec<String>,
    pub unverified_backing: Vec<(String, String)>,
    pub flagged_source_placed: Vec<(String, String)>,
}

pub(super) fn analyze_manuscript_dependencies(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    manifest: &PaperManifest,
    placed_order: &[String],
    placed_pos: &BTreeMap<String, usize>,
    proof_pos: &BTreeMap<String, usize>,
) -> ManuscriptDepDiagnostics {
    let card_backing = manifest.card_backing_map();
    let mut diag = ManuscriptDepDiagnostics::default();
    let mut seen_checked: BTreeSet<String> = BTreeSet::new();

    for (pos, card_ref) in placed_order.iter().enumerate() {
        if !seen_checked.insert(card_ref.clone()) {
            continue;
        }
        let Some((th, cid)) = card_ref.split_once('/') else {
            continue;
        };
        let Some(td) = ws.threads.get(th) else {
            continue;
        };
        let Some(claim) = td.claims.get(cid) else {
            continue;
        };

        if claim.frontmatter.kind == CardKind::Claim
            && let Some(ev) = ws_eval.card(th, cid)
            && !ev.is_clean_green
        {
            diag.unverified_placed.push(card_ref.clone());
        }

        for raw_src in &claim.frontmatter.sources {
            let (sid, _) = parse_source_ref(raw_src);
            if let Some(lib_src) = ws.library.index.sources.get(sid)
                && !lib_src.scan_flags.is_empty()
            {
                diag.flagged_source_placed
                    .push((card_ref.clone(), sid.to_string()));
            }
        }

        let backing_for_card: BTreeSet<&str> = card_backing
            .get(card_ref)
            .map(|v| v.iter().map(String::as_str).collect())
            .unwrap_or_default();
        for bref in &backing_for_card {
            if let Some((bt, bc)) = bref.split_once('/')
                && let Some(bcard) = ws.card(bt, bc)
            {
                if bcard.frontmatter.kind == CardKind::Claim
                    && let Some(bev) = ws_eval.card(bt, bc)
                    && !bev.is_clean_green
                {
                    diag.unverified_backing
                        .push((card_ref.clone(), (*bref).to_string()));
                }
                for raw_src in &bcard.frontmatter.sources {
                    let (sid, _) = parse_source_ref(raw_src);
                    if let Some(lib_src) = ws.library.index.sources.get(sid)
                        && !lib_src.scan_flags.is_empty()
                    {
                        diag.flagged_source_placed
                            .push(((*bref).to_string(), sid.to_string()));
                    }
                }
            }
        }

        let effective_proof_pos = proof_pos.get(card_ref).copied().unwrap_or(pos);
        for dep in &claim.frontmatter.deps {
            let dep_ref = if dep.contains('/') {
                dep.clone()
            } else {
                format!("{th}/{dep}")
            };
            if backing_for_card.contains(dep_ref.as_str()) {
                continue;
            }
            let dep_is_def = dep_ref
                .split_once('/')
                .and_then(|(dt, dc)| ws.card(dt, dc))
                .is_some_and(|d| d.frontmatter.kind == CardKind::Definition);
            let check_pos = if dep_is_def { pos } else { effective_proof_pos };
            match placed_pos.get(&dep_ref) {
                None => {
                    diag.missing_deps
                        .entry(card_ref.clone())
                        .or_default()
                        .push(dep_ref.clone());
                    diag.missing_dep_pool.insert(dep_ref);
                }
                Some(&dep_pos) if dep_pos > check_pos => {
                    diag.out_of_order_deps
                        .entry(card_ref.clone())
                        .or_default()
                        .push(dep_ref);
                }
                _ => {}
            }
        }
    }
    diag
}

fn card_gist_preview(raw: &str) -> String {
    let first = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .unwrap_or("");
    if first.chars().count() <= 180 {
        first.to_string()
    } else {
        let mut s: String = first.chars().take(177).collect();
        s.push_str("...");
        s
    }
}

/// Compute exact `missing_upstream_cone_order(ws, manifest, card_ref).len()` for every unplaced
/// active non-`DeadEnd` card in a single dense-bitset pass (`O((V + E) * V / 64)` instead of
/// `O(V * (V + E))` repeated BFS + Kahn sorts).
fn compute_missing_cone_sizes(unplaced_refs: &[String], ws: &Workspace) -> Vec<usize> {
    let n = unplaced_refs.len();
    if n == 0 {
        return Vec::new();
    }
    let idx_of: HashMap<&str, usize> = unplaced_refs
        .iter()
        .enumerate()
        .map(|(i, r)| (r.as_str(), i))
        .collect();
    let mut deps: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut dependents: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg: Vec<usize> = vec![0; n];

    for (u, uref) in unplaced_refs.iter().enumerate() {
        let Some((th, cid)) = uref.split_once('/') else {
            continue;
        };
        let Some(card) = ws.card(th, cid) else {
            continue;
        };
        for raw_dep in &card.frontmatter.deps {
            let (dth, dcid) = parse_card_ref(th, raw_dep);
            let dref = format!("{dth}/{dcid}");
            if let Some(&v) = idx_of.get(dref.as_str())
                && v != u
                && !deps[u].contains(&v)
            {
                deps[u].push(v);
                dependents[v].push(u);
                indeg[u] += 1;
            }
        }
    }

    let words = n.div_ceil(64);
    let mut reach = vec![0u64; n * words];
    for u in 0..n {
        reach[u * words + (u / 64)] |= 1u64 << (u % 64);
    }

    let mut q: VecDeque<usize> = (0..n).filter(|&u| indeg[u] == 0).collect();
    let mut processed = 0usize;
    while let Some(v) = q.pop_front() {
        processed += 1;
        let v_off = v * words;
        for &u in &dependents[v] {
            let u_off = u * words;
            for w in 0..words {
                reach[u_off + w] |= reach[v_off + w];
            }
            indeg[u] -= 1;
            if indeg[u] == 0 {
                q.push_back(u);
            }
        }
    }

    // Fixed-point propagation if any dependency cycles exist among unplaced cards.
    if processed < n {
        let mut changed = true;
        while changed {
            changed = false;
            for (u, u_deps) in deps.iter().enumerate() {
                let u_off = u * words;
                for &v in u_deps {
                    let v_off = v * words;
                    for w in 0..words {
                        let before = reach[u_off + w];
                        let after = before | reach[v_off + w];
                        if after != before {
                            reach[u_off + w] = after;
                            changed = true;
                        }
                    }
                }
            }
        }
    }

    (0..n)
        .map(|u| {
            let off = u * words;
            reach[off..off + words]
                .iter()
                .map(|w| w.count_ones() as usize)
                .sum()
        })
        .collect()
}

/// Build deterministic unplaced card pool metadata for the Proof Loom `Ghosts` popover and
/// inline Ghost Beat topological projection.
pub fn compute_unplaced_pool(
    ws: &Workspace,
    manifest: &PaperManifest,
    slots: &BTreeMap<String, CardSlotInspection>,
    missing_deps: &BTreeMap<String, Vec<String>>,
) -> Vec<UnplacedPoolCard> {
    let placed_cards: BTreeSet<String> = manifest
        .placed_cards()
        .into_iter()
        .map(|(c, _, _, _)| c)
        .collect();

    let mut primary_slot_by_card: BTreeMap<String, String> = BTreeMap::new();
    for (sid, s) in slots {
        if s.mode != CardRenderMode::Proof {
            primary_slot_by_card
                .entry(s.card_ref.clone())
                .or_insert_with(|| sid.clone());
        }
    }

    let mut needed_by: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (owner_ref, deps) in missing_deps {
        if let Some(owner_slot) = primary_slot_by_card.get(owner_ref) {
            for dep in deps {
                let list = needed_by.entry(dep.clone()).or_default();
                if !list.contains(owner_slot) {
                    list.push(owner_slot.clone());
                }
            }
        }
    }

    let mut candidates: Vec<(&str, &str, String)> = Vec::new();
    for (th, td) in &ws.threads {
        for (cid, card) in &td.claims {
            if card.frontmatter.kind == CardKind::DeadEnd
                || card.frontmatter.lifecycle != Lifecycle::Active
            {
                continue;
            }
            let card_ref = format!("{th}/{cid}");
            if placed_cards.contains(&card_ref) {
                continue;
            }
            candidates.push((th.as_str(), cid.as_str(), card_ref));
        }
    }

    let unplaced_refs: Vec<String> = candidates.iter().map(|(_, _, r)| r.clone()).collect();
    let cone_sizes = compute_missing_cone_sizes(&unplaced_refs, ws);

    let mut out = Vec::with_capacity(candidates.len());
    for ((th, cid, card_ref), missing_cone_size) in candidates.into_iter().zip(cone_sizes) {
        let Some(card) = ws.card(th, cid) else {
            continue;
        };
        let (_, _, kind_code) =
            CardEnvKind::Auto.resolve(card.frontmatter.kind, &card.frontmatter.title);
        let mut extends_slots = Vec::new();
        for dep in &card.frontmatter.deps {
            let (dth, dcid) = parse_card_ref(th, dep);
            let dref = format!("{dth}/{dcid}");
            if let Some(pslot) = primary_slot_by_card.get(&dref)
                && !extends_slots.contains(pslot)
            {
                extends_slots.push(pslot.clone());
            }
        }
        out.push(UnplacedPoolCard {
            needed_by_slots: needed_by.remove(&card_ref).unwrap_or_default(),
            extends_slots,
            missing_cone_size,
            card_ref,
            thread: th.to_string(),
            kind_code: kind_code.to_string(),
            title: card.frontmatter.title.clone(),
            gist: card_gist_preview(&card.statement_section),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manuscript::ops::missing_upstream_cone_order;
    use std::fs;

    #[test]
    fn dense_bitset_cone_sizes_match_reference_bfs_including_cycles_and_placed_cuts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let cards = root.join("threads/t1/cards");
        fs::create_dir_all(&cards).unwrap();
        fs::write(root.join("project.toml"), "name = \"t\"\n").unwrap();
        fs::write(
            root.join("threads/t1/thread.toml"),
            "title = \"T1\"\nquestion = \"Q\"\nmode = \"informal\"\nstatus = \"active\"\n",
        )
        .unwrap();
        let write_card = |id: &str, kind: &str, lifecycle: &str, deps: &[&str]| {
            let dep_s = deps
                .iter()
                .map(|d| format!("\"{d}\""))
                .collect::<Vec<_>>()
                .join(", ");
            fs::write(
                cards.join(format!("{id}.md")),
                format!(
                    "+++\ntitle = \"{id}\"\nkind = \"{kind}\"\nlifecycle = \"{lifecycle}\"\ndeps = [{dep_s}]\n+++\n\n## Statement\nS\n"
                ),
            )
            .unwrap();
        };
        write_card("p", "claim", "active", &[]);
        write_card("a", "claim", "active", &["p"]);
        write_card("b", "claim", "active", &["a", "dead", "parked"]);
        write_card("c", "claim", "active", &["a"]);
        write_card("d", "claim", "active", &["b", "c"]);
        write_card("cyc1", "claim", "active", &["cyc2", "a"]);
        write_card("cyc2", "claim", "active", &["cyc1"]);
        write_card("dead", "dead_end", "active", &[]);
        write_card("parked", "claim", "parked", &[]);

        let ws = Workspace::load(root).unwrap();
        let manifest: PaperManifest = toml::from_str(
            r#"
title = "Test"
engine = "tex"

[[sections]]
id = "sec-1"
title = "S1"

[[sections.items]]
card = "t1/p"
"#,
        )
        .unwrap();

        let pool = compute_unplaced_pool(&ws, &manifest, &BTreeMap::new(), &BTreeMap::new());
        assert_eq!(pool.len(), 6);
        for item in &pool {
            let expected = missing_upstream_cone_order(&ws, &manifest, &item.card_ref).len();
            assert_eq!(
                item.missing_cone_size, expected,
                "mismatch for {}",
                item.card_ref
            );
        }
    }
}
