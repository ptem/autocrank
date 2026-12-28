use crate::fsutil::resolve_git_user_name;
use crate::model::*;
use crate::workspace::Workspace;

/// Outcome returned by `record_human_signoff`.
#[derive(Debug, Clone)]
pub struct HumanSignoffOutcome {
    pub short_hash: String,
    pub signed_by: Option<String>,
    pub waived_gap: bool,
}

/// Structured error returned by `record_human_signoff` so CLI and Web enforce identical
/// sign-off invariants while mapping cleanly to exit errors vs HTTP status codes.
#[derive(Debug)]
pub enum HumanSignoffError {
    NotFound(String),
    Validation(String),
    Conflict(String),
    Internal(anyhow::Error),
}

impl std::fmt::Display for HumanSignoffError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(m) | Self::Validation(m) | Self::Conflict(m) => f.write_str(m),
            Self::Internal(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for HumanSignoffError {}

/// Record human sign-off on `thread/claim`'s current Merkle hash, enforcing uniform override-note,
/// non-waivable `FAIL`, `GAP` waiver, `ABSTAIN`, modified-check, and `Formal`-mode invariants
/// across both `autocrank verify` and web `verify_claim_handler`.
pub fn record_human_signoff(
    ws: &Workspace,
    thread: &str,
    claim: &str,
    note: &str,
    waive_gap: bool,
) -> std::result::Result<HumanSignoffOutcome, HumanSignoffError> {
    let td = ws
        .threads
        .get(thread)
        .ok_or_else(|| HumanSignoffError::NotFound(format!("unknown thread `{thread}`")))?;
    let doc = td
        .claims
        .get(claim)
        .ok_or_else(|| HumanSignoffError::NotFound(format!("unknown claim `{thread}/{claim}`")))?;
    if doc.frontmatter.kind != CardKind::Claim {
        return Err(HumanSignoffError::Validation(format!(
            "card `{thread}/{claim}` has `kind = \"{}\"` — only `claim` cards can be human-verified",
            doc.frontmatter.kind.label()
        )));
    }
    let ws_eval = crate::merkle::evaluate_workspace(ws);
    let st = ws_eval
        .card(thread, claim)
        .ok_or_else(|| HumanSignoffError::NotFound(format!("unknown claim `{thread}/{claim}`")))?;
    let ev_existing = ws
        .load_evidence_strict(thread, claim)
        .map_err(|e| HumanSignoffError::Conflict(e.to_string()))?
        .unwrap_or_default();
    let cur_passes: Vec<&RefereeRecord> = ev_existing
        .all_referee_passes()
        .into_iter()
        .filter(|r| st.matches_receipt_hash(&r.claim_hash))
        .collect();
    let cur_ref = ev_existing
        .referee
        .as_ref()
        .filter(|r| st.matches_receipt_hash(&r.claim_hash));

    // `FAIL` is never waivable or signable on the current revision.
    if cur_passes.iter().any(|r| r.verdict == RefereeVerdict::Fail) {
        return Err(HumanSignoffError::Validation(
            "cannot sign off on a FAIL referee verdict; fix the error first".into(),
        ));
    }

    let mut cur_gap_hashes: Vec<String> = cur_passes
        .iter()
        .filter(|r| r.verdict == RefereeVerdict::Gap)
        .map(|r| r.finding_hash())
        .collect();
    cur_gap_hashes.sort();
    cur_gap_hashes.dedup();

    let trimmed_note = note.trim();
    let (waived_referee_gap_hash, waived_referee_gap_hashes) = if waive_gap {
        match cur_ref {
            Some(r) if r.verdict == RefereeVerdict::Abstain => {
                return Err(HumanSignoffError::Validation(
                    "cannot waive an ABSTAIN verdict with `--waive-gap`; sign off directly with a written note explaining your human verification".into(),
                ));
            }
            Some(r) if r.verdict == RefereeVerdict::Gap && !cur_gap_hashes.is_empty() => {
                if trimmed_note.is_empty() {
                    return Err(HumanSignoffError::Validation(
                        "a written reason is required to waive an open referee gap".into(),
                    ));
                }
                let primary = r.finding_hash();
                let extras = if cur_gap_hashes.len() > 1 {
                    cur_gap_hashes
                } else {
                    Vec::new()
                };
                (Some(primary), extras)
            }
            _ => {
                return Err(HumanSignoffError::Validation(format!(
                    "no open referee GAP on current revision `{}` to waive",
                    st.short_hash
                )));
            }
        }
    } else {
        (None, Vec::new())
    };

    let mut warnings: Vec<String> = Vec::new();
    let mut push_warn = |msg: String| {
        if !warnings.contains(&msg) {
            warnings.push(msg);
        }
    };
    for te in &st.taint_entries {
        if waive_gap && te.kind == TaintKind::OpenRefereeGap {
            continue;
        }
        push_warn(te.message.clone());
    }
    if waive_gap {
        push_warn("waived referee gap".into());
    }
    if !st.referee_current {
        push_warn("no current referee pass".into());
    } else if cur_ref.is_some_and(|r| r.verdict == RefereeVerdict::Gap) && !waive_gap {
        push_warn("open referee gap on current hash".into());
    } else if cur_ref.is_some_and(|r| r.verdict == RefereeVerdict::Abstain) {
        push_warn("referee abstained on current hash".into());
    }
    if st.has_failed_check {
        push_warn("failed check present".into());
    }
    if st.check_modified_since_referee {
        push_warn("check script modified since last referee pass".into());
    }
    if td.config.mode == VerificationMode::Formal && !st.has_passed_formal {
        push_warn("formal thread missing passing formal_proof check".into());
    }
    if !warnings.is_empty() && trimmed_note.is_empty() {
        return Err(HumanSignoffError::Validation(format!(
            "override reason required ({})",
            warnings.join(", ")
        )));
    }

    let signed_by = resolve_git_user_name(&ws.root);
    let doc_ref = td.claims.get(claim);
    ws.update_evidence_strict(thread, claim, |ev| {
        if ev.locked_statement_hash.is_some()
            && ev.locked_lean_signatures.is_empty()
            && let Some(doc) = doc_ref
        {
            ev.locked_lean_signatures =
                crate::merkle::fresh_formal_lean_signatures_for(ws, thread, doc, ev, st);
        }
        ev.human_signoff = Some(HumanSignoff {
            claim_hash: st.merkle_hash.clone(),
            note: trimmed_note.to_string(),
            signed_at: chrono::Utc::now(),
            signed_by: signed_by.clone(),
            had_override_warnings: warnings,
            waived_referee_gap_hash,
            waived_referee_gap_hashes,
        });
        Ok(())
    })
    .map_err(HumanSignoffError::Internal)?;

    Ok(HumanSignoffOutcome {
        short_hash: st.short_hash.clone(),
        signed_by,
        waived_gap: waive_gap,
    })
}
