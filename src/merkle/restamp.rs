use super::{CardKey, WorkspaceEvaluation, parse_card_ref};
use crate::model::{EvidenceFile, ExcerptStatus, SourceProvenance};
use crate::workspace::{ThreadData, Workspace};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

fn card_has_mismatched_receipt(td: &ThreadData, cid: &str, canon_hash: &str) -> bool {
    let Some(ev) = td.evidence.get(cid) else {
        return false;
    };
    ev.checks.values().any(|r| r.claim_hash != canon_hash)
        || ev
            .referee
            .as_ref()
            .is_some_and(|r| r.claim_hash != canon_hash)
        || ev.referee_passes.iter().any(|p| p.claim_hash != canon_hash)
        || ev
            .human_signoff
            .as_ref()
            .is_some_and(|h| h.claim_hash != canon_hash)
}

fn check_slot_hash_mismatch(
    card_ref: &str,
    stored_hash: &str,
    hashes: &BTreeMap<CardKey, String>,
    targets: &mut BTreeSet<CardKey>,
) {
    let (th, cid) = parse_card_ref("", card_ref);
    let key = CardKey::new(th, cid);
    if hashes.get(&key).is_some_and(|ch| ch != stored_hash) {
        targets.insert(key);
    }
}

#[derive(serde::Deserialize)]
struct SlotReceiptHashesFile {
    #[serde(default)]
    slots: BTreeMap<String, SlotReceiptHashesEntry>,
}

#[derive(serde::Deserialize)]
struct SlotReceiptHashesEntry {
    #[serde(default)]
    card_ref: String,
    #[serde(default)]
    statement_fidelity: Option<SlotFidelityHashOnly>,
    #[serde(default)]
    proof_audit: Option<SlotProofHashOnly>,
}

#[derive(serde::Deserialize)]
struct SlotFidelityHashOnly {
    #[serde(default)]
    card_merkle_hash: String,
}

#[derive(serde::Deserialize)]
struct SlotProofHashOnly {
    #[serde(default)]
    card_merkle_hash: String,
    #[serde(default)]
    backing_merkle_hashes: BTreeMap<String, String>,
}

fn collect_mismatched_slot_receipt_cards(
    ws: &Workspace,
    hashes: &BTreeMap<CardKey, String>,
    targets: &mut BTreeSet<CardKey>,
) {
    let slots_dir = ws
        .root
        .join(".evidence")
        .join("_manuscripts")
        .join("_slots");
    if !fs::symlink_metadata(&slots_dir).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
        return;
    }
    let Ok(entries) = fs::read_dir(&slots_dir) else {
        return;
    };
    for entry in entries.filter_map(|e| e.ok()) {
        if entry.file_type().is_ok_and(|ft| ft.is_symlink()) {
            continue;
        }
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = fs::read(&path) else {
            continue;
        };
        let Ok(parsed) = serde_json::from_slice::<SlotReceiptHashesFile>(&raw) else {
            continue;
        };
        for slot in parsed.slots.values() {
            if slot.card_ref.is_empty() {
                continue;
            }
            if let Some(ref fid) = slot.statement_fidelity
                && !fid.card_merkle_hash.is_empty()
            {
                check_slot_hash_mismatch(&slot.card_ref, &fid.card_merkle_hash, hashes, targets);
            }
            if let Some(ref prf) = slot.proof_audit {
                if !prf.card_merkle_hash.is_empty() {
                    check_slot_hash_mismatch(
                        &slot.card_ref,
                        &prf.card_merkle_hash,
                        hashes,
                        targets,
                    );
                }
                for (bref, bh) in &prf.backing_merkle_hashes {
                    check_slot_hash_mismatch(bref, bh, hashes, targets);
                }
            }
        }
    }
}

/// Collect cards needing legacy hash computation (only cards with a mismatching on-disk card or
/// manuscript slot receipt unless `force_all_legacy` is true) plus `(needs_legacy_dep,
/// needs_legacy_excerpt)` flags.
pub(super) fn collect_legacy_hash_plan(
    ws: &Workspace,
    hashes: &BTreeMap<CardKey, String>,
    force_all_legacy: bool,
) -> (Vec<CardKey>, bool, bool) {
    let mut target_set: BTreeSet<CardKey> = BTreeSet::new();
    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            let key = CardKey::new(t_slug, c_id);
            if force_all_legacy
                || hashes
                    .get(&key)
                    .is_some_and(|ch| card_has_mismatched_receipt(td, c_id, ch))
            {
                target_set.insert(key);
            }
        }
    }
    if !force_all_legacy {
        collect_mismatched_slot_receipt_cards(ws, hashes, &mut target_set);
    }
    let targets: Vec<CardKey> = target_set.into_iter().collect();
    if targets.is_empty() {
        return (targets, false, false);
    }
    let needs_legacy_excerpt = ws
        .library
        .index
        .sources
        .values()
        .any(|s| s.provenance == SourceProvenance::ExternalRef)
        || ws
            .library
            .excerpts
            .values()
            .flat_map(|m| m.values())
            .any(|ex| ex.frontmatter.status != ExcerptStatus::Verified);
    let needs_legacy_dep = ws.threads.iter().any(|(t_slug, td)| {
        td.claims.values().any(|doc| {
            doc.frontmatter
                .deps
                .iter()
                .any(|raw| super::parse_card_ref(t_slug, raw).0 != t_slug)
        })
    });
    (targets, needs_legacy_dep, needs_legacy_excerpt)
}

fn evidence_has_matching_hash(ev: &EvidenceFile, hashes: &[&str]) -> bool {
    ev.checks
        .values()
        .any(|rec| hashes.contains(&rec.claim_hash.as_str()))
        || ev
            .referee
            .as_ref()
            .is_some_and(|r| hashes.contains(&r.claim_hash.as_str()))
        || ev
            .referee_passes
            .iter()
            .any(|p| hashes.contains(&p.claim_hash.as_str()))
        || ev
            .human_signoff
            .as_ref()
            .is_some_and(|h| hashes.contains(&h.claim_hash.as_str()))
}

/// Re-stamp `.evidence/` receipts whose `claim_hash` cryptographically matched a card's
/// pre-flip legacy Merkle hash onto its unchanged canonical `merkle_hash`.
/// Pre-checks in-memory `td.evidence` so cards without legacy-hashed receipts incur zero disk I/O.
/// Never re-stamps if `merkle_hash` changed.
pub fn restamp_legacy_receipts(
    ws: &Workspace,
    pre_eval: &WorkspaceEvaluation,
    post_eval: &WorkspaceEvaluation,
) -> Result<usize> {
    let mut updated_cards = 0usize;
    for (t_slug, td) in &ws.threads {
        let (Some(pre_te), Some(post_te)) =
            (pre_eval.threads.get(t_slug), post_eval.threads.get(t_slug))
        else {
            continue;
        };
        for c_id in td.claims.keys() {
            let (Some(pre_st), Some(post_st)) = (pre_te.states.get(c_id), post_te.states.get(c_id))
            else {
                continue;
            };
            if pre_st.merkle_hash != post_st.merkle_hash {
                continue;
            }
            let old_legacies = pre_st.all_legacy_hashes();
            if old_legacies.is_empty() {
                continue;
            }
            let Some(mem_ev) = td.evidence.get(c_id) else {
                continue;
            };
            if !evidence_has_matching_hash(mem_ev, &old_legacies) {
                continue;
            }
            let canon = &post_st.merkle_hash;
            let did_update = ws.update_evidence_strict_if_changed(t_slug, c_id, |next_ev| {
                let changed = remap_evidence_legacy_hashes(next_ev, canon, &old_legacies);
                Ok((changed, changed))
            })?;
            if did_update {
                updated_cards += 1;
            }
        }
    }
    Ok(updated_cards)
}

fn remap_evidence_legacy_hashes(
    next_ev: &mut EvidenceFile,
    canon: &str,
    old_legacies: &[&str],
) -> bool {
    let matches_old = |h: &str| old_legacies.contains(&h);
    let mut changed = false;
    for rec in next_ev.checks.values_mut() {
        if matches_old(&rec.claim_hash) {
            rec.claim_hash = canon.to_string();
            changed = true;
        }
    }
    let mut gap_remap: std::collections::BTreeMap<String, String> =
        std::collections::BTreeMap::new();
    let mut restamp_referee = |r: &mut crate::model::RefereeRecord| {
        if matches_old(&r.claim_hash) {
            let old_fh = r.finding_hash();
            r.claim_hash = canon.to_string();
            let new_fh = r.finding_hash();
            if old_fh != new_fh {
                gap_remap.insert(old_fh, new_fh);
            }
            changed = true;
        }
    };
    if let Some(ref mut r) = next_ev.referee {
        restamp_referee(r);
    }
    for p in &mut next_ev.referee_passes {
        restamp_referee(p);
    }
    if let Some(ref mut h) = next_ev.human_signoff {
        if matches_old(&h.claim_hash) {
            h.claim_hash = canon.to_string();
            changed = true;
        }
        if h.claim_hash == canon && !gap_remap.is_empty() {
            if let Some(ref mut wh) = h.waived_referee_gap_hash
                && let Some(new_fh) = gap_remap.get(wh.as_str())
            {
                *wh = new_fh.clone();
                changed = true;
            }
            for wh in &mut h.waived_referee_gap_hashes {
                if let Some(new_fh) = gap_remap.get(wh.as_str()) {
                    *wh = new_fh.clone();
                    changed = true;
                }
            }
        }
    }
    changed
}
