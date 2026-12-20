use super::citations::check_citations_and_sources;
use super::{
    ManuscriptPrecheckFinding, ManuscriptPrecheckReport, manuscript_char_budget_for_workspace,
};
use crate::library::detect_llm_chat_artifact_line;
use crate::workspace::{ThreadData, Workspace};
use std::collections::{BTreeMap, BTreeSet};

fn strip_tex_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'%' {
            let mut bs = 0usize;
            let mut j = i;
            while j > 0 && bytes[j - 1] == b'\\' {
                bs += 1;
                j -= 1;
            }
            if bs.is_multiple_of(2) {
                return &line[..i];
            }
        }
    }
    line
}

/// Extract `\begin{document}...\end{document}` body for LaTeX files together with the 1-based
/// file line number where the extracted slice begins.
pub(super) fn extract_document_body_with_line_offset(raw: &str) -> (&str, usize) {
    let mut body_start: Option<(usize, usize)> = None;
    let mut offset = 0usize;
    let mut line_no = 1usize;
    for raw_line in raw.split_inclusive('\n') {
        let code = strip_tex_comment(raw_line);
        if body_start.is_none() {
            if let Some(pos) = code.find("\\begin{document}") {
                let start = offset + pos + "\\begin{document}".len();
                if let Some(end_rel) =
                    code[pos + "\\begin{document}".len()..].find("\\end{document}")
                {
                    return (&raw[start..start + end_rel], line_no);
                }
                body_start = Some((start, line_no));
            }
        } else if let Some((start, start_line)) = body_start
            && let Some(pos) = code.find("\\end{document}")
        {
            return (&raw[start..offset + pos], start_line);
        }
        offset += raw_line.len();
        if raw_line.ends_with('\n') {
            line_no += 1;
        }
    }
    if let Some((start, start_line)) = body_start {
        return (&raw[start..], start_line);
    }
    (raw, 1)
}

/// Extract `\begin{document}...\end{document}` body for LaTeX files so the preamble
/// is not mis-parsed as mathematical prose; ignores `%`-commented markers and stops at the
/// first uncommented `\end{document}` (matching TeX semantics). Falls back to full content
/// for Typst or fragments.
pub fn extract_document_body(raw: &str) -> &str {
    extract_document_body_with_line_offset(raw).0
}

/// Slice LaTeX source up to the first uncommented `\end{document}` (preserving preamble and byte offsets).
pub(super) fn slice_before_end_document(raw: &str) -> &str {
    let mut offset = 0usize;
    for raw_line in raw.split_inclusive('\n') {
        let code = strip_tex_comment(raw_line);
        if let Some(pos) = code.find("\\end{document}") {
            return &raw[..offset + pos];
        }
        offset += raw_line.len();
    }
    raw
}

/// Mask Typst `//...` line comments and nested `/*...*/` block comments with ASCII spaces
/// while preserving newlines, `%` characters, `"..."` strings, and backtick raw spans.
fn strip_typst_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i < len {
        if bytes[i] == b'"' {
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                let end_str = bytes[i] == b'"';
                i += 1;
                if end_str {
                    break;
                }
            }
            continue;
        }
        if bytes[i] == b'`' {
            let mut ticks = 0usize;
            while i + ticks < len && bytes[i + ticks] == b'`' {
                ticks += 1;
            }
            i += ticks;
            while i < len {
                if bytes[i] == b'`' {
                    let mut run = 0usize;
                    while i + run < len && bytes[i + run] == b'`' {
                        run += 1;
                    }
                    if run >= ticks {
                        i += ticks;
                        break;
                    }
                    i += run;
                    continue;
                }
                i += 1;
            }
            continue;
        }
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < len && bytes[i] != b'\n' {
                out[i] = b' ';
                i += 1;
            }
            continue;
        }
        if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            out[i] = b' ';
            out[i + 1] = b' ';
            i += 2;
            let mut depth = 1usize;
            while i < len && depth > 0 {
                if i + 1 < len && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    out[i] = b' ';
                    out[i + 1] = b' ';
                    depth += 1;
                    i += 2;
                } else if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    out[i] = b' ';
                    out[i + 1] = b' ';
                    depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] != b'\n' {
                        out[i] = b' ';
                    }
                    i += 1;
                }
            }
            continue;
        }
        i += 1;
    }
    #[expect(
        clippy::expect_used,
        reason = "only ASCII comment bytes are replaced with ASCII spaces"
    )]
    String::from_utf8(out).expect("strip_typst_comments preserves valid UTF-8")
}

/// Mask Typst comments and raw backtick blocks while keeping `"..."` string literals intact
/// so `#bibliography("...")` paths can be extracted safely.
pub(super) fn strip_typst_comments_and_raw(src: &str) -> String {
    let stripped = strip_typst_comments(src);
    let bytes = stripped.as_bytes();
    let len = bytes.len();
    let mut out = bytes.to_vec();
    let mut i = 0usize;
    while i < len {
        if bytes[i] == b'"' {
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                let end = bytes[i] == b'"';
                i += 1;
                if end {
                    break;
                }
            }
            continue;
        }
        if bytes[i] == b'`' {
            let mut ticks = 0usize;
            while i + ticks < len && bytes[i + ticks] == b'`' {
                ticks += 1;
            }
            for b in &mut out[i..i + ticks] {
                *b = b' ';
            }
            i += ticks;
            while i < len {
                if bytes[i] == b'`' {
                    let mut run = 0usize;
                    while i + run < len && bytes[i + run] == b'`' {
                        run += 1;
                    }
                    if run >= ticks {
                        for b in &mut out[i..i + ticks] {
                            *b = b' ';
                        }
                        i += ticks;
                        break;
                    }
                }
                if out[i] != b'\n' {
                    out[i] = b' ';
                }
                i += 1;
            }
            continue;
        }
        i += 1;
    }
    #[expect(
        clippy::expect_used,
        reason = "only ASCII backtick/raw bytes are replaced with ASCII spaces"
    )]
    String::from_utf8(out).expect("strip_typst_comments_and_raw preserves valid UTF-8")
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
    run_manuscript_prechecks_with_inspection(raw, rel_path, ws, td, None)
}

/// Path-, workspace-, and managed-manuscript-inspection-aware prechecks.
pub fn run_manuscript_prechecks_with_inspection(
    raw: &str,
    rel_path: &str,
    ws: Option<&Workspace>,
    td: Option<&ThreadData>,
    insp: Option<&super::sync::ManuscriptInspection>,
) -> ManuscriptPrecheckReport {
    run_manuscript_prechecks_with_slot_evals(raw, rel_path, ws, td, insp, None)
}

/// Same as `run_manuscript_prechecks_with_inspection`, accepting precomputed per-slot audit
/// evaluations so callers that already evaluated the workspace and slot audits do not recompute
/// them a second time.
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
        .map(|l| if is_typst { l } else { strip_tex_comment(l) })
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

    let typst_stripped;
    let scan_body = if is_typst {
        typst_stripped = strip_typst_comments(body);
        typst_stripped.as_str()
    } else {
        body
    };

    for (idx, line) in scan_body.lines().enumerate() {
        let code_line = if is_typst {
            line
        } else {
            strip_tex_comment(line)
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
        if let Some(evals) = slot_evals {
            append_slot_audit_findings_from_evals(evals, &mut report);
        } else if let Some(w) = ws {
            append_slot_audit_precheck_findings(w, ms_insp, &mut report);
        }
    }

    report
}

fn append_slot_audit_precheck_findings(
    ws: &Workspace,
    ms_insp: &super::sync::ManuscriptInspection,
    report: &mut ManuscriptPrecheckReport,
) {
    use super::slot_audit::{evaluate_all_slot_audits, load_manuscript_slot_receipts_strict};

    let ws_eval = crate::merkle::evaluate_workspace(ws);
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
    let evals = evaluate_all_slot_audits(ws, &ws_eval, ms_insp, &receipts);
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
