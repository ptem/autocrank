use super::model::{CardEnvKind, CardRenderMode, PaperManifest};
use super::ops::missing_upstream_cone_order;
use super::sync::CardSlotInspection;
use crate::library::parse_source_ref;
use crate::merkle::{WorkspaceEvaluation, parse_card_ref};
use crate::model::{CardKind, Lifecycle};
use crate::workspace::Workspace;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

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

    let mut out = Vec::new();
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
            let cone = missing_upstream_cone_order(ws, manifest, &card_ref);
            out.push(UnplacedPoolCard {
                needed_by_slots: needed_by.remove(&card_ref).unwrap_or_default(),
                extends_slots,
                missing_cone_size: cone.len(),
                card_ref,
                thread: th.clone(),
                kind_code: kind_code.to_string(),
                title: card.frontmatter.title.clone(),
                gist: card_gist_preview(&card.statement_section),
            });
        }
    }
    out
}
