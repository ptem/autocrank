use crate::drivers::{
    DriverInvocation, DriverRole, InvokeOptions, invoke_driver_with_options, load_drivers,
};
use crate::merkle::sha256_bytes;
use crate::model::EffortLevel;
use crate::referee::{
    extract_last_fenced_verdict_block, parse_single_verdict_token, parse_verdict_field_header,
};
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
/// is not mis-parsed as mathematical prose; ignores `%`-commented markers and stops at the
/// first uncommented `\end{document}` (matching TeX semantics). Falls back to full content
/// for Typst or fragments.
pub fn extract_document_body(raw: &str) -> &str {
    let mut body_start: Option<usize> = None;
    let mut offset = 0usize;
    for raw_line in raw.split_inclusive('\n') {
        let code = strip_tex_comment(raw_line);
        if body_start.is_none() {
            if let Some(pos) = code.find("\\begin{document}") {
                let start = offset + pos + "\\begin{document}".len();
                if let Some(end_rel) =
                    code[pos + "\\begin{document}".len()..].find("\\end{document}")
                {
                    return &raw[start..start + end_rel];
                }
                body_start = Some(start);
            }
        } else if let Some(start) = body_start
            && let Some(pos) = code.find("\\end{document}")
        {
            return &raw[start..offset + pos];
        }
        offset += raw_line.len();
    }
    if let Some(start) = body_start {
        return &raw[start..];
    }
    raw
}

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
    let mut cur = s.trim();
    if let Some(rest) = cur
        .strip_prefix("- ")
        .or_else(|| cur.strip_prefix("* "))
        .or_else(|| cur.strip_prefix("• "))
    {
        cur = rest.trim();
    } else {
        cur = cur.trim_start_matches(['-', '•']).trim();
    }
    let t = cur
        .trim_matches(|c: char| {
            matches!(c, '*' | '_' | '`' | '(' | ')' | '[' | ']' | '.' | ',' | ';')
        })
        .trim()
        .to_ascii_lowercase();
    t.is_empty()
        || matches!(
            t.as_str(),
            "none" | "n/a" | "na" | "nil" | "no" | "none found" | "none detected" | "0"
        )
}

fn extract_verdict_block(raw: &str) -> &str {
    extract_last_fenced_verdict_block(raw, "autocrank-manuscript-verdict")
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
        let mut matched_header = false;
        if let Some((key, rest)) = parse_verdict_field_header(line) {
            match key.as_str() {
                "VERDICT" if !(section == Section::Summary && verdict.is_some()) => {
                    let tok = parse_single_verdict_token(rest).ok_or_else(|| {
                        anyhow!("invalid or hedged manuscript `VERDICT:` value `{rest}`")
                    })?;
                    let parsed_v = match tok.as_str() {
                        "PASS" => ManuscriptVerdict::Pass,
                        "NEEDS_REVISION" | "NEEDS-REVISION" | "GAP" => {
                            ManuscriptVerdict::NeedsRevision
                        }
                        "FAIL" | "WRONG" => ManuscriptVerdict::Fail,
                        _ => bail!("unrecognized manuscript `VERDICT:` value `{rest}`"),
                    };
                    if let Some(prev) = verdict
                        && prev != parsed_v
                    {
                        bail!("contradictory manuscript `VERDICT:` lines ({prev} vs {parsed_v})");
                    }
                    verdict = Some(parsed_v);
                    section = Section::None;
                    matched_header = true;
                }
                "MUST_FIX" => {
                    if !is_none_like(rest) {
                        must_fix.push(rest.trim_start_matches(['-', '*', '•']).trim().to_string());
                    }
                    section = Section::MustFix;
                    matched_header = true;
                }
                "IGNORABLE" => {
                    if !is_none_like(rest) {
                        ignorable.push(rest.trim_start_matches(['-', '*', '•']).trim().to_string());
                    }
                    section = Section::Ignorable;
                    matched_header = true;
                }
                "SUMMARY" => {
                    if !rest.is_empty() {
                        summary_lines.push(rest.to_string());
                    }
                    section = Section::Summary;
                    matched_header = true;
                }
                _ => {}
            }
        }
        if matched_header {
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
            Section::None => {
                if verdict == Some(ManuscriptVerdict::Pass)
                    && !t.is_empty()
                    && !t.starts_with("```")
                {
                    bail!(
                        "unrecognized content after `VERDICT: PASS` before a known section header: `{t}`"
                    );
                }
            }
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
    let norm = rel_path.trim_start_matches("./");
    let key = slugify(norm);
    let hash8 = &crate::merkle::sha256_bytes(norm.as_bytes())[..8];
    root.join(".evidence")
        .join("_manuscripts")
        .join(thread_slug)
        .join(format!("{key}-{hash8}.json"))
}

pub(crate) fn legacy_manuscript_receipt_path(
    root: &Path,
    thread_slug: &str,
    rel_path: &str,
) -> PathBuf {
    let norm = rel_path.trim_start_matches("./");
    let key = slugify(norm);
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
    if let Ok(txt) = fs::read_to_string(&p)
        && let Ok(rec) = serde_json::from_str::<ManuscriptVerifyReceipt>(&txt)
    {
        return Some(rec);
    }
    let legacy = legacy_manuscript_receipt_path(root, thread_slug, rel_path);
    let txt = fs::read_to_string(legacy).ok()?;
    let rec: ManuscriptVerifyReceipt = serde_json::from_str(&txt).ok()?;
    let norm_want = rel_path.trim_start_matches("./");
    let norm_have = rec.rel_path.trim_start_matches("./");
    (norm_have == norm_want).then_some(rec)
}

pub fn save_manuscript_receipt(
    root: &Path,
    thread_slug: &str,
    rel_path: &str,
    receipt: &ManuscriptVerifyReceipt,
) -> Result<PathBuf> {
    let p = manuscript_receipt_path(root, thread_slug, rel_path);
    let data = serde_json::to_string_pretty(receipt)? + "\n";
    crate::workspace::atomic_write_bytes(&p, data.as_bytes())?;
    Ok(p)
}

/// Run deterministic pre-checks and (if clear or skipped) the standalone whole-manuscript seam referee,
/// saving a content-hashed receipt under `.evidence/_manuscripts/<thread>/<slug>-<hash8>.json`.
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
    verify_manuscript_with_lock(
        ws,
        thread_slug,
        rel_path,
        driver_name,
        model_override,
        effort,
        skip_prechecks,
        None,
    )
    .await
}

/// Like `verify_manuscript`, acquiring `evidence_lock` ONLY around `save_manuscript_receipt`
/// so long LLM manuscript audits never block concurrent `.evidence/` writers.
#[expect(
    clippy::too_many_arguments,
    reason = "internal lock-aware wrapper around verify_manuscript"
)]
pub async fn verify_manuscript_with_lock(
    ws: &Workspace,
    thread_slug: &str,
    rel_path: &str,
    driver_name: &str,
    model_override: Option<&str>,
    effort: EffortLevel,
    skip_prechecks: bool,
    evidence_lock: Option<&tokio::sync::Mutex<()>>,
) -> Result<(
    ManuscriptPrecheckReport,
    ManuscriptVerifyReceipt,
    Option<DriverInvocation>,
)> {
    if crate::drivers::is_cook_worker_env() {
        bail!(
            "refusing to run `autocrank manuscript verify` inside an automated cook/swarm worker (`{}=1`): workers must not invoke nested manuscript referees or write `.evidence/`",
            crate::drivers::COOK_WORKER_ENV
        );
    }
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
    let file_hash = sha256_bytes(raw.as_bytes());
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
        let _ev_guard = match evidence_lock {
            Some(m) => Some(m.lock().await),
            None => None,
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
    let inv = tokio::time::timeout(
        std::time::Duration::from_secs(900),
        invoke_driver_with_options(cfg, &prompt, &ws.root, &invoke_opts),
    )
    .await
    .map_err(|_| anyhow!("manuscript referee `{driver_name}` timed out after 900s"))??;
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
    let _ev_guard = match evidence_lock {
        Some(m) => Some(m.lock().await),
        None => None,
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

    #[test]
    fn manuscript_verdict_hardening_handles_markdown_hedging_inner_fences_and_comments() {
        // 1. Markdown-styled MUST_FIX headers still demote PASS -> NEEDS_REVISION.
        for header in [
            "**MUST_FIX:**",
            "### MUST_FIX:",
            "- **MUST FIX**:",
            "**MUST-FIX**:",
        ] {
            let raw = format!(
                "```autocrank-manuscript-verdict\n**VERDICT:** PASS\n{header}\n- Missing compactness assumption.\n**IGNORABLE:** none\n**SUMMARY:** Styled.\n```"
            );
            let parsed = parse_manuscript_verdict(&raw).unwrap();
            assert_eq!(
                parsed.verdict,
                ManuscriptVerdict::NeedsRevision,
                "expected demotion for header {header}"
            );
            assert_eq!(parsed.must_fix, vec!["Missing compactness assumption."]);
        }

        // 2. Styled `- **none**` and `(none)` are recognized as empty and NOT false-demoted.
        let clean_styled = "```autocrank-manuscript-verdict\nVERDICT: **PASS**\nMUST_FIX:\n- **none**\nIGNORABLE:\n- (none)\nSUMMARY: Clean styled none.\n```";
        let parsed_clean = parse_manuscript_verdict(clean_styled).unwrap();
        assert_eq!(parsed_clean.verdict, ManuscriptVerdict::Pass);
        assert!(parsed_clean.must_fix.is_empty());
        assert!(parsed_clean.ignorable.is_empty());

        // 3. Hedged / prefix-spoofed verdicts and unrecognized post-PASS headers fail closed.
        for bad in [
            "```autocrank-manuscript-verdict\nVERDICT: PASS_WITH_REVISIONS\nMUST_FIX: none\nSUMMARY: Bad.\n```",
            "```autocrank-manuscript-verdict\nVERDICT: PASS | NEEDS_REVISION | FAIL\nMUST_FIX: none\nSUMMARY: Echo.\n```",
            "```autocrank-manuscript-verdict\nVERDICT: PASS (minor fixes)\nMUST_FIX: none\nSUMMARY: Hedged.\n```",
            "```autocrank-manuscript-verdict\nVERDICT: PASS\nCRITICAL_ISSUES:\n- Unrecognized section.\nSUMMARY: Sneaky.\n```",
        ] {
            assert!(
                parse_manuscript_verdict(bad).is_err(),
                "expected parse error for: {bad}"
            );
        }

        // 4. Inner fenced LaTeX snippet inside MUST_FIX and 4-backtick outer fence do not truncate.
        let nested = "````autocrank-manuscript-verdict\nVERDICT: PASS\nMUST_FIX:\nFix equation:\n```tex\n\\alpha + \\beta = 0\n```\nIGNORABLE: none\nSUMMARY: Nested snippet preserved.\n````";
        let parsed_nested = parse_manuscript_verdict(nested).unwrap();
        assert_eq!(parsed_nested.verdict, ManuscriptVerdict::NeedsRevision);
        assert!(parsed_nested.summary.contains("Nested snippet preserved."));

        // 5. Wrapped `Verdict: PASS` inside SUMMARY does not overwrite FAIL.
        let sum_override = "```autocrank-manuscript-verdict\nVERDICT: FAIL\nMUST_FIX:\n- Counterexample in Prop 3.\nIGNORABLE: none\nSUMMARY: Earlier draft claimed\nVerdict: PASS, which is refuted.\n```";
        let parsed_sum = parse_manuscript_verdict(sum_override).unwrap();
        assert_eq!(parsed_sum.verdict, ManuscriptVerdict::Fail);

        // 6. extract_document_body ignores `%`-commented markers and post-\end{document} scratch notes.
        let tex = "% \\begin{document}\n\\documentclass{article}\n\\begin{document}\nReal theorem body. \\\\\\% \\end{document}\n\\end{document}\nScratch TODO notes after end.\n\\end{document}\n";
        let body = extract_document_body(tex);
        assert!(body.contains("Real theorem body."));
        assert!(!body.contains("\\documentclass"));
        assert!(!body.contains("Scratch TODO notes"));
    }

    #[test]
    fn manuscript_receipts_use_collision_free_namespace_with_legacy_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        let make_rec = |rel: &str, hash: &str| ManuscriptVerifyReceipt {
            rel_path: rel.into(),
            file_hash: hash.into(),
            verdict: ManuscriptVerdict::Pass,
            reviewer: "blind-ref".into(),
            must_fix: Vec::new(),
            ignorable: Vec::new(),
            summary: format!("Verified {rel}"),
            verified_at: Utc::now(),
        };

        // 1. Paths with colliding `slugify` outputs write distinct hashed files under `.evidence/_manuscripts/`.
        let p_under = manuscript_receipt_path(root, "main", "notes/paper_v1.tex");
        let p_dash = manuscript_receipt_path(root, "main", "notes/paper-v1.tex");
        assert_ne!(p_under, p_dash);
        assert!(p_under.starts_with(root.join(".evidence/_manuscripts/main")));
        assert!(p_dash.starts_with(root.join(".evidence/_manuscripts/main")));

        save_manuscript_receipt(
            root,
            "main",
            "notes/paper_v1.tex",
            &make_rec("notes/paper_v1.tex", "h1"),
        )
        .unwrap();
        save_manuscript_receipt(
            root,
            "main",
            "notes/paper-v1.tex",
            &make_rec("notes/paper-v1.tex", "h2"),
        )
        .unwrap();
        assert_eq!(
            load_manuscript_receipt(root, "main", "notes/paper_v1.tex")
                .unwrap()
                .file_hash,
            "h1"
        );
        assert_eq!(
            load_manuscript_receipt(root, "main", "notes/paper-v1.tex")
                .unwrap()
                .file_hash,
            "h2"
        );

        // 2. Legacy `.evidence/<thread>/manuscript-<slug>.json` reads back only for exact `rel_path`.
        let legacy_path = legacy_manuscript_receipt_path(root, "main", "notes/old_draft.tex");
        let legacy_rec = make_rec("notes/old_draft.tex", "legacy-h");
        fs::create_dir_all(legacy_path.parent().unwrap()).unwrap();
        fs::write(
            &legacy_path,
            serde_json::to_string_pretty(&legacy_rec).unwrap() + "\n",
        )
        .unwrap();
        assert_eq!(
            load_manuscript_receipt(root, "main", "notes/old_draft.tex")
                .unwrap()
                .file_hash,
            "legacy-h"
        );
        // Same slugify key but different `rel_path` must NOT read the legacy receipt.
        assert!(load_manuscript_receipt(root, "main", "notes/old-draft.tex").is_none());

        // 3. Re-saving to the new namespace takes precedence over the legacy file.
        save_manuscript_receipt(
            root,
            "main",
            "notes/old_draft.tex",
            &make_rec("notes/old_draft.tex", "new-h"),
        )
        .unwrap();
        assert_eq!(
            load_manuscript_receipt(root, "main", "notes/old_draft.tex")
                .unwrap()
                .file_hash,
            "new-h"
        );
    }
}
