use super::{CardKey, WorkspaceEvaluation};
use crate::model::{EvidenceFile, ExcerptStatus, SourceProvenance};
use crate::workspace::{ThreadData, Workspace};
use anyhow::Result;
use std::collections::BTreeMap;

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

/// Collect cards needing legacy hash computation (only cards with a mismatching on-disk receipt
/// unless `force_all_legacy` is true) plus `(needs_legacy_dep, needs_legacy_excerpt)` flags.
pub(super) fn collect_legacy_hash_plan(
    ws: &Workspace,
    hashes: &BTreeMap<CardKey, String>,
    force_all_legacy: bool,
) -> (Vec<CardKey>, bool, bool) {
    let targets: Vec<CardKey> = ws
        .threads
        .iter()
        .flat_map(|(t_slug, td)| {
            td.claims.keys().filter_map(move |c_id| {
                let key = CardKey::new(t_slug, c_id);
                if force_all_legacy
                    || hashes
                        .get(&key)
                        .is_some_and(|ch| card_has_mismatched_receipt(td, c_id, ch))
                {
                    Some(key)
                } else {
                    None
                }
            })
        })
        .collect();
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
            let matches_old = |h: &str| old_legacies.contains(&h);
            let did_update = ws.update_evidence_strict_if_changed(t_slug, c_id, |next_ev| {
                let mut changed = false;
                for rec in next_ev.checks.values_mut() {
                    if matches_old(&rec.claim_hash) {
                        rec.claim_hash = canon.clone();
                        changed = true;
                    }
                }
                let old_ref_fh = next_ev.referee.as_ref().map(|r| r.finding_hash());
                if let Some(ref mut r) = next_ev.referee
                    && matches_old(&r.claim_hash)
                {
                    r.claim_hash = canon.clone();
                    changed = true;
                }
                for p in &mut next_ev.referee_passes {
                    if matches_old(&p.claim_hash) {
                        p.claim_hash = canon.clone();
                        changed = true;
                    }
                }
                let new_ref_fh = next_ev.referee.as_ref().map(|r| r.finding_hash());
                if let Some(ref mut h) = next_ev.human_signoff {
                    if matches_old(&h.claim_hash) {
                        h.claim_hash = canon.clone();
                        changed = true;
                    }
                    if &h.claim_hash == canon
                        && let (Some(old_fh), Some(new_fh)) = (&old_ref_fh, &new_ref_fh)
                        && old_fh != new_fh
                        && h.waived_referee_gap_hash.as_deref() == Some(old_fh.as_str())
                    {
                        h.waived_referee_gap_hash = Some(new_fh.clone());
                        changed = true;
                    }
                }
                Ok((changed, changed))
            })?;
            if did_update {
                updated_cards += 1;
            }
        }
    }
    Ok(updated_cards)
}
