use super::citations::check_citations_and_sources;
use super::{
    ManuscriptPrecheckFinding, ManuscriptPrecheckReport, manuscript_char_budget_for_workspace,
};
use crate::library::detect_llm_chat_artifact_line;
use crate::model::{CardKind, EpistemicState};
pub use crate::tex_scan::extract_document_body;
use crate::tex_scan::{extract_document_body_with_line_offset, strip_tex_comment_line};
use crate::workspace::{ThreadData, Workspace};
use std::collections::{BTreeMap, BTreeSet};

/// Mask Typst `//...` line comments and nested `/*...*/` block comments with ASCII spaces
/// while preserving newlines, `%` characters, `"..."` strings, and backtick raw spans.
fn strip_typst_comments(src: &str) -> String {
    crate::tex_scan::mask_typst(
        src,
        crate::tex_scan::TypstMaskOptions {
            mask_raw_body: false,
            mask_raw_delims: false,
            mask_strings: false,
        },
    )
}

fn is_slug_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b'_'
}

fn contains_slug_token(line: &str, slug: &str) -> bool {
    if slug.is_empty() {
        return false;
    }
    let bytes = line.as_bytes();
    let mut offset = 0usize;
    while let Some(rel) = line[offset..].find(slug) {
        let start = offset + rel;
        let end = start + slug.len();
        let left_ok = start == 0 || !is_slug_byte(bytes[start - 1]);
        let right_ok = end == bytes.len() || !is_slug_byte(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        offset = start + 1;
        while offset < line.len() && !line.is_char_boundary(offset) {
            offset += 1;
        }
    }
    false
}

pub fn extract_braced_args<'a>(line: &'a str, cmd: &str) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(idx) = rest.find(cmd) {
        let after = &rest[idx + cmd.len()..];
        if let Some(end) = after.find('}') {
            let arg = after[..end].trim();
            if !arg.is_empty() {
                out.push(arg);
            }
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    out
}

/// Deterministic zero-token audit of a standalone LaTeX manuscript before spending LLM referee tokens.
#[cfg(test)]
pub fn run_manuscript_prechecks(raw: &str) -> ManuscriptPrecheckReport {
    run_manuscript_prechecks_for_path(raw, "notes/paper.tex", None, None)
}

/// Path- and workspace-aware manuscript prechecks: uses Typst comment syntax (`//`, `/* ... */`)
/// for `.typ` files and TeX comment syntax (`%`) otherwise, scans full raw text for unmistakable
/// LLM chat artifacts, checks offline citation keys and imported-paper soft flags, and scans
/// word-bounded dead-end card slugs.
pub fn run_manuscript_prechecks_for_path(
    raw: &str,
    rel_path: &str,
    ws: Option<&Workspace>,
    td: Option<&ThreadData>,
) -> ManuscriptPrecheckReport {
    run_manuscript_prechecks_with_slot_evals(raw, rel_path, ws, td, None, None)
}

/// Path-, workspace-, and managed-manuscript-inspection-aware prechecks, accepting optional
/// precomputed per-slot audit evaluations so callers that already evaluated the workspace and
/// slot audits do not recompute them a second time.
pub fn run_manuscript_prechecks_with_slot_evals(
    raw: &str,
    rel_path: &str,
    ws: Option<&Workspace>,
    td: Option<&ThreadData>,
    insp: Option<&super::sync::ManuscriptInspection>,
    slot_evals: Option<&BTreeMap<String, super::slot_audit::SlotAuditEval>>,
) -> ManuscriptPrecheckReport {
    let is_typst = rel_path.to_ascii_lowercase().ends_with(".typ");
    let budget = manuscript_char_budget_for_workspace(ws);
    let (body, body_start_line) = if is_typst {
        (raw, 1)
    } else {
        extract_document_body_with_line_offset(raw)
    };
    let body_chars = body.chars().count();
    let mut report = ManuscriptPrecheckReport {
        blockers: Vec::new(),
        warnings: Vec::new(),
        body_chars,
        char_budget: budget,
    };

    let typst_stripped_pre;
    let body_for_len = if is_typst {
        typst_stripped_pre = strip_typst_comments(body);
        typst_stripped_pre.as_str()
    } else {
        body
    };
    let non_ws: usize = body_for_len
        .lines()
        .map(|l| {
            if is_typst {
                l
            } else {
                strip_tex_comment_line(l)
            }
        })
        .flat_map(|l| l.chars())
        .filter(|c| !c.is_whitespace())
        .count();
    if non_ws < 80 {
        report.blockers.push(ManuscriptPrecheckFinding {
            code: "empty_manuscript".into(),
            message: format!("Manuscript body is too short ({non_ws} non-whitespace chars)."),
        });
    }

    let trimmed_raw = raw.trim_start_matches('\u{feff}').trim_start();
    if trimmed_raw.starts_with("+++\n") || trimmed_raw.starts_with("+++\r\n") {
        report.blockers.push(ManuscriptPrecheckFinding {
            code: "metadata_leak".into(),
            message: "File starts with `+++` TOML claim frontmatter; strip internal card metadata before manuscript verification.".into(),
        });
    }

    let mut seen_blockers: BTreeSet<String> = BTreeSet::new();

    // Scan full raw file (preamble, body, post-\end{document}, and raw comments) for unmistakable LLM chat artifacts.
    for (idx, line) in raw.lines().enumerate() {
        if let Some(pat) = detect_llm_chat_artifact_line(line)
            && seen_blockers.insert(format!("llm:{pat}"))
        {
            report.blockers.push(ManuscriptPrecheckFinding {
                code: "llm_artifact".into(),
                message: format!(
                    "Line {}: leftover LLM chat artifact (`{pat}`); strip before submission.",
                    idx + 1
                ),
            });
        }
    }

    let leak_needles = [
        ("autocrank-verdict", "leaked `autocrank-verdict` block"),
        ("claim_hash", "leaked `claim_hash` metadata"),
        ("routes.toml", "leaked `routes.toml` workspace reference"),
        (".evidence/", "leaked `.evidence/` internal path"),
    ];
    let unfinished_needles = [
        ("[GAP", "unfinished `[GAP...]` marker"),
        ("TODO", "unfinished `TODO` marker"),
        ("FIXME", "unfinished `FIXME` marker"),
        ("TBD", "unfinished `TBD` marker"),
        ("\\cite{?}", "unresolved `\\cite{?}` placeholder"),
        ("\\ref{?}", "unresolved `\\ref{?}` placeholder"),
        ("???", "unfinished `???` placeholder"),
        (
            "State the main result and outline the structure of the paper here.",
            "unfilled starter introduction placeholder",
        ),
        ("Write the proof here", "unfilled starter proof placeholder"),
    ];
    let body_placeholder_lower = [
        ("[citation needed]", "unfinished `[citation needed]` marker"),
        (
            "[insert citation",
            "unfinished `[insert citation...]` marker",
        ),
        ("[add citation", "unfinished `[add citation...]` marker"),
    ];

    let mut labels: BTreeSet<String> = BTreeSet::new();
    let mut refs: Vec<(usize, String)> = Vec::new();
    let dead_slugs: Vec<&str> = if let Some(t) = td {
        t.claims
            .iter()
            .filter(|(_, d)| d.frontmatter.kind == crate::model::CardKind::DeadEnd)
            .map(|(cid, _)| cid.as_str())
            .collect()
    } else if let Some(w) = ws {
        w.threads
            .values()
            .flat_map(|t| {
                t.claims
                    .iter()
                    .filter(|(_, d)| d.frontmatter.kind == crate::model::CardKind::DeadEnd)
                    .map(|(cid, _)| cid.as_str())
            })
            .collect()
    } else {
        Vec::new()
    };
    let mut seen_dead: BTreeSet<&str> = BTreeSet::new();

    for (idx, line) in body_for_len.lines().enumerate() {
        let code_line = if is_typst {
            line
        } else {
            strip_tex_comment_line(line)
        };
        let lno = body_start_line + idx;

        for (needle, desc) in &leak_needles {
            if code_line.contains(needle) && seen_blockers.insert(format!("leak:{needle}")) {
                report.blockers.push(ManuscriptPrecheckFinding {
                    code: "metadata_leak".into(),
                    message: format!("Line {lno}: {desc}."),
                });
            }
        }
        for (needle, desc) in &unfinished_needles {
            if code_line.contains(needle) && seen_blockers.insert(format!("unf:{needle}")) {
                report.blockers.push(ManuscriptPrecheckFinding {
                    code: "unfinished_marker".into(),
                    message: format!("Line {lno}: {desc}."),
                });
            }
        }
        if code_line.contains('[') {
            let code_lower = code_line.to_ascii_lowercase();
            for (needle, desc) in &body_placeholder_lower {
                if code_lower.contains(needle) && seen_blockers.insert(format!("unf:{needle}")) {
                    report.blockers.push(ManuscriptPrecheckFinding {
                        code: "unfinished_marker".into(),
                        message: format!("Line {lno}: {desc}."),
                    });
                }
            }
        }

        if !is_typst {
            for lbl in extract_braced_args(code_line, "\\label{") {
                labels.insert(lbl.to_string());
            }
            for cmd in ["\\ref{", "\\eqref{"] {
                for r in extract_braced_args(code_line, cmd) {
                    refs.push((lno, r.to_string()));
                }
            }
        }

        for slug in &dead_slugs {
            if !seen_dead.contains(slug) && contains_slug_token(code_line, slug) {
                seen_dead.insert(slug);
                report.warnings.push(ManuscriptPrecheckFinding {
                    code: "dead_end_ref".into(),
                    message: format!(
                        "Line {lno}: references dead-end card `{slug}`; confirm this pruned approach is not cited as a proved result."
                    ),
                });
            }
        }
    }

    let mut reported_refs = BTreeSet::new();
    for (lno, r) in refs {
        if !labels.contains(&r) && reported_refs.insert(r.clone()) {
            report.warnings.push(ManuscriptPrecheckFinding {
                code: "unresolved_ref".into(),
                message: format!(
                    "Line {lno}: `\\ref{{{r}}}` has no matching `\\label{{{r}}}` in this file (check if defined in an `\\input` file or misspelled)."
                ),
            });
        }
    }

    check_citations_and_sources(raw, body, body_start_line, rel_path, ws, td, &mut report);

    if let Some(ms_insp) = insp {
        append_managed_manuscript_precheck_findings(ws, ms_insp, slot_evals, &mut report);
    }

    report
}

fn append_managed_manuscript_precheck_findings(
    ws: Option<&Workspace>,
    ms_insp: &super::sync::ManuscriptInspection,
    slot_evals: Option<&BTreeMap<String, super::slot_audit::SlotAuditEval>>,
    report: &mut ManuscriptPrecheckReport,
) {
    let has_any_item = ms_insp.manifest.sections.iter().any(|sec| {
        !sec.items.is_empty() || sec.subsections.iter().any(|sub| !sub.items.is_empty())
    });
    if ms_insp.manifest.sections.is_empty() || !has_any_item {
        report.blockers.push(ManuscriptPrecheckFinding {
            code: "empty_outline".into(),
            message: "Manuscript outline has no sections or items; add a section and place cards or prose before verification.".into(),
        });
    }
    for (slot_id, target) in &ms_insp.unplaced_wikilinks {
        report.warnings.push(ManuscriptPrecheckFinding {
            code: "unplaced_wikilink".into(),
            message: format!(
                "Slot `{slot_id}` references unplaced non-backing card `{target}` via wikilink; place it, attach it as `backing`, or rewrite the link."
            ),
        });
    }
    if let Some(w) = ws {
        let ws_eval = crate::merkle::evaluate_workspace(w);
        append_placed_card_epistemic_findings(w, &ws_eval, ms_insp, report);
        if let Err(e) = super::seam_audit::load_manuscript_receipt_strict(
            &w.root,
            super::model::WORKSPACE_MANUSCRIPT_NAMESPACE,
            &ms_insp.manifest.rel_source_path(&ms_insp.slug),
        ) {
            report.blockers.push(ManuscriptPrecheckFinding {
                code: "corrupt_manuscript_receipt".into(),
                message: format!("Manuscript verification receipt is corrupt: {e:#}"),
            });
        }
        if let Some(evals) = slot_evals {
            append_slot_audit_findings_from_evals(evals, report);
        } else {
            append_slot_audit_precheck_findings(w, &ws_eval, ms_insp, report);
        }
    } else if let Some(evals) = slot_evals {
        append_slot_audit_findings_from_evals(evals, report);
    }
}

fn append_placed_card_epistemic_findings(
    ws: &Workspace,
    ws_eval: &crate::merkle::WorkspaceEvaluation,
    ms_insp: &super::sync::ManuscriptInspection,
    report: &mut ManuscriptPrecheckReport,
) {
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for slot in ms_insp.slots.values() {
        if !seen.insert(slot.card_ref.clone()) {
            continue;
        }
        let Some((t_slug, c_id)) = slot.card_ref.split_once('/') else {
            continue;
        };
        let Some(doc) = ws.card(t_slug, c_id) else {
            continue;
        };
        let Some(st) = ws_eval.card(t_slug, c_id) else {
            continue;
        };
        if let Some(reason) = st.blocker_reason() {
            report.blockers.push(ManuscriptPrecheckFinding {
                code: "placed_card_blocked".into(),
                message: format!(
                    "Placed card `{}/{}` has an epistemic blocker ({}): {reason}",
                    t_slug, c_id, st.label
                ),
            });
            continue;
        }
        if doc.frontmatter.kind == CardKind::Claim && !st.is_clean_green {
            let has_open_gap = st.state == EpistemicState::RefereeGap && !st.referee_gap_waived;
            if has_open_gap
                || matches!(
                    st.state,
                    EpistemicState::Untested
                        | EpistemicState::NeedsReferee
                        | EpistemicState::Stale
                        | EpistemicState::RefereeAbstain
                )
            {
                report.warnings.push(ManuscriptPrecheckFinding {
                    code: "placed_card_unverified".into(),
                    message: format!(
                        "Placed claim `{}/{}` is not yet cleanly verified ({}).",
                        t_slug, c_id, st.label
                    ),
                });
            }
        }
    }
}

fn append_slot_audit_precheck_findings(
    ws: &Workspace,
    ws_eval: &crate::merkle::WorkspaceEvaluation,
    ms_insp: &super::sync::ManuscriptInspection,
    report: &mut ManuscriptPrecheckReport,
) {
    use super::slot_audit::{evaluate_all_slot_audits, load_manuscript_slot_receipts_strict};

    let receipts = match load_manuscript_slot_receipts_strict(&ws.root, &ms_insp.slug) {
        Ok(r) => r,
        Err(e) => {
            report.blockers.push(ManuscriptPrecheckFinding {
                code: "corrupt_slot_receipts".into(),
                message: format!(
                    "Slot audit receipts for `{}` are unreadable or corrupt: {e}",
                    ms_insp.slug
                ),
            });
            return;
        }
    };
    let evals = evaluate_all_slot_audits(ws, ws_eval, ms_insp, &receipts);
    append_slot_audit_findings_from_evals(&evals, report);
}

fn append_slot_audit_findings_from_evals(
    evals: &BTreeMap<String, super::slot_audit::SlotAuditEval>,
    report: &mut ManuscriptPrecheckReport,
) {
    use super::slot_audit::{SlotFidelityState, SlotProofState};

    for (slot_id, ev) in evals {
        match ev.statement_state {
            SlotFidelityState::Current(v) if v.is_blocking() => {
                let sum = ev
                    .statement_record
                    .as_ref()
                    .map(|r| r.summary.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("semantic statement drift detected");
                report.blockers.push(ManuscriptPrecheckFinding {
                    code: "slot_statement_drift".into(),
                    message: format!("Slot `{slot_id}` statement fidelity is `{v}`: {sum}"),
                });
            }
            SlotFidelityState::Current(super::slot_audit::SlotFidelityVerdict::Abstain)
                if ev.statement_needs_audit =>
            {
                let sum = ev
                    .statement_record
                    .as_ref()
                    .map(|r| r.summary.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("referee abstained");
                report.warnings.push(ManuscriptPrecheckFinding {
                    code: "slot_statement_abstained".into(),
                    message: format!("Slot `{slot_id}` statement fidelity abstained: {sum}"),
                });
            }
            SlotFidelityState::Stale(prev) => {
                report.warnings.push(ManuscriptPrecheckFinding {
                    code: "slot_statement_unchecked".into(),
                    message: format!(
                        "Slot `{slot_id}` statement fidelity receipt is stale (prior verdict: `{prev}`); re-run statement fidelity."
                    ),
                });
            }
            SlotFidelityState::Unchecked => {
                report.warnings.push(ManuscriptPrecheckFinding {
                    code: "slot_statement_unchecked".into(),
                    message: format!(
                        "Slot `{slot_id}` has locally edited statement wording without a current Statement Fidelity check."
                    ),
                });
            }
            SlotFidelityState::NotNeeded | SlotFidelityState::Current(_) => {}
        }

        match ev.proof_state {
            SlotProofState::Current(v) if v.is_blocking() => {
                let sum = ev
                    .proof_record
                    .as_ref()
                    .map(|r| r.summary.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("proof audit reported a gap or error");
                report.blockers.push(ManuscriptPrecheckFinding {
                    code: "slot_proof_failed".into(),
                    message: format!("Slot `{slot_id}` proof audit is `{v}`: {sum}"),
                });
            }
            SlotProofState::Current(super::slot_audit::SlotProofVerdict::Abstain)
                if ev.proof_needs_audit =>
            {
                let sum = ev
                    .proof_record
                    .as_ref()
                    .map(|r| r.summary.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("referee abstained");
                report.warnings.push(ManuscriptPrecheckFinding {
                    code: "slot_proof_abstained".into(),
                    message: format!("Slot `{slot_id}` proof audit abstained: {sum}"),
                });
            }
            SlotProofState::Stale(prev) => {
                report.warnings.push(ManuscriptPrecheckFinding {
                    code: "slot_proof_unchecked".into(),
                    message: format!(
                        "Slot `{slot_id}` proof audit receipt is stale (prior verdict: `{prev}`); re-run proof audit."
                    ),
                });
            }
            SlotProofState::Unchecked => {
                report.warnings.push(ManuscriptPrecheckFinding {
                    code: "slot_proof_unchecked".into(),
                    message: format!(
                        "Slot `{slot_id}` has locally edited proof/statement wording without a current Proof Audit."
                    ),
                });
            }
            SlotProofState::NotNeeded | SlotProofState::Current(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manuscript::slot_audit::load_manuscript_slot_receipts_strict;
    use crate::manuscript::{
        CreateManuscriptOptions, create_manuscript_with_options, inspect_manuscript,
    };
    use crate::merkle::evaluate_workspace;
    use crate::model::VerificationMode;
    use crate::workspace::{Workspace, init_workspace};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn corrupt_slot_receipts_fail_closed_in_strict_loader_and_precheck() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "corrupt-slot", "t1", VerificationMode::Informal).unwrap();
        let ws0 = Workspace::load(root).unwrap();
        let ws0_eval = evaluate_workspace(&ws0);
        create_manuscript_with_options(
            &ws0,
            &ws0_eval,
            CreateManuscriptOptions {
                slug: "p1".into(),
                title: "Paper 1".into(),
                authors: Vec::new(),
                engine: crate::manuscript::ManuscriptEngine::Tex,
                preset: crate::manuscript::ManuscriptStartPreset::Notes,
                abstract_text: None,
                seed: None,
            },
        )
        .unwrap();
        let slots_dir = root.join(".evidence/_manuscripts/_slots");
        fs::create_dir_all(&slots_dir).unwrap();
        fs::write(slots_dir.join("p1.json"), "{corrupt json").unwrap();

        assert!(
            load_manuscript_slot_receipts_strict(root, "p1").is_err(),
            "corrupt slot receipt must fail strict loader"
        );
        let ws = Workspace::load(root).unwrap();
        let ws_eval = evaluate_workspace(&ws);
        let insp = inspect_manuscript(&ws, &ws_eval, "p1").unwrap();
        let rel = insp.manifest.rel_source_path("p1");
        let pre = run_manuscript_prechecks_with_slot_evals(
            &insp.source_raw,
            &rel,
            Some(&ws),
            None,
            Some(&insp),
            None,
        );
        assert!(
            pre.blockers
                .iter()
                .any(|b| b.code == "corrupt_slot_receipts"),
            "expected corrupt_slot_receipts blocker, got {:?}",
            pre.blockers
        );
    }
}
