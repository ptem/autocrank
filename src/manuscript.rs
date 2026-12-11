use crate::drivers::{
    DriverInvocation, DriverRole, InvokeOptions, invoke_driver_with_options, load_drivers,
};
use crate::merkle::sha256_file;
use crate::model::EffortLevel;
use crate::workspace::{Workspace, safe_join, slugify};
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

const DEFAULT_MANUSCRIPT_CHAR_CAP: usize = 700_000;

/// System prompt for standalone blind manuscript audits (replaces `REFEREE_SYSTEM_PROMPT`
/// so manuscript reviewers emit `autocrank-manuscript-verdict`, never card `autocrank-verdict`).
pub const MANUSCRIPT_SYSTEM_PROMPT: &str = "You are an independent, adversarial mathematics manuscript referee. Audit the standalone manuscript strictly from what is written; do not assume missing definitions, omitted hypotheses, or unverified citations. Emit a single ```autocrank-manuscript-verdict``` fenced block with VERDICT: PASS | NEEDS_REVISION | FAIL, MUST_FIX, IGNORABLE, and SUMMARY.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ManuscriptVerdict {
    Pass,
    NeedsRevision,
    Fail,
}

impl fmt::Display for ManuscriptVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManuscriptVerdict::Pass => write!(f, "PASS"),
            ManuscriptVerdict::NeedsRevision => write!(f, "NEEDS_REVISION"),
            ManuscriptVerdict::Fail => write!(f, "FAIL"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManuscriptPrecheckFinding {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ManuscriptPrecheckReport {
    pub blockers: Vec<ManuscriptPrecheckFinding>,
    pub warnings: Vec<ManuscriptPrecheckFinding>,
    pub body_chars: usize,
    pub char_budget: usize,
}

impl ManuscriptPrecheckReport {
    pub fn has_blockers(&self) -> bool {
        !self.blockers.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManuscriptVerifyReceipt {
    pub rel_path: String,
    pub file_hash: String,
    pub verdict: ManuscriptVerdict,
    pub reviewer: String,
    #[serde(default)]
    pub must_fix: Vec<String>,
    #[serde(default)]
    pub ignorable: Vec<String>,
    pub summary: String,
    pub verified_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedManuscriptVerdict {
    pub verdict: ManuscriptVerdict,
    pub must_fix: Vec<String>,
    pub ignorable: Vec<String>,
    pub summary: String,
    pub demoted_reason: Option<String>,
}

pub fn manuscript_char_budget() -> usize {
    std::env::var("AUTOCRANK_MANUSCRIPT_CHAR_CAP")
        .ok()
        .and_then(|s| s.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_MANUSCRIPT_CHAR_CAP)
}

/// Extract `\begin{document}...\end{document}` body for LaTeX files so the preamble
/// is not mis-parsed as mathematical prose; falls back to full content for Typst or fragments.
pub fn extract_document_body(raw: &str) -> &str {
    if let Some(start) = raw.find("\\begin{document}") {
        let after = &raw[start + "\\begin{document}".len()..];
        if let Some(end) = after.rfind("\\end{document}") {
            return &after[..end];
        }
        return after;
    }
    raw
}

fn strip_tex_comment(line: &str) -> &str {
    let bytes = line.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] == b'%' {
            let escaped = i > 0 && bytes[i - 1] == b'\\';
            if !escaped {
                return &line[..i];
            }
        }
    }
    line
}

fn extract_braced_args<'a>(line: &'a str, cmd: &str) -> Vec<&'a str> {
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

/// Deterministic zero-token audit of a standalone manuscript before spending LLM referee tokens.
pub fn run_manuscript_prechecks(raw: &str) -> ManuscriptPrecheckReport {
    let budget = manuscript_char_budget();
    let body = extract_document_body(raw);
    let body_chars = body.chars().count();
    let mut report = ManuscriptPrecheckReport {
        blockers: Vec::new(),
        warnings: Vec::new(),
        body_chars,
        char_budget: budget,
    };

    let non_ws = body.chars().filter(|c| !c.is_whitespace()).count();
    if non_ws < 80 {
        report.blockers.push(ManuscriptPrecheckFinding {
            code: "empty_manuscript".into(),
            message: format!("Manuscript body is too short ({non_ws} non-whitespace chars)."),
        });
    }
    if body_chars > budget {
        report.blockers.push(ManuscriptPrecheckFinding {
            code: "oversized_manuscript".into(),
            message: format!(
                "Manuscript body is {body_chars} chars, exceeding the {budget}-char whole-doc budget. Split into self-contained parts instead of silently truncating."
            ),
        });
    }

    // Check leaked internal autocrank / pipeline metadata
    let trimmed_raw = raw.trim_start_matches('\u{feff}').trim_start();
    if trimmed_raw.starts_with("+++\n") || trimmed_raw.starts_with("+++\r\n") {
        report.blockers.push(ManuscriptPrecheckFinding {
            code: "metadata_leak".into(),
            message: "File starts with `+++` TOML claim frontmatter; strip internal card metadata before manuscript verification.".into(),
        });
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

    let mut labels: BTreeSet<String> = BTreeSet::new();
    let mut refs: Vec<(usize, String)> = Vec::new();
    let mut seen_blockers: BTreeSet<String> = BTreeSet::new();

    for (idx, line) in body.lines().enumerate() {
        let code_line = strip_tex_comment(line);
        let lno = idx + 1;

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

        for lbl in extract_braced_args(code_line, "\\label{") {
            labels.insert(lbl.to_string());
        }
        for cmd in ["\\ref{", "\\eqref{"] {
            for r in extract_braced_args(code_line, cmd) {
                refs.push((lno, r.to_string()));
            }
        }
    }

    if !labels.is_empty() {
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
    }

    report
}

/// Run deterministic manuscript prechecks plus a thread-aware check warning if the draft cites
/// any `kind = "dead_end"` card slug as a result.
pub fn run_manuscript_prechecks_in_thread(
    raw: &str,
    td: Option<&crate::workspace::ThreadData>,
) -> ManuscriptPrecheckReport {
    let mut report = run_manuscript_prechecks(raw);
    let Some(td) = td else {
        return report;
    };
    let dead_slugs: Vec<&str> = td
        .claims
        .iter()
        .filter(|(_, d)| d.frontmatter.kind == crate::model::CardKind::DeadEnd)
        .map(|(cid, _)| cid.as_str())
        .collect();
    if dead_slugs.is_empty() {
        return report;
    }
    let body = extract_document_body(raw);
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    for (idx, line) in body.lines().enumerate() {
        let code_line = strip_tex_comment(line);
        let lno = idx + 1;
        for slug in &dead_slugs {
            if seen.contains(slug) {
                continue;
            }
            if code_line.contains(slug) {
                seen.insert(slug);
                report.warnings.push(ManuscriptPrecheckFinding {
                    code: "dead_end_ref".into(),
                    message: format!(
                        "Line {lno}: references dead-end card `{slug}`; confirm this pruned approach is not cited as a proved result."
                    ),
                });
            }
        }
    }
    report
}

/// Build the standalone whole-manuscript seam verification prompt.
/// Intentionally receives NO claim cards, NO routes.toml, and NO `.evidence/` context:
/// the paper must stand on its own in reading order.
pub fn compose_manuscript_prompt(rel_path: &str, body: &str) -> String {
    format!(
        "You are an independent, adversarial mathematical referee performing a WHOLE-MANUSCRIPT SEAM AUDIT.\n\
         You are given ONLY the standalone manuscript `{rel_path}` with NO claim-card or repository side context.\n\
         Read the development sequentially from start to finish and judge whether the paper is self-contained and logically airtight AS WRITTEN.\n\n\
         Specifically hunt for SEAM BUGS introduced when stitching results into a paper:\n\
         1. Dropped or weakened hypotheses when restating or invoking earlier lemmas/theorems.\n\
         2. Unproved glue steps hidden behind \"it suffices to\", \"WLOG\", \"clearly\", \"by a similar argument\", or inline reductions.\n\
         3. Notation or normalization drift across sections (sign conventions, indexing, base rings, constants).\n\
         4. Forward references to unproved claims, undefined symbols, or missing edge/boundary cases.\n\
         5. External citations whose hypotheses are not checked before applying them.\n\n\
         Classify EVERY finding into one of two buckets:\n\
         - MUST_FIX: any logical error, false statement, dropped hypothesis, undefined notation, or gap that a strong graduate reader could NOT fill unaided. Any MUST_FIX blocks PASS.\n\
         - IGNORABLE: minor expository polish or routine algebra that a reader can fill unaided. Surfaced to the author, NEVER blocks PASS.\n\n\
         Do NOT rewrite the manuscript. Report bugs precisely with section/theorem/equation locations.\n\n\
         End your response with this EXACT fenced block:\n\
         ```autocrank-manuscript-verdict\n\
         VERDICT: PASS | NEEDS_REVISION | FAIL\n\
         MUST_FIX:\n\
         - none (or one bullet per blocking mathematical/seam issue with exact location)\n\
         IGNORABLE:\n\
         - none (or one bullet per minor expository note)\n\
         SUMMARY: <concise overall assessment>\n\
         ```\n\n\
         === STANDALONE MANUSCRIPT ({rel_path}) ===\n\
         {body}\n"
    )
}

fn is_none_like(s: &str) -> bool {
    let t = s
        .trim()
        .trim_start_matches(['-', '*', '•'])
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    t.is_empty()
        || matches!(
            t.as_str(),
            "none" | "n/a" | "na" | "nil" | "no" | "none found" | "none detected" | "0"
        )
}

fn extract_verdict_block(raw: &str) -> &str {
    let tag = "```autocrank-manuscript-verdict";
    if let Some(start) = raw.rfind(tag) {
        let after = &raw[start + tag.len()..];
        if let Some(end) = after.find("```") {
            return &after[..end];
        }
        return after;
    }
    raw
}

/// Parse the whole-manuscript referee verdict and enforce deterministic consistency:
/// any non-empty `MUST_FIX` item demotes `PASS` to `NEEDS_REVISION`.
pub fn parse_manuscript_verdict(raw: &str) -> Result<ParsedManuscriptVerdict> {
    let block = extract_verdict_block(raw);
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Section {
        None,
        MustFix,
        Ignorable,
        Summary,
    }
    let mut section = Section::None;
    let mut verdict: Option<ManuscriptVerdict> = None;
    let mut must_fix: Vec<String> = Vec::new();
    let mut ignorable: Vec<String> = Vec::new();
    let mut summary_lines: Vec<String> = Vec::new();

    for line in block.lines() {
        let t = line.trim();
        let upper = t.to_ascii_uppercase();
        if upper.starts_with("VERDICT:") {
            let val = t["VERDICT:".len()..]
                .trim()
                .trim_matches(|c: char| c == '*' || c == '`' || c == '_')
                .to_ascii_uppercase();
            verdict = if val.starts_with("PASS") {
                Some(ManuscriptVerdict::Pass)
            } else if val.starts_with("NEEDS_REVISION")
                || val.starts_with("NEEDS-REVISION")
                || val.starts_with("GAP")
            {
                Some(ManuscriptVerdict::NeedsRevision)
            } else if val.starts_with("FAIL") || val.starts_with("WRONG") {
                Some(ManuscriptVerdict::Fail)
            } else {
                None
            };
            section = Section::None;
            continue;
        }
        if upper.starts_with("MUST_FIX:") || upper.starts_with("MUST-FIX:") {
            let rest = t.split_once(':').map_or("", |x| x.1).trim();
            if !is_none_like(rest) {
                must_fix.push(rest.trim_start_matches(['-', '*', '•']).trim().to_string());
            }
            section = Section::MustFix;
            continue;
        }
        if upper.starts_with("IGNORABLE:") {
            let rest = t["IGNORABLE:".len()..].trim();
            if !is_none_like(rest) {
                ignorable.push(rest.trim_start_matches(['-', '*', '•']).trim().to_string());
            }
            section = Section::Ignorable;
            continue;
        }
        if upper.starts_with("SUMMARY:") {
            let rest = t["SUMMARY:".len()..].trim();
            if !rest.is_empty() {
                summary_lines.push(rest.to_string());
            }
            section = Section::Summary;
            continue;
        }

        match section {
            Section::MustFix => {
                if !is_none_like(t) {
                    must_fix.push(t.trim_start_matches(['-', '*', '•']).trim().to_string());
                }
            }
            Section::Ignorable => {
                if !is_none_like(t) {
                    ignorable.push(t.trim_start_matches(['-', '*', '•']).trim().to_string());
                }
            }
            Section::Summary => {
                if !t.is_empty() {
                    summary_lines.push(t.to_string());
                }
            }
            Section::None => {}
        }
    }

    let mut v = verdict.ok_or_else(|| {
        anyhow!(
            "could not parse `VERDICT: PASS | NEEDS_REVISION | FAIL` from manuscript referee output"
        )
    })?;
    let mut demoted_reason = None;
    if v == ManuscriptVerdict::Pass && !must_fix.is_empty() {
        v = ManuscriptVerdict::NeedsRevision;
        demoted_reason = Some(format!(
            "Deterministically demoted PASS to NEEDS_REVISION because MUST_FIX contains {} item(s).",
            must_fix.len()
        ));
    }

    let mut summary = if summary_lines.is_empty() {
        raw.trim().chars().take(1200).collect::<String>()
    } else {
        summary_lines.join("\n")
    };
    if let Some(ref reason) = demoted_reason {
        if !summary.is_empty() {
            summary.push('\n');
        }
        summary.push_str(reason);
    }

    Ok(ParsedManuscriptVerdict {
        verdict: v,
        must_fix,
        ignorable,
        summary,
        demoted_reason,
    })
}

pub fn manuscript_receipt_path(root: &Path, thread_slug: &str, rel_path: &str) -> PathBuf {
    let key = slugify(rel_path);
    root.join(".evidence")
        .join(thread_slug)
        .join(format!("manuscript-{key}.json"))
}

pub fn load_manuscript_receipt(
    root: &Path,
    thread_slug: &str,
    rel_path: &str,
) -> Option<ManuscriptVerifyReceipt> {
    let p = manuscript_receipt_path(root, thread_slug, rel_path);
    let txt = fs::read_to_string(p).ok()?;
    serde_json::from_str(&txt).ok()
}

pub fn save_manuscript_receipt(
    root: &Path,
    thread_slug: &str,
    rel_path: &str,
    receipt: &ManuscriptVerifyReceipt,
) -> Result<PathBuf> {
    let p = manuscript_receipt_path(root, thread_slug, rel_path);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&p, serde_json::to_string_pretty(receipt)?)?;
    Ok(p)
}

/// Run deterministic pre-checks and (if clear or skipped) the standalone whole-manuscript seam referee,
/// saving a content-hashed receipt under `.evidence/<thread>/manuscript-*.json`.
pub async fn verify_manuscript(
    ws: &Workspace,
    thread_slug: &str,
    rel_path: &str,
    driver_name: &str,
    model_override: Option<&str>,
    effort: EffortLevel,
    skip_prechecks: bool,
) -> Result<(
    ManuscriptPrecheckReport,
    ManuscriptVerifyReceipt,
    Option<DriverInvocation>,
)> {
    let td = ws
        .threads
        .get(thread_slug)
        .ok_or_else(|| anyhow!("unknown thread `{thread_slug}`"))?;
    let abs = safe_join(&td.dir, rel_path)?;
    if !abs.is_file() {
        bail!("manuscript file not found: {}", abs.display());
    }
    let raw = fs::read_to_string(&abs)
        .with_context(|| format!("failed reading manuscript {}", abs.display()))?;
    let file_hash = sha256_file(&abs).unwrap_or_default();
    let pre = run_manuscript_prechecks_in_thread(&raw, Some(td));

    if !skip_prechecks && pre.has_blockers() {
        let must_fix: Vec<String> = pre
            .blockers
            .iter()
            .map(|b| format!("[{}] {}", b.code, b.message))
            .collect();
        let receipt = ManuscriptVerifyReceipt {
            rel_path: rel_path.to_string(),
            file_hash,
            verdict: ManuscriptVerdict::NeedsRevision,
            reviewer: "precheck:manuscript".into(),
            must_fix,
            ignorable: pre
                .warnings
                .iter()
                .map(|w| format!("[{}] {}", w.code, w.message))
                .collect(),
            summary: "Deterministic manuscript pre-checks blocked LLM referee invocation.".into(),
            verified_at: Utc::now(),
        };
        save_manuscript_receipt(&ws.root, thread_slug, rel_path, &receipt)?;
        return Ok((pre, receipt, None));
    }

    let drivers = load_drivers(&ws.root)?;
    let cfg = drivers
        .drivers
        .get(driver_name)
        .ok_or_else(|| anyhow!("unknown driver `{driver_name}` in drivers.toml"))?;
    let body = extract_document_body(&raw);
    let prompt = compose_manuscript_prompt(rel_path, body);
    let invoke_opts = InvokeOptions {
        role: DriverRole::Referee,
        model: model_override.map(|s| s.to_string()),
        effort: Some(effort),
        no_session_persistence: true,
        cook_worker: true,
        system_prompt: Some(MANUSCRIPT_SYSTEM_PROMPT.into()),
    };
    let inv = invoke_driver_with_options(cfg, &prompt, &ws.root, &invoke_opts).await?;
    let parsed = parse_manuscript_verdict(&inv.text)?;
    let verdict_str = parsed.verdict.to_string();
    let ledger_entry = crate::ledger::build_ledger_entry(
        "manuscript_verify",
        "referee",
        thread_slug,
        Some(rel_path),
        Some(&file_hash),
        Some(&file_hash),
        driver_name,
        Some(effort.as_str()),
        &verdict_str,
        &inv,
    );
    crate::ledger::record_run_ledger_best_effort(&ws.root, &ledger_entry);

    let mut ignorable = parsed.ignorable;
    for w in &pre.warnings {
        ignorable.push(format!("[precheck:{}] {}", w.code, w.message));
    }

    let receipt = ManuscriptVerifyReceipt {
        rel_path: rel_path.to_string(),
        file_hash,
        verdict: parsed.verdict,
        reviewer: format!("manuscript:{driver_name}"),
        must_fix: parsed.must_fix,
        ignorable,
        summary: parsed.summary,
        verified_at: Utc::now(),
    };
    save_manuscript_receipt(&ws.root, thread_slug, rel_path, &receipt)?;
    Ok((pre, receipt, Some(inv)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manuscript_prechecks_catch_leaks_and_unresolved_refs_while_ignoring_comments() {
        let tex = r#"
\documentclass{article}
\begin{document}
% TODO inside a comment should be ignored
\section{Main Result}
\label{sec:main}
By Lemma~\ref{lem:missing} and the construction in Section~\ref{sec:main}, we obtain a bound for every prime $p \ge 5$ with normalized Laplacian eigenvalues bounded away from zero.
We still need to resolve [GAP: check boundary case p=3] and check claim_hash before submission.
\end{document}
"#;
        let pre = run_manuscript_prechecks(tex);
        assert!(pre.has_blockers());
        assert!(pre.blockers.iter().any(|b| b.code == "unfinished_marker"));
        assert!(pre.blockers.iter().any(|b| b.code == "metadata_leak"));
        assert!(!pre.blockers.iter().any(|b| b.message.contains("TODO")));
        assert!(
            pre.warnings
                .iter()
                .any(|w| w.code == "unresolved_ref" && w.message.contains("lem:missing"))
        );
    }

    #[test]
    fn manuscript_verdict_demotes_pass_with_must_fix_but_allows_ignorable() {
        let contradictory = r#"
```autocrank-manuscript-verdict
VERDICT: PASS
MUST_FIX:
- Theorem 2.1 drops the connectedness hypothesis required by Lemma 1.3.
IGNORABLE:
- Typo in eq (4).
SUMMARY: Looks good overall.
```
"#;
        let parsed = parse_manuscript_verdict(contradictory).unwrap();
        assert_eq!(parsed.verdict, ManuscriptVerdict::NeedsRevision);
        assert_eq!(parsed.must_fix.len(), 1);
        assert_eq!(parsed.ignorable.len(), 1);
        assert!(parsed.demoted_reason.is_some());

        let clean = r#"
```autocrank-manuscript-verdict
VERDICT: PASS
MUST_FIX:
- none
IGNORABLE:
- Could spell out the Cauchy-Schwarz step in Lemma 2.
SUMMARY: Self-contained and logically sound.
```
"#;
        let parsed2 = parse_manuscript_verdict(clean).unwrap();
        assert_eq!(parsed2.verdict, ManuscriptVerdict::Pass);
        assert!(parsed2.must_fix.is_empty());
        assert_eq!(parsed2.ignorable.len(), 1);
        assert!(parsed2.demoted_reason.is_none());
    }
}
