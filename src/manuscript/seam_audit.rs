use super::{
    WORKSPACE_MANUSCRIPT_NAMESPACE, evaluate_all_slot_audits, extract_document_body,
    inspect_manuscript, load_manuscript_slot_receipts, run_manuscript_prechecks_with_slot_evals,
    strip_autocrank_fence_comments,
};
use crate::drivers::{DriverInvocation, load_drivers};
use crate::merkle::sha256_bytes;
use crate::model::EffortLevel;
pub use crate::model::{ManuscriptVerdict, ManuscriptVerifyReceipt};
use crate::referee::{
    extract_last_fenced_verdict_block, parse_single_verdict_token, parse_verdict_field_header,
};
use crate::workspace::{Workspace, safe_join, slugify};
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// System prompt for standalone blind manuscript audits (replaces `REFEREE_SYSTEM_PROMPT`
/// so manuscript reviewers emit `autocrank-manuscript-verdict`, never card `autocrank-verdict`).
pub const MANUSCRIPT_SYSTEM_PROMPT: &str = "You are an independent, adversarial mathematics manuscript referee. Audit the standalone manuscript strictly from what is written; do not assume missing definitions, omitted hypotheses, or unverified citations. Emit a single ```autocrank-manuscript-verdict``` fenced block with VERDICT: PASS | NEEDS_REVISION | FAIL, MUST_FIX, IGNORABLE, and SUMMARY.";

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
    /// Configured whole-manuscript Seam Audit character cap (`None` = unlimited).
    pub char_budget: Option<usize>,
}

impl ManuscriptPrecheckReport {
    pub fn has_blockers(&self) -> bool {
        !self.blockers.is_empty()
    }

    pub fn is_over_seam_budget(&self) -> bool {
        self.char_budget.is_some_and(|cap| self.body_chars > cap)
    }

    pub fn seam_budget_blocker(&self) -> Option<ManuscriptPrecheckFinding> {
        let cap = self.char_budget?;
        (self.body_chars > cap).then(|| ManuscriptPrecheckFinding {
            code: "oversized_manuscript".into(),
            message: format!(
                "Manuscript body is {} chars, exceeding the {}-char whole-manuscript Seam Audit cap. Raise or disable it (0 = unlimited) in Settings -> Drivers & Sync, project.toml, or AUTOCRANK_MANUSCRIPT_CHAR_CAP, or split into smaller parts.",
                crate::settings::format_int_commas(self.body_chars),
                crate::settings::format_int_commas(cap),
            ),
        })
    }

    pub fn seam_audit_blockers(&self) -> Vec<ManuscriptPrecheckFinding> {
        let mut out = self.blockers.clone();
        if let Some(b) = self.seam_budget_blocker() {
            out.push(b);
        }
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedManuscriptVerdict {
    pub verdict: ManuscriptVerdict,
    pub must_fix: Vec<String>,
    pub ignorable: Vec<String>,
    pub summary: String,
    pub demoted_reason: Option<String>,
}

/// Resolve the whole-manuscript Seam Audit character cap (`None` = unlimited).
/// Precedence: `AUTOCRANK_MANUSCRIPT_CHAR_CAP` env > `.autocrank/local.toml` >
/// `~/.config/autocrank/settings.toml` > `project.toml` > `DEFAULT_MANUSCRIPT_CHAR_CAP` (700k).
pub fn manuscript_char_budget_for_workspace(ws: Option<&Workspace>) -> Option<usize> {
    if let crate::settings::EnvCharCapState::Active(cap) =
        crate::settings::inspect_env_manuscript_char_cap()
    {
        return cap;
    }
    if let Some(ws) = ws {
        return crate::settings::load_effective_settings(ws).manuscript_char_cap;
    }
    Some(crate::settings::DEFAULT_MANUSCRIPT_CHAR_CAP)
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
    crate::model::is_none_like(s)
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
    if thread_slug == WORKSPACE_MANUSCRIPT_NAMESPACE {
        return None;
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

pub struct VerifyManuscriptOptions<'a> {
    pub driver_name: &'a str,
    pub model_override: Option<&'a str>,
    pub effort: EffortLevel,
    pub skip_prechecks: bool,
    pub evidence_lock: Option<&'a tokio::sync::Mutex<()>>,
    pub log_tx: Option<&'a tokio::sync::broadcast::Sender<String>>,
    pub cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
}

/// Run deterministic pre-checks and (if clear or skipped) the standalone whole-manuscript seam referee,
/// saving a content-hashed receipt under `.evidence/_manuscripts/<thread>/<slug>-<hash8>.json`.
/// Acquires `evidence_lock` only around `save_manuscript_receipt`, streams live driver lines into
/// `log_tx`, and honors `cancel_rx` immediately.
pub async fn verify_manuscript_with_options(
    ws: &Workspace,
    thread_slug: &str,
    rel_path: &str,
    opts: VerifyManuscriptOptions<'_>,
) -> Result<(
    ManuscriptPrecheckReport,
    ManuscriptVerifyReceipt,
    Option<DriverInvocation>,
)> {
    let VerifyManuscriptOptions {
        driver_name,
        model_override,
        effort,
        skip_prechecks,
        evidence_lock,
        log_tx,
        cancel_rx,
    } = opts;
    if crate::drivers::is_cook_worker_env() {
        bail!(
            "refusing to run `autocrank manuscript verify` inside an automated cook/swarm worker (`{}=1`): workers must not invoke nested manuscript referees or write `.evidence/`",
            crate::drivers::COOK_WORKER_ENV
        );
    }
    if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
        bail!("manuscript seam audit cancelled");
    }
    let (td_opt, abs) = if thread_slug == WORKSPACE_MANUSCRIPT_NAMESPACE {
        (None, safe_join(&ws.root, rel_path)?)
    } else {
        let td = ws
            .threads
            .get(thread_slug)
            .ok_or_else(|| anyhow!("unknown thread `{thread_slug}`"))?;
        (Some(td), safe_join(&td.dir, rel_path)?)
    };
    if !abs.is_file() {
        bail!("manuscript file not found: {}", abs.display());
    }
    let raw = fs::read_to_string(&abs)
        .with_context(|| format!("failed reading manuscript {}", abs.display()))?;
    let file_hash = sha256_bytes(raw.as_bytes());
    let (ms_insp, ms_slot_evals) = if thread_slug == WORKSPACE_MANUSCRIPT_NAMESPACE
        && let Some((slug, _)) = rel_path
            .strip_prefix("manuscripts/")
            .and_then(|rest| rest.split_once('/'))
    {
        let ws_eval = crate::merkle::evaluate_workspace(ws);
        let insp = inspect_manuscript(ws, &ws_eval, slug)
            .with_context(|| format!("inspect workspace manuscript `{slug}`"))?;
        let receipts = load_manuscript_slot_receipts(&ws.root, slug);
        let evals = evaluate_all_slot_audits(ws, &ws_eval, &insp, &receipts);
        (Some(insp), Some(evals))
    } else {
        (None, None)
    };
    let pre = run_manuscript_prechecks_with_slot_evals(
        &raw,
        rel_path,
        Some(ws),
        td_opt,
        ms_insp.as_ref(),
        ms_slot_evals.as_ref(),
    );

    let verify_blockers = pre.seam_audit_blockers();
    if !skip_prechecks && !verify_blockers.is_empty() {
        let must_fix: Vec<String> = verify_blockers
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
            extra: BTreeMap::new(),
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
    let is_typst = rel_path.to_ascii_lowercase().ends_with(".typ");
    let raw_body = if is_typst {
        raw.as_str()
    } else {
        extract_document_body(&raw)
    };
    let clean_body = strip_autocrank_fence_comments(raw_body, is_typst);
    let prompt = compose_manuscript_prompt(rel_path, &clean_body);
    let inv = crate::referee::invoke_blind_referee_once(crate::referee::BlindAuditInvokeParams {
        driver_name,
        driver: cfg,
        prompt: &prompt,
        system_prompt: MANUSCRIPT_SYSTEM_PROMPT,
        cwd: &ws.root,
        model: model_override.map(|s| s.to_string()),
        effort,
        step_timeout: Some(std::time::Duration::from_secs(900)),
        timeout_label: "manuscript",
        log_tx,
        cancel_rx,
    })
    .await?
    .ok_or_else(|| anyhow!("manuscript referee `{driver_name}` cancelled"))?;
    let parsed = match parse_manuscript_verdict(&inv.text) {
        Ok(p) => p,
        Err(e) => {
            let err_entry = crate::ledger::build_ledger_entry(
                crate::ledger::LedgerEntryInput {
                    task_type: "manuscript_verify",
                    role: "referee",
                    thread: thread_slug,
                    card: Some(rel_path),
                    claim_hash_before: Some(&file_hash),
                    claim_hash_after: Some(&file_hash),
                    driver: driver_name,
                    effort: Some(effort.as_str()),
                    raw_outcome: "PARSE_ERROR",
                },
                &inv,
            );
            crate::ledger::record_run_ledger_best_effort(&ws.root, &err_entry);
            return Err(e);
        }
    };
    let verdict_str = parsed.verdict.to_string();
    let ledger_entry = crate::ledger::build_ledger_entry(
        crate::ledger::LedgerEntryInput {
            task_type: "manuscript_verify",
            role: "referee",
            thread: thread_slug,
            card: Some(rel_path),
            claim_hash_before: Some(&file_hash),
            claim_hash_after: Some(&file_hash),
            driver: driver_name,
            effort: Some(effort.as_str()),
            raw_outcome: &verdict_str,
        },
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
        extra: BTreeMap::new(),
    };
    let _ev_guard = match evidence_lock {
        Some(m) => Some(m.lock().await),
        None => None,
    };
    save_manuscript_receipt(&ws.root, thread_slug, rel_path, &receipt)?;
    Ok((pre, receipt, Some(inv)))
}
