use super::{MergeOutcome, merge_extra_json_maps};
use crate::manuscript::slot_audit::MAX_SLOT_AUDIT_HISTORY;
use crate::manuscript::{
    ManuscriptSlotReceiptsFile, SlotAuditEvidence, SlotAuditFingerprints, SlotFidelityRecord,
    SlotProofAuditRecord,
};
use crate::model::{ExcerptVerifyMethod, ExcerptVerifyReceipt};
use std::collections::{BTreeMap, BTreeSet};

/// Hash-aware 3-way merger for `.evidence/_excerpts/<source>/<slug>.json`.
pub fn merge_excerpt_receipt_3way(
    base: Option<&ExcerptVerifyReceipt>,
    ours: Option<&ExcerptVerifyReceipt>,
    theirs: Option<&ExcerptVerifyReceipt>,
    current_body_hash: Option<&str>,
) -> MergeOutcome<ExcerptVerifyReceipt> {
    if ours == theirs {
        return match ours {
            Some(v) => MergeOutcome::Clean(v.clone()),
            None => MergeOutcome::Deleted,
        };
    }
    if ours == base {
        return match theirs {
            Some(v) => MergeOutcome::Clean(v.clone()),
            None => MergeOutcome::Deleted,
        };
    }
    if theirs == base {
        return match ours {
            Some(v) => MergeOutcome::Clean(v.clone()),
            None => MergeOutcome::Deleted,
        };
    }
    let (Some(o), Some(t)) = (ours, theirs) else {
        // Delete vs modify (base was Some, one side deleted, the other modified):
        // stay epistemically conservative and strictly commutative by never resurrecting
        // a deleted/revoked verification receipt.
        return MergeOutcome::Deleted;
    };
    let empty_extra = BTreeMap::new();
    let b_extra = base.map(|x| &x.extra).unwrap_or(&empty_extra);
    let merged_extra = match merge_extra_json_maps(b_extra, &o.extra, &t.extra) {
        Ok(m) => m,
        Err(reasons) => return MergeOutcome::Conflict { reasons },
    };
    let oc = current_body_hash.is_some_and(|h| o.body_hash == h);
    let tc = current_body_hash.is_some_and(|h| t.body_hash == h);
    let method_rank = |m: ExcerptVerifyMethod| -> u8 {
        match m {
            ExcerptVerifyMethod::HumanVerified => 2,
            ExcerptVerifyMethod::OpenedTexExact => 1,
        }
    };
    let mut winner = if oc && !tc {
        o.clone()
    } else if tc && !oc {
        t.clone()
    } else if oc && tc && o.method != t.method {
        if o.method == ExcerptVerifyMethod::HumanVerified {
            o.clone()
        } else {
            t.clone()
        }
    } else if (
        t.verified_at,
        method_rank(t.method),
        &t.body_hash,
        &t.signed_by,
        &t.source_id,
        &t.excerpt_slug,
    ) > (
        o.verified_at,
        method_rank(o.method),
        &o.body_hash,
        &o.signed_by,
        &o.source_id,
        &o.excerpt_slug,
    ) {
        t.clone()
    } else {
        o.clone()
    };
    winner.extra = merged_extra;
    MergeOutcome::Clean(winner)
}

fn cmp_fidelity_records(a: &SlotFidelityRecord, b: &SlotFidelityRecord) -> std::cmp::Ordering {
    (
        a.recorded_at,
        a.verdict.severity(),
        a.card_merkle_hash.as_str(),
        a.slot_stmt_sha12.as_str(),
        a.preceding_defs_sha12.as_str(),
    )
        .cmp(&(
            b.recorded_at,
            b.verdict.severity(),
            b.card_merkle_hash.as_str(),
            b.slot_stmt_sha12.as_str(),
            b.preceding_defs_sha12.as_str(),
        ))
        .then_with(|| {
            (
                a.driver.as_str(),
                a.model.as_deref(),
                a.effort.as_deref(),
                a.summary.as_str(),
                a.notes.as_str(),
            )
                .cmp(&(
                    b.driver.as_str(),
                    b.model.as_deref(),
                    b.effort.as_deref(),
                    b.summary.as_str(),
                    b.notes.as_str(),
                ))
        })
        .then_with(|| {
            serde_json::to_string(&a.extra)
                .unwrap_or_default()
                .cmp(&serde_json::to_string(&b.extra).unwrap_or_default())
        })
}

fn cmp_proof_records(a: &SlotProofAuditRecord, b: &SlotProofAuditRecord) -> std::cmp::Ordering {
    (
        a.recorded_at,
        a.verdict.severity(),
        a.card_merkle_hash.as_str(),
        a.slot_stmt_sha12.as_str(),
        a.slot_proof_sha12.as_str(),
        a.preceding_defs_sha12.as_str(),
    )
        .cmp(&(
            b.recorded_at,
            b.verdict.severity(),
            b.card_merkle_hash.as_str(),
            b.slot_stmt_sha12.as_str(),
            b.slot_proof_sha12.as_str(),
            b.preceding_defs_sha12.as_str(),
        ))
        .then_with(|| a.backing_merkle_hashes.cmp(&b.backing_merkle_hashes))
        .then_with(|| {
            (
                a.driver.as_str(),
                a.model.as_deref(),
                a.effort.as_deref(),
                a.summary.as_str(),
                a.notes.as_str(),
            )
                .cmp(&(
                    b.driver.as_str(),
                    b.model.as_deref(),
                    b.effort.as_deref(),
                    b.summary.as_str(),
                    b.notes.as_str(),
                ))
        })
        .then_with(|| {
            serde_json::to_string(&a.extra)
                .unwrap_or_default()
                .cmp(&serde_json::to_string(&b.extra).unwrap_or_default())
        })
}

fn merge_fidelity_record_3way(
    base: Option<&SlotFidelityRecord>,
    ours: Option<&SlotFidelityRecord>,
    theirs: Option<&SlotFidelityRecord>,
    cur_fp: Option<&SlotAuditFingerprints>,
) -> std::result::Result<Option<SlotFidelityRecord>, Vec<String>> {
    if ours == theirs {
        return Ok(ours.cloned());
    }
    if ours == base {
        return Ok(theirs.cloned());
    }
    if theirs == base {
        return Ok(ours.cloned());
    }
    let (Some(o), Some(t)) = (ours, theirs) else {
        // Delete-vs-modify conservatism: drop deleted passing/non-blocking attestations,
        // but preserve any surviving blocking drift finding.
        return Ok(ours.or(theirs).filter(|r| r.verdict.is_blocking()).cloned());
    };
    let empty_extra = BTreeMap::new();
    let b_extra = base.map(|x| &x.extra).unwrap_or(&empty_extra);
    let merged_extra = merge_extra_json_maps(b_extra, &o.extra, &t.extra)?;

    let oc = cur_fp.is_some_and(|fp| o.matches_fingerprints(fp));
    let tc = cur_fp.is_some_and(|fp| t.matches_fingerprints(fp));
    let same_fp = (oc && tc)
        || (o.card_merkle_hash == t.card_merkle_hash
            && o.slot_stmt_sha12 == t.slot_stmt_sha12
            && o.preceding_defs_sha12 == t.preceding_defs_sha12);

    let mut winner = if oc && !tc {
        o.clone()
    } else if tc && !oc {
        t.clone()
    } else if same_fp {
        let os = o.verdict.severity();
        let ts = t.verdict.severity();
        if os > ts {
            o.clone()
        } else if ts > os || cmp_fidelity_records(t, o).is_gt() {
            t.clone()
        } else {
            o.clone()
        }
    } else if cmp_fidelity_records(t, o).is_gt() {
        t.clone()
    } else {
        o.clone()
    };
    winner.extra = merged_extra;
    Ok(Some(winner))
}

fn merge_proof_record_3way(
    base: Option<&SlotProofAuditRecord>,
    ours: Option<&SlotProofAuditRecord>,
    theirs: Option<&SlotProofAuditRecord>,
    cur_fp: Option<&SlotAuditFingerprints>,
) -> std::result::Result<Option<SlotProofAuditRecord>, Vec<String>> {
    if ours == theirs {
        return Ok(ours.cloned());
    }
    if ours == base {
        return Ok(theirs.cloned());
    }
    if theirs == base {
        return Ok(ours.cloned());
    }
    let (Some(o), Some(t)) = (ours, theirs) else {
        // Delete-vs-modify conservatism: drop deleted passing/non-blocking attestations,
        // but preserve any surviving blocking proof-audit failure.
        return Ok(ours.or(theirs).filter(|r| r.verdict.is_blocking()).cloned());
    };
    let empty_extra = BTreeMap::new();
    let b_extra = base.map(|x| &x.extra).unwrap_or(&empty_extra);
    let merged_extra = merge_extra_json_maps(b_extra, &o.extra, &t.extra)?;

    let oc = cur_fp.is_some_and(|fp| o.matches_fingerprints(fp));
    let tc = cur_fp.is_some_and(|fp| t.matches_fingerprints(fp));
    let same_fp = (oc && tc)
        || (o.card_merkle_hash == t.card_merkle_hash
            && o.backing_merkle_hashes == t.backing_merkle_hashes
            && o.slot_stmt_sha12 == t.slot_stmt_sha12
            && o.slot_proof_sha12 == t.slot_proof_sha12
            && o.preceding_defs_sha12 == t.preceding_defs_sha12);

    let mut winner = if oc && !tc {
        o.clone()
    } else if tc && !oc {
        t.clone()
    } else if same_fp {
        let os = o.verdict.severity();
        let ts = t.verdict.severity();
        if os > ts {
            o.clone()
        } else if ts > os || cmp_proof_records(t, o).is_gt() {
            t.clone()
        } else {
            o.clone()
        }
    } else if cmp_proof_records(t, o).is_gt() {
        t.clone()
    } else {
        o.clone()
    };
    winner.extra = merged_extra;
    Ok(Some(winner))
}

fn merge_slot_evidence_3way(
    base: Option<&SlotAuditEvidence>,
    ours: Option<&SlotAuditEvidence>,
    theirs: Option<&SlotAuditEvidence>,
    cur_fp: Option<&SlotAuditFingerprints>,
) -> std::result::Result<Option<SlotAuditEvidence>, Vec<String>> {
    if ours == theirs {
        return Ok(ours.cloned());
    }
    if ours == base {
        return Ok(theirs.cloned());
    }
    if theirs == base {
        return Ok(ours.cloned());
    }
    let (Some(o), Some(t)) = (ours, theirs) else {
        // Delete-vs-modify conservatism: drop deleted slot evidence when non-blocking,
        // but preserve it if either statement or proof audit holds a blocking finding.
        return Ok(ours
            .or(theirs)
            .filter(|s| {
                s.statement_fidelity
                    .as_ref()
                    .is_some_and(|r| r.verdict.is_blocking())
                    || s.proof_audit
                        .as_ref()
                        .is_some_and(|r| r.verdict.is_blocking())
            })
            .cloned());
    };
    let empty_extra = BTreeMap::new();
    let b_extra = base.map(|x| &x.extra).unwrap_or(&empty_extra);
    let merged_extra = merge_extra_json_maps(b_extra, &o.extra, &t.extra)?;

    let card_ref = cur_fp
        .map(|fp| fp.card_ref.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if o.card_ref.is_empty() {
                t.card_ref.clone()
            } else if t.card_ref.is_empty() {
                o.card_ref.clone()
            } else {
                o.card_ref.clone().max(t.card_ref.clone())
            }
        });

    let merged_stmt = merge_fidelity_record_3way(
        base.and_then(|x| x.statement_fidelity.as_ref()),
        o.statement_fidelity.as_ref(),
        t.statement_fidelity.as_ref(),
        cur_fp,
    )?;
    let mut stmt_hist: Vec<SlotFidelityRecord> = Vec::new();
    for rec in o
        .statement_history
        .iter()
        .chain(t.statement_history.iter())
        .chain(o.statement_fidelity.iter())
        .chain(t.statement_fidelity.iter())
    {
        if merged_stmt.as_ref() != Some(rec) {
            stmt_hist.push(rec.clone());
        }
    }
    stmt_hist.sort_by(cmp_fidelity_records);
    stmt_hist.dedup();
    if stmt_hist.len() > MAX_SLOT_AUDIT_HISTORY {
        let drain_n = stmt_hist.len() - MAX_SLOT_AUDIT_HISTORY;
        stmt_hist.drain(..drain_n);
    }

    let merged_proof = merge_proof_record_3way(
        base.and_then(|x| x.proof_audit.as_ref()),
        o.proof_audit.as_ref(),
        t.proof_audit.as_ref(),
        cur_fp,
    )?;
    let mut proof_hist: Vec<SlotProofAuditRecord> = Vec::new();
    for rec in o
        .proof_history
        .iter()
        .chain(t.proof_history.iter())
        .chain(o.proof_audit.iter())
        .chain(t.proof_audit.iter())
    {
        if merged_proof.as_ref() != Some(rec) {
            proof_hist.push(rec.clone());
        }
    }
    proof_hist.sort_by(cmp_proof_records);
    proof_hist.dedup();
    if proof_hist.len() > MAX_SLOT_AUDIT_HISTORY {
        let drain_n = proof_hist.len() - MAX_SLOT_AUDIT_HISTORY;
        proof_hist.drain(..drain_n);
    }

    Ok(Some(SlotAuditEvidence {
        card_ref,
        statement_fidelity: merged_stmt,
        statement_history: stmt_hist,
        proof_audit: merged_proof,
        proof_history: proof_hist,
        extra: merged_extra,
    }))
}

/// Slot-by-slot commutative, idempotent, epistemically conservative 3-way merger for
/// `.evidence/_manuscripts/_slots/<slug>.json`.
pub fn merge_manuscript_slot_receipts_3way(
    base: Option<&ManuscriptSlotReceiptsFile>,
    ours: Option<&ManuscriptSlotReceiptsFile>,
    theirs: Option<&ManuscriptSlotReceiptsFile>,
    current_fps: &BTreeMap<String, SlotAuditFingerprints>,
) -> MergeOutcome<ManuscriptSlotReceiptsFile> {
    if ours == theirs {
        return match ours {
            Some(v) => MergeOutcome::Clean(v.clone()),
            None => MergeOutcome::Deleted,
        };
    }
    if ours == base {
        return match theirs {
            Some(v) => MergeOutcome::Clean(v.clone()),
            None => MergeOutcome::Deleted,
        };
    }
    if theirs == base {
        return match ours {
            Some(v) => MergeOutcome::Clean(v.clone()),
            None => MergeOutcome::Deleted,
        };
    }
    let (Some(o), Some(t)) = (ours, theirs) else {
        // Delete vs modify (base was Some, one side deleted, the other modified):
        // stay epistemically conservative and strictly commutative by never resurrecting
        // a deleted/revoked verification receipt.
        return MergeOutcome::Deleted;
    };

    let empty_extra = BTreeMap::new();
    let b_extra = base.map(|x| &x.extra).unwrap_or(&empty_extra);
    let merged_extra = match merge_extra_json_maps(b_extra, &o.extra, &t.extra) {
        Ok(m) => m,
        Err(reasons) => return MergeOutcome::Conflict { reasons },
    };

    let mut all_keys: BTreeSet<&str> = BTreeSet::new();
    if let Some(b) = base {
        for k in b.slots.keys() {
            all_keys.insert(k.as_str());
        }
    }
    for k in o.slots.keys() {
        all_keys.insert(k.as_str());
    }
    for k in t.slots.keys() {
        all_keys.insert(k.as_str());
    }

    let mut merged_slots = BTreeMap::new();
    let mut conflict_reasons = Vec::new();
    for key in all_keys {
        let bs = base.and_then(|b| b.slots.get(key));
        let os = o.slots.get(key);
        let ts = t.slots.get(key);
        let cur_fp = current_fps.get(key);
        match merge_slot_evidence_3way(bs, os, ts, cur_fp) {
            Ok(Some(ev)) => {
                merged_slots.insert(key.to_string(), ev);
            }
            Ok(None) => {}
            Err(reasons) => {
                for r in reasons {
                    conflict_reasons.push(format!("slot `{key}`: {r}"));
                }
            }
        }
    }
    if !conflict_reasons.is_empty() {
        return MergeOutcome::Conflict {
            reasons: conflict_reasons,
        };
    }

    let manuscript_slug = if o.manuscript_slug.is_empty() {
        t.manuscript_slug.clone()
    } else if t.manuscript_slug.is_empty() {
        o.manuscript_slug.clone()
    } else {
        o.manuscript_slug.clone().max(t.manuscript_slug.clone())
    };

    MergeOutcome::Clean(ManuscriptSlotReceiptsFile {
        schema_version: o.schema_version.max(t.schema_version),
        manuscript_slug,
        slots: merged_slots,
        extra: merged_extra,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manuscript::{SlotFidelityVerdict, SlotProofVerdict};
    use crate::merge::{StructuredFileKind, classify_structured_path};
    use chrono::TimeZone;

    fn mk_fid(verdict: SlotFidelityVerdict, stmt_h: &str, secs: i64) -> SlotFidelityRecord {
        SlotFidelityRecord {
            card_merkle_hash: "cardhash111".into(),
            slot_stmt_sha12: stmt_h.into(),
            preceding_defs_sha12: "defsha111111".into(),
            verdict,
            summary: format!("summary-{verdict}"),
            notes: format!("notes-{verdict}"),
            driver: "drv".into(),
            model: Some("m".into()),
            effort: Some("high".into()),
            recorded_at: chrono::Utc.timestamp_opt(secs, 0).unwrap(),
            extra: BTreeMap::new(),
        }
    }

    fn mk_proof(verdict: SlotProofVerdict, proof_h: &str, secs: i64) -> SlotProofAuditRecord {
        SlotProofAuditRecord {
            card_merkle_hash: "cardhash111".into(),
            backing_merkle_hashes: BTreeMap::from([("t1/h1".into(), "backhash".into())]),
            slot_stmt_sha12: "stmtsha11111".into(),
            slot_proof_sha12: proof_h.into(),
            preceding_defs_sha12: "defsha111111".into(),
            verdict,
            summary: format!("summary-{verdict}"),
            notes: format!("notes-{verdict}"),
            driver: "drv".into(),
            model: Some("m".into()),
            effort: Some("high".into()),
            recorded_at: chrono::Utc.timestamp_opt(secs, 0).unwrap(),
            extra: BTreeMap::new(),
        }
    }

    fn mk_fp(stmt_h: &str, proof_h: &str) -> SlotAuditFingerprints {
        SlotAuditFingerprints {
            card_ref: "t1/c1".into(),
            card_merkle_hash: "cardhash111".into(),
            card_legacy_hashes: Vec::new(),
            backing_merkle_hashes: BTreeMap::from([("t1/h1".into(), "backhash".into())]),
            backing_legacy_hashes: BTreeMap::new(),
            slot_stmt_sha12: stmt_h.into(),
            slot_proof_sha12: proof_h.into(),
            preceding_defs_sha12: "defsha111111".into(),
            paired_statement_text: String::new(),
            preamble_macros: Vec::new(),
            preceding_setup_blocks: Vec::new(),
            preceding_placed_statements: Vec::new(),
            paired_statement_modified: false,
        }
    }

    #[test]
    fn classify_slots_receipt_before_generic_manuscript_receipt() {
        assert_eq!(
            classify_structured_path(".evidence/_manuscripts/_slots/paper-a.json"),
            Some(StructuredFileKind::ManuscriptSlotReceiptJson)
        );
        assert_eq!(
            classify_structured_path(".evidence/_manuscripts/_workspace/paper-a-12345678.json"),
            Some(StructuredFileKind::ManuscriptReceiptJson)
        );
    }

    #[test]
    fn slot_receipt_merge_is_commutative_idempotent_and_conservative() {
        let mut ours = ManuscriptSlotReceiptsFile::new("paper-a");
        ours.slots.insert(
            "t1/c1:full".into(),
            SlotAuditEvidence {
                card_ref: "t1/c1".into(),
                statement_fidelity: Some(mk_fid(
                    SlotFidelityVerdict::Equivalent,
                    "stmtsha11111",
                    200,
                )),
                statement_history: Vec::new(),
                proof_audit: Some(mk_proof(SlotProofVerdict::Pass, "proofsha1111", 200)),
                proof_history: Vec::new(),
                extra: BTreeMap::new(),
            },
        );
        ours.slots.insert(
            "t1/c2:full".into(),
            SlotAuditEvidence {
                card_ref: "t1/c2".into(),
                statement_fidelity: Some(mk_fid(SlotFidelityVerdict::Equivalent, "stmt2", 150)),
                ..Default::default()
            },
        );

        let mut theirs = ManuscriptSlotReceiptsFile::new("paper-a");
        theirs.slots.insert(
            "t1/c1:full".into(),
            SlotAuditEvidence {
                card_ref: "t1/c1".into(),
                statement_fidelity: Some(mk_fid(
                    SlotFidelityVerdict::Weakened,
                    "stmtsha11111",
                    100,
                )),
                statement_history: Vec::new(),
                proof_audit: Some(mk_proof(SlotProofVerdict::Fail, "proofsha1111", 100)),
                proof_history: Vec::new(),
                extra: BTreeMap::new(),
            },
        );
        theirs.slots.insert(
            "t1/c3:full".into(),
            SlotAuditEvidence {
                card_ref: "t1/c3".into(),
                proof_audit: Some(mk_proof(SlotProofVerdict::Pass, "proof3", 180)),
                ..Default::default()
            },
        );

        let fps = BTreeMap::from([("t1/c1:full".into(), mk_fp("stmtsha11111", "proofsha1111"))]);

        let ab = merge_manuscript_slot_receipts_3way(None, Some(&ours), Some(&theirs), &fps);
        let ba = merge_manuscript_slot_receipts_3way(None, Some(&theirs), Some(&ours), &fps);
        assert_eq!(ab, ba, "3-way merge must be strictly commutative");

        let MergeOutcome::Clean(merged) = ab else {
            panic!("expected Clean merge");
        };
        assert_eq!(merged.slots.len(), 3, "disjoint slots preserved");
        let s1 = &merged.slots["t1/c1:full"];
        assert_eq!(
            s1.statement_fidelity.as_ref().unwrap().verdict,
            SlotFidelityVerdict::Weakened,
            "WEAKENED beats newer EQUIVALENT on same fingerprint"
        );
        assert_eq!(
            s1.statement_history.len(),
            1,
            "losing record kept in history"
        );
        assert_eq!(
            s1.proof_audit.as_ref().unwrap().verdict,
            SlotProofVerdict::Fail,
            "FAIL beats newer PASS on same fingerprint"
        );
        assert_eq!(s1.proof_history.len(), 1);

        // Idempotent
        let idem = merge_manuscript_slot_receipts_3way(None, Some(&merged), Some(&merged), &fps);
        assert_eq!(idem, MergeOutcome::Clean(merged));
    }

    #[test]
    fn slot_receipt_merge_prefers_current_fingerprints_over_stale() {
        let mut ours = ManuscriptSlotReceiptsFile::new("paper-a");
        ours.slots.insert(
            "t1/c1:full".into(),
            SlotAuditEvidence {
                card_ref: "t1/c1".into(),
                statement_fidelity: Some(mk_fid(SlotFidelityVerdict::Weakened, "oldstmt", 500)),
                ..Default::default()
            },
        );
        let mut theirs = ManuscriptSlotReceiptsFile::new("paper-a");
        theirs.slots.insert(
            "t1/c1:full".into(),
            SlotAuditEvidence {
                card_ref: "t1/c1".into(),
                statement_fidelity: Some(mk_fid(SlotFidelityVerdict::Equivalent, "newstmt", 100)),
                ..Default::default()
            },
        );
        let fps = BTreeMap::from([("t1/c1:full".into(), mk_fp("newstmt", "proofsha1111"))]);
        let MergeOutcome::Clean(m1) =
            merge_manuscript_slot_receipts_3way(None, Some(&ours), Some(&theirs), &fps)
        else {
            panic!("expected clean merge");
        };
        let MergeOutcome::Clean(m2) =
            merge_manuscript_slot_receipts_3way(None, Some(&theirs), Some(&ours), &fps)
        else {
            panic!("expected clean merge");
        };
        assert_eq!(m1, m2);
        assert_eq!(
            m1.slots["t1/c1:full"]
                .statement_fidelity
                .as_ref()
                .unwrap()
                .verdict,
            SlotFidelityVerdict::Equivalent,
            "current fingerprint wins over stale fingerprint"
        );
    }

    #[test]
    fn excerpt_receipt_delete_vs_modify_is_conservative_and_commutative() {
        let base = ExcerptVerifyReceipt {
            source_id: "p1".into(),
            excerpt_slug: "thm1".into(),
            body_hash: "H1".into(),
            method: ExcerptVerifyMethod::HumanVerified,
            verified_at: chrono::DateTime::from_timestamp(100, 0).unwrap(),
            signed_by: Some("Alice".into()),
            extra: BTreeMap::new(),
        };
        let mut modified = base.clone();
        modified.verified_at = chrono::DateTime::from_timestamp(200, 0).unwrap();

        let ab = merge_excerpt_receipt_3way(Some(&base), None, Some(&modified), Some("H1"));
        let ba = merge_excerpt_receipt_3way(Some(&base), Some(&modified), None, Some("H1"));
        assert_eq!(ab, MergeOutcome::Deleted);
        assert_eq!(ab, ba, "delete vs modify must remain strictly commutative");
    }
}
