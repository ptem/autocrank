use crate::drivers::{
    DriverConfig, DriverRole, InvokeOptions, infer_model_family,
    invoke_driver_with_options_streaming, is_driver_runnable, load_drivers,
};
use crate::merkle::{
    CardKey, WorkspaceEvaluation, check_card_cookable, collect_upstream_cone,
    compute_card_statement_hash, compute_next_frontier_for, current_check_file_hashes,
    evaluate_workspace, parse_card_ref, sha256_bytes,
};
use crate::model::*;
use crate::referee::{
    PreparedRefereePass, PromptRole, RefereeExecOptions, RefereeExecResult, RefereePrep,
    append_cook_worker_instructions, compose_prompt, execute_prepared_referee_pass,
    prepare_referee_pass_with_diff_base,
};
use crate::runners::run_bound_check;
use crate::workspace::{ThreadData, Workspace};
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::process::Command;
use tokio::sync::{broadcast, watch};
use tokio::time::{Duration, timeout};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CookPhase {
    Falsifying,
    Developing,
    Checking,
    Refereeing,
    Passed,
    Gap,
    Abstained,
    Falsified,
    Stopped,
}

#[derive(Debug, Clone)]
pub struct CookOutcome {
    pub branch: String,
    pub worktree: PathBuf,
    pub base_sha: String,
    pub final_phase: CookPhase,
    pub steps_run: usize,
    pub summary: String,
}

/// Summary of security-sensitive drift between a worktree's `base_sha` and its final `HEAD`.
#[derive(Debug, Clone, Default)]
pub struct CardDriftReport {
    pub reasons: Vec<String>,
    pub diff: Option<String>,
}

const MAX_REVIEW_DIFF_BYTES: usize = 8_192;

fn check_spec_security_tuple(
    c: &CheckSpec,
) -> (
    &str,
    &str,
    &str,
    Option<&str>,
    Option<&str>,
    Option<&str>,
    bool,
) {
    (
        c.id.as_str(),
        c.kind.label(),
        c.path.as_str(),
        c.runner.as_deref(),
        c.target.as_deref(),
        c.module.as_deref(),
        c.fresh_checker,
    )
}

/// Canonical digest covering a card's declared `[[checks]]` specs and their current file bytes.
fn card_check_state_digest(thread: &ThreadData, claim: &ClaimDoc) -> String {
    let file_hashes = current_check_file_hashes(thread, claim);
    let mut specs: Vec<&CheckSpec> = claim.frontmatter.checks.iter().collect();
    specs.sort_by(|a, b| a.id.cmp(&b.id).then_with(|| a.path.cmp(&b.path)));
    let mut buf = String::new();
    for c in specs {
        buf.push_str(&format!(
            "SPEC|{}|{}|{}|{}|{}|{}|{}|{}\n",
            c.id,
            c.kind.label(),
            c.path,
            c.runner.as_deref().unwrap_or(""),
            c.target.as_deref().unwrap_or(""),
            c.module.as_deref().unwrap_or(""),
            c.fresh_checker,
            file_hashes.get(&c.id).map(String::as_str).unwrap_or("")
        ));
    }
    sha256_bytes(buf.as_bytes())
}

fn is_code_helper_path(rel: &str) -> bool {
    matches!(
        Path::new(rel)
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .as_deref(),
        Some("py" | "lean" | "sage" | "gp" | "sh" | "bash")
    )
}

/// Inspect a worktree branch (`base_sha..HEAD`) for security-sensitive drift that must pause
/// automated landing for explicit human review (`SwarmCardPhase::ReviewRequired`).
pub async fn detect_card_integrity_drift(
    wt_dir: &Path,
    base_sha: &str,
    thread: &str,
    claim: &str,
) -> Result<CardDriftReport> {
    detect_card_integrity_drift_between(wt_dir, base_sha, "HEAD", thread, claim).await
}

/// Inspect a git range (`base_ref..target_ref`) inside `repo_dir` for security-sensitive drift on
/// `(thread, claim)` without requiring a checked-out worktree.
#[expect(
    clippy::too_many_lines,
    reason = "legacy monolith; split incrementally"
)]
pub async fn detect_card_integrity_drift_between(
    repo_dir: &Path,
    base_ref: &str,
    target_ref: &str,
    thread: &str,
    claim: &str,
) -> Result<CardDriftReport> {
    let mut reasons = Vec::new();
    let card_rel = format!("threads/{thread}/cards/{claim}.md");
    let old_card_raw = run_git_raw_stdout(repo_dir, &["show", &format!("{base_ref}:{card_rel}")])
        .await
        .ok();
    let now_card_raw = run_git_raw_stdout(repo_dir, &["show", &format!("{target_ref}:{card_rel}")])
        .await
        .ok();

    let mut had_preexisting_checks = false;
    match (old_card_raw.as_deref(), now_card_raw.as_deref()) {
        (Some(_), None) => {
            reasons.push(format!("Pre-existing card `{thread}/{claim}` was deleted"));
        }
        (Some(old_raw), Some(now_raw)) => {
            match (
                crate::workspace::split_frontmatter(old_raw),
                crate::workspace::split_frontmatter(now_raw),
            ) {
                (Ok((old_fm, old_body)), Ok((now_fm, now_body))) => {
                    had_preexisting_checks = !old_fm.checks.is_empty();
                    let (old_stmt, _, _) = crate::workspace::split_body_sections(&old_body);
                    let (now_stmt, _, _) = crate::workspace::split_body_sections(&now_body);
                    if compute_card_statement_hash(old_fm.kind, &old_stmt)
                        != compute_card_statement_hash(now_fm.kind, &now_stmt)
                    {
                        reasons.push("Statement text or card kind changed".into());
                    }
                    if old_fm.lifecycle != now_fm.lifecycle {
                        reasons.push(format!(
                            "Card lifecycle changed (`{}` -> `{}`)",
                            old_fm.lifecycle, now_fm.lifecycle
                        ));
                    }
                    if old_fm.priority != now_fm.priority {
                        reasons.push(format!(
                            "Card priority changed (`{}` -> `{}`)",
                            old_fm.priority, now_fm.priority
                        ));
                    }
                    if old_fm.conventions != now_fm.conventions {
                        reasons.push("Linked card conventions changed".into());
                    }
                    if old_fm.sources != now_fm.sources {
                        reasons.push("Cited card sources/excerpts changed".into());
                    }
                    if old_fm.audited_excerpt != now_fm.audited_excerpt {
                        reasons.push("Audited excerpt provenance target changed".into());
                    }
                    if old_fm.deps != now_fm.deps {
                        reasons.push("Card upstream dependencies changed".into());
                    }
                    if old_fm.proof_file != now_fm.proof_file {
                        reasons.push("Declared `proof_file` changed".into());
                    }
                    if old_fm.lean_file.is_some() && old_fm.lean_file != now_fm.lean_file {
                        reasons.push("Pre-existing `lean_file` binding changed".into());
                    }
                    if !old_fm.lean_decls.is_empty() && old_fm.lean_decls != now_fm.lean_decls {
                        reasons.push("Pre-existing `lean_decls` ownership changed".into());
                    }
                    let now_checks: BTreeMap<&str, &CheckSpec> =
                        now_fm.checks.iter().map(|c| (c.id.as_str(), c)).collect();
                    for old_chk in &old_fm.checks {
                        match now_checks.get(old_chk.id.as_str()) {
                            None => reasons
                                .push(format!("Pre-existing check `{}` was removed", old_chk.id)),
                            Some(now_chk)
                                if check_spec_security_tuple(old_chk)
                                    != check_spec_security_tuple(now_chk) =>
                            {
                                reasons.push(format!(
                                    "Pre-existing check `{}` spec was modified",
                                    old_chk.id
                                ));
                            }
                            Some(_) => {}
                        }
                    }
                }
                _ => {
                    reasons.push(format!("Card `{card_rel}` frontmatter changed unparseably"));
                }
            }
        }
        _ => {}
    }

    // Check root & thread conventions.toml for mutations, deletions, or shadowing of pre-existing keys
    let old_root_conv: Option<ConventionsFile> =
        run_git_raw_stdout(repo_dir, &["show", &format!("{base_ref}:conventions.toml")])
            .await
            .ok()
            .and_then(|s| toml::from_str(&s).ok());
    let now_root_conv: Option<ConventionsFile> = run_git_raw_stdout(
        repo_dir,
        &["show", &format!("{target_ref}:conventions.toml")],
    )
    .await
    .ok()
    .and_then(|s| toml::from_str(&s).ok());
    if let Some(ref old_rc) = old_root_conv {
        match now_root_conv.as_ref() {
            None => {
                reasons.push("Root `conventions.toml` was removed or became unparseable".into())
            }
            Some(now_rc) => {
                for (k, old_v) in &old_rc.symbols {
                    match now_rc.symbols.get(k) {
                        None => reasons.push(format!(
                            "Shared convention `{k}` was deleted from conventions.toml"
                        )),
                        Some(now_v)
                            if (
                                old_v.symbol.trim(),
                                old_v.definition.trim(),
                                old_v.source_notation.as_deref().map(str::trim),
                            ) != (
                                now_v.symbol.trim(),
                                now_v.definition.trim(),
                                now_v.source_notation.as_deref().map(str::trim),
                            ) =>
                        {
                            reasons.push(format!(
                                "Shared convention `{k}` was modified in conventions.toml"
                            ));
                        }
                        Some(_) => {}
                    }
                }
            }
        }
    }

    let thread_conv_rel = format!("threads/{thread}/conventions.toml");
    let old_thread_conv: Option<ConventionsFile> = run_git_raw_stdout(
        repo_dir,
        &["show", &format!("{base_ref}:{thread_conv_rel}")],
    )
    .await
    .ok()
    .and_then(|s| toml::from_str(&s).ok());
    let now_thread_conv: Option<ConventionsFile> = run_git_raw_stdout(
        repo_dir,
        &["show", &format!("{target_ref}:{thread_conv_rel}")],
    )
    .await
    .ok()
    .and_then(|s| toml::from_str(&s).ok());
    if let Some(ref old_tc) = old_thread_conv {
        match now_thread_conv.as_ref() {
            None => reasons.push(format!(
                "`{thread_conv_rel}` was removed or became unparseable"
            )),
            Some(now_tc) => {
                for (k, old_v) in &old_tc.symbols {
                    match now_tc.symbols.get(k) {
                        None => reasons.push(format!(
                            "Thread convention `{k}` was deleted from `{thread_conv_rel}`"
                        )),
                        Some(now_v)
                            if (
                                old_v.symbol.trim(),
                                old_v.definition.trim(),
                                old_v.source_notation.as_deref().map(str::trim),
                            ) != (
                                now_v.symbol.trim(),
                                now_v.definition.trim(),
                                now_v.source_notation.as_deref().map(str::trim),
                            ) =>
                        {
                            reasons.push(format!(
                                "Thread convention `{k}` was modified in `{thread_conv_rel}`"
                            ));
                        }
                        Some(_) => {}
                    }
                }
            }
        }
    }
    if let (Some(old_rc), Some(now_tc)) = (old_root_conv.as_ref(), now_thread_conv.as_ref()) {
        for k in now_tc.symbols.keys() {
            let existed_in_thread = old_thread_conv
                .as_ref()
                .is_some_and(|otc| otc.symbols.contains_key(k));
            if !existed_in_thread && old_rc.symbols.contains_key(k) {
                reasons.push(format!(
                    "Thread convention `{k}` added in `{thread_conv_rel}` shadows shared root convention"
                ));
            }
        }
    }

    // Inspect git name-status diff across base_ref..target_ref for source/excerpt/check/helper drift
    let checks_prefix = format!("threads/{thread}/checks/");
    let formal_prefix = format!("threads/{thread}/formal/");
    let thread_sources_rel = format!("threads/{thread}/sources.toml");
    let mut diff_paths: Vec<String> = Vec::new();
    let mut touched_library_excerpts = false;
    let mut touched_library_index = false;
    let mut touched_library_transcripts = false;
    let mut touched_thread_sources = false;

    if let Ok(ns_out) = run_git_raw_stdout(
        repo_dir,
        &[
            "diff",
            "--name-status",
            &format!("{base_ref}..{target_ref}"),
        ],
    )
    .await
    {
        for line in ns_out.lines() {
            let mut cols = line.split('\t');
            let Some(status) = cols.next() else {
                continue;
            };
            let Some(path1) = cols.next() else {
                continue;
            };
            let path2 = cols.next();
            let primary = path2.unwrap_or(path1);
            if !primary.starts_with(".evidence/") {
                diff_paths.push(primary.to_string());
                if path2.is_some() && !path1.starts_with(".evidence/") {
                    diff_paths.push(path1.to_string());
                }
            }
            if primary.starts_with("library/excerpts/") || path1.starts_with("library/excerpts/") {
                touched_library_excerpts = true;
            }
            if primary == "library/index.toml" || path1 == "library/index.toml" {
                touched_library_index = true;
            }
            if primary.starts_with("library/transcripts/")
                || path1.starts_with("library/transcripts/")
            {
                touched_library_transcripts = true;
            }
            if primary == thread_sources_rel || path1 == thread_sources_rel {
                touched_thread_sources = true;
            }
            let in_checks_or_formal =
                |p: &str| p.starts_with(&checks_prefix) || p.starts_with(&formal_prefix);
            let is_lean_cfg = |p: &str| {
                matches!(p, "lakefile.toml" | "lakefile.lean" | "lean-toolchain")
                    || p == format!("threads/{thread}/lakefile.toml")
                    || p == format!("threads/{thread}/lakefile.lean")
                    || p == format!("threads/{thread}/lean-toolchain")
            };
            let is_added = status.starts_with('A');
            if is_lean_cfg(path1) || is_lean_cfg(primary) {
                reasons.push(format!("Lean/Lake configuration `{primary}` was modified"));
            }
            if in_checks_or_formal(path1) || in_checks_or_formal(primary) {
                if !is_added {
                    reasons.push(format!(
                        "Pre-existing check/formal file `{path1}` was modified or removed"
                    ));
                } else if had_preexisting_checks && is_code_helper_path(primary) {
                    reasons.push(format!(
                        "New helper/script `{primary}` was added alongside pre-existing checks"
                    ));
                }
            } else if !is_added
                && (Path::new(path1)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("lean"))
                    || Path::new(primary)
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("lean")))
            {
                reasons.push(format!(
                    "Pre-existing shared Lean file `{path1}` was modified or removed"
                ));
            }
        }
    }

    if touched_library_excerpts {
        reasons.push("Branch modified or added files under `library/excerpts/`".into());
    }
    if touched_library_index {
        reasons.push("Branch modified `library/index.toml`".into());
    }
    if touched_library_transcripts {
        reasons.push("Branch modified or added files under `library/transcripts/`".into());
    }
    if touched_thread_sources {
        reasons.push(format!("Branch modified `{thread_sources_rel}`"));
    }

    // Shared `proof_file` sibling drift: if any modified file under `threads/{thread}/` is also
    // referenced as a `proof_file` by another card in `{thread}`, verify that sibling's resolved
    // fragment/file Merkle token did not change or break.
    let thread_prefix = format!("threads/{thread}/");
    let modified_in_thread: std::collections::BTreeSet<String> = diff_paths
        .iter()
        .filter(|p| p.starts_with(&thread_prefix))
        .cloned()
        .collect();
    if !modified_in_thread.is_empty()
        && let Ok(tree_out) = run_git_raw_stdout(
            repo_dir,
            &[
                "ls-tree",
                "--name-only",
                &format!("{base_ref}:threads/{thread}/cards"),
            ],
        )
        .await
    {
        for fname in tree_out.lines() {
            let Some(other_slug) = fname.strip_suffix(".md") else {
                continue;
            };
            if other_slug == claim {
                continue;
            }
            let other_rel = format!("threads/{thread}/cards/{fname}");
            let Ok(other_raw) =
                run_git_raw_stdout(repo_dir, &["show", &format!("{base_ref}:{other_rel}")]).await
            else {
                continue;
            };
            let Ok((other_fm, _)) = crate::workspace::split_frontmatter(&other_raw) else {
                continue;
            };
            let Some(ref sib_pf) = other_fm.proof_file else {
                continue;
            };
            let Ok(sib_ref) = crate::proof_file::split_proof_file_ref_checked(None, sib_pf) else {
                continue;
            };
            let pf_repo_rel = format!(
                "threads/{thread}/{}",
                sib_ref.path_str.trim_start_matches("./")
            );
            if !modified_in_thread.contains(&pf_repo_rel) {
                continue;
            }
            let old_blob =
                run_git_raw_stdout(repo_dir, &["show", &format!("{base_ref}:{pf_repo_rel}")])
                    .await
                    .ok();
            let now_blob =
                run_git_raw_stdout(repo_dir, &["show", &format!("{target_ref}:{pf_repo_rel}")])
                    .await
                    .ok();
            let token_of = |blob: Option<&str>| -> String {
                let Some(text) = blob else {
                    return "MISSING_FILE".to_string();
                };
                match crate::proof_file::resolve_proof_file_from_text(
                    &sib_ref.path_str,
                    PathBuf::from(&pf_repo_rel),
                    text,
                    sib_ref.fragment.as_deref(),
                    None,
                ) {
                    Ok(res) => res.merkle_hash_token(),
                    Err(e) => e.merkle_sentinel().to_string(),
                }
            };
            if token_of(old_blob.as_deref()) != token_of(now_blob.as_deref()) {
                reasons.push(format!(
                    "Shared proof_file edit modified or broke sibling card `{thread}/{other_slug}` (`{sib_pf}`)"
                ));
            }
        }
    }

    if reasons.is_empty() {
        return Ok(CardDriftReport::default());
    }

    diff_paths.sort();
    diff_paths.dedup();
    let diff = if !diff_paths.is_empty() {
        let mut args: Vec<&str> = vec!["diff", "--no-color", base_ref, target_ref, "--"];
        for p in &diff_paths {
            args.push(p.as_str());
        }
        run_git_raw_stdout(repo_dir, &args).await.ok().map(|raw| {
            if raw.len() > MAX_REVIEW_DIFF_BYTES {
                let mut end = MAX_REVIEW_DIFF_BYTES;
                while end > 0 && !raw.is_char_boundary(end) {
                    end -= 1;
                }
                format!(
                    "{}\n... [truncated diff after {MAX_REVIEW_DIFF_BYTES} bytes of {} total]",
                    &raw[..end],
                    raw.len()
                )
            } else {
                raw
            }
        })
    } else {
        None
    };

    Ok(CardDriftReport { reasons, diff })
}

pub type CookPhaseCallback = Arc<dyn Fn(CookPhase, usize, &str) + Send + Sync>;

#[derive(Debug, Clone)]
pub struct CookOptions {
    pub thread: String,
    pub claim: Option<String>,
    /// Optional target card whose upstream dependency cone (`--for <card>`) scopes this cook run
    /// across threads bottom-up. Mutually exclusive with `claim`.
    pub for_target: Option<CardKey>,
    pub max_steps: usize,
    pub step_timeout_secs: u64,
    pub dev_driver: String,
    pub referee_driver: String,
    pub dev_model: Option<String>,
    pub referee_model: Option<String>,
    pub dev_effort: EffortLevel,
    pub referee_effort: EffortLevel,
    /// Optional independent second-opinion referee driver run automatically when primary
    /// returns `PASS` on a card with >=1 prior non-precheck `GAP`/`FAIL` in `referee_history`.
    pub second_opinion_driver: Option<String>,
    pub second_opinion_model: Option<String>,
    pub second_opinion_effort: Option<EffortLevel>,
}

/// Typed wrapper tagging driver invocation failures with the exact `(driver, model)` that failed,
/// so Swarm provider cooldowns never misattribute a second-opinion failure to the primary referee.
#[derive(Debug)]
pub struct DriverStepError {
    pub driver: String,
    pub model: Option<String>,
    pub source: anyhow::Error,
}

impl std::fmt::Display for DriverStepError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.source)
    }
}

impl std::error::Error for DriverStepError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(self.source.as_ref())
    }
}

fn wrap_driver_err(driver: &str, model: Option<&str>, source: anyhow::Error) -> anyhow::Error {
    anyhow::Error::new(DriverStepError {
        driver: driver.to_string(),
        model: model.map(|s| s.to_string()),
        source,
    })
}

fn emit(tx: &Option<broadcast::Sender<String>>, msg: String) {
    if let Some(t) = tx {
        let _ = t.send(msg.clone());
    }
    println!("{msg}");
}

async fn run_git(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .await
        .with_context(|| format!("failed to spawn git {args:?}"))?;
    if !out.status.success() {
        bail!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

async fn run_git_raw_stdout(dir: &Path, args: &[&str]) -> Result<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .await
        .with_context(|| format!("failed to spawn git {args:?}"))?;
    if !out.status.success() {
        bail!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(String::from_utf8_lossy(&out.stdout).to_string())
}

async fn touched_paths_under(worktree: &Path, before_sha: &str, scope: &str) -> Vec<String> {
    let uncommitted =
        run_git_raw_stdout(worktree, &["status", "--porcelain", "-uall", "--", scope])
            .await
            .unwrap_or_default();
    let committed = run_git_raw_stdout(worktree, &["diff", "--name-only", before_sha, "--", scope])
        .await
        .unwrap_or_default();
    let mut touched = std::collections::BTreeSet::new();
    for line in uncommitted.lines() {
        if line.len() > 3 {
            let path = line[3..].trim();
            let path = path.rsplit(" -> ").next().unwrap_or(path).trim_matches('"');
            if !path.is_empty() {
                touched.insert(path.to_string());
            }
        }
    }
    for line in committed.lines() {
        let p = line.trim().trim_matches('"');
        if !p.is_empty() {
            touched.insert(p.to_string());
        }
    }
    touched.into_iter().collect()
}

async fn revert_rel_path(worktree: &Path, before_sha: &str, rel: &str) {
    if run_git(worktree, &["checkout", before_sha, "--", rel])
        .await
        .is_err()
    {
        let _ = tokio::fs::remove_file(worktree.join(rel)).await;
    }
}

/// Ensure an unattended agent subprocess never modified CLI-owned `.evidence/` directly.
/// Allows ONLY fresh `OpenedTexExact` excerpt receipts written by `autocrank source add-excerpt`
/// whose corresponding excerpt verbatim body actually matches the fetched `.tex` environment.
async fn verify_no_evidence_tampering(worktree: &Path, before_sha: &str) -> Result<()> {
    let touched = touched_paths_under(worktree, before_sha, ".evidence").await;
    let mut forbidden = Vec::new();
    for rel in touched {
        let allowed_tex_receipt = if let Some(rest) = rel.strip_prefix(".evidence/_excerpts/")
            && let Some((src_id, fname)) = rest.split_once('/')
            && let Some(ex_slug) = fname.strip_suffix(".json")
        {
            let before_existed = run_git(
                worktree,
                &["cat-file", "-e", &format!("{before_sha}:{rel}")],
            )
            .await
            .is_ok();
            if before_existed {
                false
            } else if let Ok(raw_rec) = tokio::fs::read_to_string(worktree.join(&rel)).await
                && let Ok(rec) = serde_json::from_str::<ExcerptVerifyReceipt>(&raw_rec)
                && rec.method == ExcerptVerifyMethod::OpenedTexExact
                && rec.source_id == src_id
                && rec.excerpt_slug == ex_slug
                && let Ok(ex_raw) = tokio::fs::read_to_string(
                    worktree.join(format!("library/excerpts/{src_id}/{ex_slug}.md")),
                )
                .await
                && let Ok(ex_doc) = crate::library::parse_excerpt_doc(&ex_raw)
            {
                rec.body_hash == crate::library::excerpt_body_hash(&ex_doc.verbatim_body)
                    && crate::library::excerpt_matches_source_tex(
                        worktree,
                        src_id,
                        &ex_doc.verbatim_body,
                    )
            } else {
                false
            }
        } else {
            false
        };
        if !allowed_tex_receipt {
            revert_rel_path(worktree, before_sha, &rel).await;
            forbidden.push(rel);
        }
    }
    if !forbidden.is_empty() {
        bail!(
            "agent attempted to modify CLI-owned `.evidence/` file(s) (reverted and halted): {}",
            forbidden.join(", ")
        );
    }
    Ok(())
}

/// Ensure an unattended agent subprocess never:
/// - forged `status = "verified"` (checked via real TOML parser, exempting exact `OpenedTex` matches),
/// - tampered with `verbatim_body` on an already-verified excerpt, or
/// - cleared `suspect = true` on any excerpt.
async fn verify_no_excerpt_self_verification(worktree: &Path, before_sha: &str) -> Result<()> {
    let touched = touched_paths_under(worktree, before_sha, "library/excerpts").await;
    for rel in touched {
        if !Path::new(&rel)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            continue;
        }
        let abs = worktree.join(&rel);
        let Ok(now_text) = tokio::fs::read_to_string(&abs).await else {
            continue;
        };
        let Ok(now_doc) = crate::library::parse_excerpt_doc(&now_text) else {
            continue;
        };
        let before_doc = run_git_raw_stdout(worktree, &["show", &format!("{before_sha}:{rel}")])
            .await
            .ok()
            .and_then(|old| crate::library::parse_excerpt_doc(&old).ok());

        if let Some(ref prev) = before_doc {
            if prev.frontmatter.suspect && !now_doc.frontmatter.suspect {
                revert_rel_path(worktree, before_sha, &rel).await;
                bail!(
                    "agent attempted to clear `suspect = true` on excerpt `{rel}` (human-only gate; reverted and halted)"
                );
            }
            if prev.frontmatter.status == ExcerptStatus::Verified
                && now_doc.frontmatter.status == ExcerptStatus::Verified
                && crate::library::excerpt_body_hash(&prev.verbatim_body)
                    != crate::library::excerpt_body_hash(&now_doc.verbatim_body)
            {
                revert_rel_path(worktree, before_sha, &rel).await;
                bail!(
                    "agent modified verbatim text of already-verified excerpt `{rel}` while keeping `status = \"verified\"` (reverted and halted)"
                );
            }
        }

        let before_verified = before_doc
            .as_ref()
            .is_some_and(|d| d.frontmatter.status == ExcerptStatus::Verified);
        if now_doc.frontmatter.status == ExcerptStatus::Verified && !before_verified {
            let valid_opened_tex = rel
                .strip_prefix("library/excerpts/")
                .and_then(|r| r.strip_suffix(".md"))
                .and_then(|r| r.split_once('/'))
                .is_some_and(|(src_id, ex_slug)| {
                    let rec_path =
                        worktree.join(format!(".evidence/_excerpts/{src_id}/{ex_slug}.json"));
                    let rec_ok = std::fs::read_to_string(&rec_path)
                        .ok()
                        .and_then(|s| serde_json::from_str::<ExcerptVerifyReceipt>(&s).ok())
                        .is_some_and(|r| {
                            r.method == ExcerptVerifyMethod::OpenedTexExact
                                && r.body_hash
                                    == crate::library::excerpt_body_hash(&now_doc.verbatim_body)
                        });
                    rec_ok
                        && crate::library::excerpt_matches_source_tex(
                            worktree,
                            src_id,
                            &now_doc.verbatim_body,
                        )
                });
            if !valid_opened_tex {
                revert_rel_path(worktree, before_sha, &rel).await;
                bail!(
                    "agent attempted to mark excerpt `{rel}` as `status = \"verified\"` without an exact `OpenedTex` theorem match (human-only gate; reverted and halted)"
                );
            }
        }
    }
    Ok(())
}

/// Ensure an unattended agent subprocess never mutates `kind` on an existing card
/// (e.g. downgrading a `claim` to `definition` or `example` to bypass refereeing)
/// and never launders a pre-existing source's `provenance` in `library/index.toml`.
async fn verify_no_role_or_provenance_tampering(worktree: &Path, before_sha: &str) -> Result<()> {
    let touched_cards = touched_paths_under(worktree, before_sha, "threads").await;
    for rel in touched_cards {
        if !rel.contains("/cards/")
            || !Path::new(&rel)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            continue;
        }
        let Ok(old_raw) =
            run_git_raw_stdout(worktree, &["show", &format!("{before_sha}:{rel}")]).await
        else {
            continue;
        };
        let Ok(now_raw) = tokio::fs::read_to_string(worktree.join(&rel)).await else {
            continue;
        };
        if let (Ok((old_fm, _)), Ok((now_fm, _))) = (
            crate::workspace::split_frontmatter(&old_raw),
            crate::workspace::split_frontmatter(&now_raw),
        ) {
            if old_fm.kind != now_fm.kind {
                revert_rel_path(worktree, before_sha, &rel).await;
                bail!(
                    "agent attempted to change card `{rel}` kind from `{}` to `{}` (reverted and halted)",
                    old_fm.kind.label(),
                    now_fm.kind.label()
                );
            }
            if old_fm.lifecycle != now_fm.lifecycle {
                revert_rel_path(worktree, before_sha, &rel).await;
                bail!(
                    "agent attempted to change card `{rel}` lifecycle from `{}` to `{}` (reverted and halted)",
                    old_fm.lifecycle,
                    now_fm.lifecycle
                );
            }
            if old_fm.priority != now_fm.priority {
                revert_rel_path(worktree, before_sha, &rel).await;
                bail!(
                    "agent attempted to change card `{rel}` priority from `{}` to `{}` (reverted and halted)",
                    old_fm.priority,
                    now_fm.priority
                );
            }
        }
    }

    if let Ok(old_idx_raw) = run_git_raw_stdout(
        worktree,
        &["show", &format!("{before_sha}:library/index.toml")],
    )
    .await
        && let Ok(now_idx_raw) =
            tokio::fs::read_to_string(worktree.join("library/index.toml")).await
        && let (Ok(old_idx), Ok(now_idx)) = (
            toml::from_str::<LibraryIndex>(&old_idx_raw),
            toml::from_str::<LibraryIndex>(&now_idx_raw),
        )
    {
        for (sid, old_src) in &old_idx.sources {
            if let Some(now_src) = now_idx.sources.get(sid)
                && old_src.provenance != now_src.provenance
            {
                revert_rel_path(worktree, before_sha, "library/index.toml").await;
                bail!(
                    "agent attempted to change library source `{sid}` provenance from `{}` to `{}` in `library/index.toml` (reverted and halted)",
                    old_src.provenance.label(),
                    now_src.provenance.label()
                );
            }
        }
    }

    let touched_threads = touched_paths_under(worktree, before_sha, "threads").await;
    for rel in touched_threads {
        if !rel.ends_with("/sources.toml") {
            continue;
        }
        let Ok(old_raw) =
            run_git_raw_stdout(worktree, &["show", &format!("{before_sha}:{rel}")]).await
        else {
            continue;
        };
        let Ok(now_raw) = tokio::fs::read_to_string(worktree.join(&rel)).await else {
            revert_rel_path(worktree, before_sha, &rel).await;
            bail!("agent attempted to delete `{rel}` (reverted and halted)");
        };
        if let (Ok(old_sf), Ok(now_sf)) = (
            toml::from_str::<SourcesFile>(&old_raw),
            toml::from_str::<SourcesFile>(&now_raw),
        ) {
            for (sid, old_src) in &old_sf.sources {
                match now_sf.sources.get(sid) {
                    None => {
                        revert_rel_path(worktree, before_sha, &rel).await;
                        bail!(
                            "agent attempted to delete source `{sid}` from `{rel}` (reverted and halted)"
                        );
                    }
                    Some(now_src) if old_src.provenance != now_src.provenance => {
                        revert_rel_path(worktree, before_sha, &rel).await;
                        bail!(
                            "agent attempted to change source `{sid}` provenance from `{}` to `{}` in `{rel}` (reverted and halted)",
                            old_src.provenance.label(),
                            now_src.provenance.label()
                        );
                    }
                    Some(_) => {}
                }
            }
        }
    }
    Ok(())
}

/// Identify changed/untracked paths outside the expected scope of a single-card cook step
/// (e.g. stray draft files dropped into `notes/`, unrelated cards, or check/formal files owned
/// by other cards in `protected_paths`).
pub fn detect_out_of_scope_files(
    changed_paths: &[String],
    thread: &str,
    claim: &str,
    declared_check_paths: &[String],
    proof_file: Option<&str>,
    protected_paths: &[String],
) -> Vec<String> {
    let target_card = format!("threads/{thread}/cards/{claim}.md");
    let checks_prefix = format!("threads/{thread}/checks/");
    let formal_prefix = format!("threads/{thread}/formal/");
    let routes_path = format!("threads/{thread}/routes.toml");
    let thread_conv = format!("threads/{thread}/conventions.toml");
    let thread_sources = format!("threads/{thread}/sources.toml");
    let proof_rel = proof_file.map(|pf| {
        let phys = crate::proof_file::proof_file_path_str(None, pf);
        format!("threads/{thread}/{}", phys.trim_start_matches("./"))
    });
    let check_rels: Vec<String> = declared_check_paths
        .iter()
        .map(|p| format!("threads/{thread}/{}", p.trim_start_matches("./")))
        .collect();
    let protected_set: std::collections::BTreeSet<&str> = protected_paths
        .iter()
        .map(|p| p.trim().trim_start_matches("./"))
        .filter(|p| !p.is_empty())
        .collect();

    changed_paths
        .iter()
        .filter(|raw| {
            let p = raw.trim().trim_start_matches("./");
            if p.is_empty() {
                return false;
            }
            if protected_set.contains(p) {
                return true;
            }
            let own_declared =
                check_rels.iter().any(|cp| cp == p) || proof_rel.as_deref() == Some(p);
            let in_scope = p == target_card
                || p.starts_with(&checks_prefix)
                || p.starts_with(&formal_prefix)
                || own_declared
                || p == routes_path
                || p == thread_conv
                || p == thread_sources
                || p == "conventions.toml"
                || p == "library/index.toml"
                || p.starts_with("library/excerpts/")
                || p.starts_with(".evidence/_excerpts/");
            !in_scope
        })
        .cloned()
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PorcelainEntry {
    path: String,
    orig_path: Option<String>,
    untracked: bool,
}

fn parse_porcelain_z(raw: &str) -> Vec<PorcelainEntry> {
    let mut entries = Vec::new();
    let mut parts = raw.split('\0');
    while let Some(rec) = parts.next() {
        if rec.len() <= 3 {
            continue;
        }
        let xy = &rec[..2];
        let path = rec[3..].to_string();
        let orig_path = if xy.contains('R') || xy.contains('C') {
            parts
                .next()
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
        } else {
            None
        };
        if !path.is_empty() {
            entries.push(PorcelainEntry {
                path,
                orig_path,
                untracked: xy == "??",
            });
        }
    }
    entries
}

async fn list_porcelain_entries(worktree: &Path) -> Vec<PorcelainEntry> {
    let out = Command::new("git")
        .args(["status", "--porcelain", "-uall", "-z"])
        .current_dir(worktree)
        .output()
        .await;
    let raw = match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).to_string(),
        _ => String::new(),
    };
    parse_porcelain_z(&raw)
}

async fn list_porcelain_paths(worktree: &Path) -> Vec<String> {
    list_porcelain_entries(worktree)
        .await
        .into_iter()
        .map(|e| e.path)
        .collect()
}

/// Stage and commit ONLY in-scope changes. Stray untracked helper files (e.g. `rewrite.py`)
/// remain unstaged on disk, while out-of-scope tracked/staged edits (including renames from
/// out-of-scope paths) are unstaged and reverted to `HEAD` so they neither enter the commit
/// nor poison subsequent `Workspace::load` / Merkle / blind-referee steps.
#[expect(
    clippy::too_many_arguments,
    reason = "internal cook helper; consolidate into options struct during cook refactor"
)]
async fn stage_and_commit_worker_changes(
    wt_dir: &Path,
    thread: &str,
    claim: &str,
    role_lbl: &str,
    commit_msg: &str,
    fallback_ws: &Workspace,
    post_ws: Option<&Workspace>,
    log_tx: &Option<broadcast::Sender<String>>,
) {
    let entries = list_porcelain_entries(wt_dir).await;
    if entries.is_empty() {
        return;
    }
    let post_doc = post_ws
        .and_then(|ws| ws.threads.get(thread))
        .and_then(|t| t.claims.get(claim));
    let fallback_doc = fallback_ws
        .threads
        .get(thread)
        .and_then(|t| t.claims.get(claim));
    let thread_dir = wt_dir.join("threads").join(thread);
    let mut check_paths_set = std::collections::BTreeSet::new();
    let mut preexisting_own_rels = std::collections::BTreeSet::new();
    for doc in [fallback_doc, post_doc].into_iter().flatten() {
        for c in &doc.frontmatter.checks {
            check_paths_set.insert(c.path.clone());
        }
    }
    if let Some(fb) = fallback_doc {
        for c in &fb.frontmatter.checks {
            preexisting_own_rels.insert(format!(
                "threads/{thread}/{}",
                c.path.trim_start_matches("./")
            ));
        }
        if let Some(fb_pf) = fb.frontmatter.proof_file.as_deref() {
            let phys = crate::proof_file::proof_file_path_str(Some(&thread_dir), fb_pf);
            preexisting_own_rels.insert(format!(
                "threads/{thread}/{}",
                phys.trim_start_matches("./")
            ));
        }
    }
    let post_pf_phys = post_doc
        .and_then(|d| d.frontmatter.proof_file.as_deref())
        .map(|pf| crate::proof_file::proof_file_path_str(Some(&thread_dir), pf));
    let fb_pf_phys = fallback_doc
        .and_then(|d| d.frontmatter.proof_file.as_deref())
        .map(|pf| crate::proof_file::proof_file_path_str(Some(&thread_dir), pf));
    let proof_file = post_pf_phys.or(fb_pf_phys);
    if let Some(fb_pf) = fb_pf_phys
        && Some(fb_pf) != proof_file
    {
        check_paths_set.insert(fb_pf.to_string());
    }
    let check_paths: Vec<String> = check_paths_set.into_iter().collect();

    let mut all_paths = Vec::new();
    for e in &entries {
        all_paths.push(e.path.clone());
        if let Some(ref op) = e.orig_path {
            all_paths.push(op.clone());
        }
    }
    let mut protected_set = std::collections::BTreeSet::new();
    if let Some(td) = fallback_ws.threads.get(thread) {
        for (other_id, other_doc) in &td.claims {
            if other_id == claim {
                continue;
            }
            for c in &other_doc.frontmatter.checks {
                let rel = format!("threads/{thread}/{}", c.path.trim_start_matches("./"));
                if !preexisting_own_rels.contains(&rel) {
                    protected_set.insert(rel);
                }
                if c.kind == CheckKind::FormalProof
                    && let Ok(abs) = crate::workspace::safe_join(&td.dir, &c.path)
                {
                    let closure = crate::lean::resolve_local_lean_imports(
                        &fallback_ws.root,
                        &td.dir,
                        &abs,
                        c.module.as_deref(),
                    );
                    for imp_rel in closure.imports.keys() {
                        if !preexisting_own_rels.contains(imp_rel) {
                            protected_set.insert(imp_rel.clone());
                        }
                    }
                }
            }
            if let Some(lf) = other_doc.frontmatter.lean_file.as_deref() {
                let rel = format!("threads/{thread}/{}", lf.trim_start_matches("./"));
                if !preexisting_own_rels.contains(&rel) {
                    protected_set.insert(rel);
                }
                if let Ok(abs) = crate::workspace::safe_join(&td.dir, lf) {
                    let closure = crate::lean::resolve_local_lean_imports(
                        &fallback_ws.root,
                        &td.dir,
                        &abs,
                        None,
                    );
                    for imp_rel in closure.imports.keys() {
                        if !preexisting_own_rels.contains(imp_rel) {
                            protected_set.insert(imp_rel.clone());
                        }
                    }
                }
            }
            if let Some(pf) = other_doc.frontmatter.proof_file.as_deref() {
                let phys = crate::proof_file::proof_file_path_str(Some(&thread_dir), pf);
                let rel = format!("threads/{thread}/{}", phys.trim_start_matches("./"));
                if !preexisting_own_rels.contains(&rel) {
                    protected_set.insert(rel);
                }
            }
        }
    }
    let protected_paths: Vec<String> = protected_set.into_iter().collect();
    let cards_prefix = format!("threads/{thread}/cards/");
    let mut stray: std::collections::BTreeSet<String> = detect_out_of_scope_files(
        &all_paths,
        thread,
        claim,
        &check_paths,
        proof_file,
        &protected_paths,
    )
    .into_iter()
    .collect();
    // Allow cook/Swarm workers to log or update second-class `kind = "dead_end"` cards
    // inside the same thread without tripping out-of-scope reversion, while forbidding any
    // edit to pre-existing non-DeadEnd sibling cards.
    stray.retain(|p| {
        if let Some(rest) = p.strip_prefix(&cards_prefix)
            && let Some(stem) = rest.strip_suffix(".md")
            && !rest.contains('/')
            && !protected_paths.iter().any(|pr| pr == p)
            && fallback_ws
                .card(thread, stem)
                .is_none_or(|d| d.frontmatter.kind == CardKind::DeadEnd)
            && let Ok(raw) = std::fs::read_to_string(wt_dir.join(p))
            && let Ok((fm, _)) = crate::workspace::split_frontmatter(&raw)
            && fm.kind == CardKind::DeadEnd
        {
            return false;
        }
        true
    });

    let mut untracked_stray = Vec::new();
    let mut tracked_stray = std::collections::BTreeSet::new();
    let mut stray_rename_targets = Vec::new();
    let mut in_scope_paths = std::collections::BTreeSet::new();

    for e in &entries {
        if e.untracked {
            if stray.contains(&e.path) {
                untracked_stray.push(e.path.clone());
            } else {
                in_scope_paths.insert(e.path.clone());
            }
            continue;
        }
        let path_stray = stray.contains(&e.path);
        let orig_stray = e.orig_path.as_ref().is_some_and(|op| stray.contains(op));
        if path_stray || orig_stray {
            if path_stray {
                tracked_stray.insert(e.path.clone());
            } else if orig_stray {
                // Rename/copy from an out-of-scope source into an in-scope destination.
                stray_rename_targets.push(e.path.clone());
            }
            if let Some(ref op) = e.orig_path
                && orig_stray
            {
                tracked_stray.insert(op.clone());
            }
        } else {
            in_scope_paths.insert(e.path.clone());
            if let Some(ref op) = e.orig_path {
                in_scope_paths.insert(op.clone());
            }
        }
    }

    if !untracked_stray.is_empty() {
        emit(
            log_tx,
            format!(
                "[cook] [warn] {role_lbl} step left out-of-scope untracked file(s) unstaged: {}",
                untracked_stray.join(", ")
            ),
        );
    }
    if !tracked_stray.is_empty() {
        let stray_list: Vec<&str> = tracked_stray.iter().map(String::as_str).collect();
        emit(
            log_tx,
            format!(
                "[cook] [warn] {role_lbl} step touched out-of-scope tracked file(s); reverting: {}",
                stray_list.join(", ")
            ),
        );
        for p in tracked_stray.iter().chain(stray_rename_targets.iter()) {
            let _ = run_git(wt_dir, &["reset", "-q", "HEAD", "--", p]).await;
            let in_head = Command::new("git")
                .args(["cat-file", "-e", &format!("HEAD:{p}")])
                .current_dir(wt_dir)
                .output()
                .await
                .is_ok_and(|o| o.status.success());
            if in_head {
                let _ = run_git(wt_dir, &["checkout", "HEAD", "--", p]).await;
            } else if stray_rename_targets.contains(p) {
                let _ = std::fs::remove_file(wt_dir.join(p));
            }
        }
    }

    if !in_scope_paths.is_empty() {
        let mut add_args: Vec<&str> = Vec::with_capacity(in_scope_paths.len() + 2);
        add_args.push("add");
        add_args.push("--");
        for p in &in_scope_paths {
            add_args.push(p.as_str());
        }
        let _ = run_git(wt_dir, &add_args).await;
        let has_staged = Command::new("git")
            .args(["diff", "--cached", "--quiet"])
            .current_dir(wt_dir)
            .status()
            .await
            .is_ok_and(|s| !s.success());
        if has_staged {
            let _ = run_git(wt_dir, &["commit", "-m", commit_msg]).await;
        }
    }
}

/// Run a bounded unattended research loop on an isolated git worktree/branch.
/// Every `develop` step is strictly followed by deterministic checks + fresh-context `referee`.
pub async fn run_cook(
    ws_root: &Path,
    opts: CookOptions,
    log_tx: Option<broadcast::Sender<String>>,
) -> Result<String> {
    let outcome = run_cook_with_hooks(ws_root, opts, None, log_tx, None, None).await?;
    Ok(outcome.branch)
}

fn is_cancelled(cancel_rx: &Option<watch::Receiver<bool>>) -> bool {
    cancel_rx.as_ref().is_some_and(|rx| *rx.borrow())
}

fn notify_phase(cb: &Option<CookPhaseCallback>, phase: CookPhase, step: usize, msg: &str) {
    if let Some(f) = cb {
        f(phase, step, msg);
    }
}

/// Like `run_cook`, with optional custom branch name, structured phase callbacks, and cancellation.
#[expect(
    clippy::too_many_lines,
    reason = "legacy monolith; split incrementally"
)]
pub async fn run_cook_with_hooks(
    ws_root: &Path,
    opts: CookOptions,
    branch_override: Option<String>,
    log_tx: Option<broadcast::Sender<String>>,
    phase_cb: Option<CookPhaseCallback>,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<CookOutcome> {
    if opts.max_steps == 0 || opts.max_steps > 20 {
        bail!("max_steps must be between 1 and 20");
    }

    let drivers = load_drivers(ws_root)?;
    let dev_drv = drivers
        .drivers
        .get(&opts.dev_driver)
        .ok_or_else(|| anyhow!("unknown dev driver `{}`", opts.dev_driver))?
        .clone();
    if !matches!(dev_drv, DriverConfig::Cli { .. }) {
        bail!(
            "develop/falsify driver `{}` must be an official `cli` driver (HTTP API drivers are reserved for read-only scout/referee roles)",
            opts.dev_driver
        );
    }
    if !is_driver_runnable(&dev_drv) {
        bail!(
            "dev driver `{}` is not runnable in this environment (binary missing from PATH or credentials unset)",
            opts.dev_driver
        );
    }
    let ref_drv = drivers
        .drivers
        .get(&opts.referee_driver)
        .ok_or_else(|| anyhow!("unknown referee driver `{}`", opts.referee_driver))?
        .clone();
    if !is_driver_runnable(&ref_drv) {
        bail!(
            "referee driver `{}` is not runnable in this environment (binary missing from PATH, API key unset, or local server unreachable)",
            opts.referee_driver
        );
    }
    let second_opinion_driver_norm = opts
        .second_opinion_driver
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let second_opinion_model_norm = opts
        .second_opinion_model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    if second_opinion_driver_norm.is_none()
        && (second_opinion_model_norm.is_some() || opts.second_opinion_effort.is_some())
    {
        bail!("second_opinion_model / second_opinion_effort requires second_opinion_driver");
    }
    let second_opinion: Option<(String, DriverConfig)> = if let Some(so_name) =
        second_opinion_driver_norm
    {
        let so_drv = drivers
            .drivers
            .get(&so_name)
            .ok_or_else(|| anyhow!("unknown second-opinion driver `{so_name}`"))?
            .clone();
        if !is_driver_runnable(&so_drv) {
            bail!(
                "second-opinion driver `{so_name}` is not runnable in this environment (binary missing from PATH, API key unset, or local server unreachable)"
            );
        }
        let ref_fam = infer_model_family(opts.referee_model.as_deref(), Some(&ref_drv));
        let so_fam = infer_model_family(second_opinion_model_norm.as_deref(), Some(&so_drv));
        if let (Some(rf), Some(sf)) = (ref_fam.as_deref(), so_fam.as_deref())
            && rf == sf
        {
            emit(
                &log_tx,
                format!(
                    "[warn] second-opinion driver `{so_name}` resolves to the same model family (`{rf}`) as primary referee `{}`; a cross-family driver is recommended.",
                    opts.referee_driver
                ),
            );
        }
        Some((so_name, so_drv))
    } else {
        None
    };

    if opts.claim.is_some() && opts.for_target.is_some() {
        bail!("cannot combine `--claim` and `--for` in the same cook invocation");
    }

    // Preflight unattended worker consent and bound check runners before spawning worktrees
    if let Ok(ws_pre) = Workspace::load(ws_root) {
        if let Some(ref tk) = opts.for_target {
            let Some(doc) = ws_pre.card(&tk.thread, &tk.card) else {
                bail!("target card `{}/{}` not found", tk.thread, tk.card);
            };
            if doc.frontmatter.lifecycle != Lifecycle::Active {
                bail!(
                    "target card `{}/{}` is inactive ({:?}); cannot cook cone of an inactive card",
                    tk.thread,
                    tk.card,
                    doc.frontmatter.lifecycle
                );
            }
            if doc.frontmatter.kind == CardKind::DeadEnd {
                bail!(
                    "target card `{}/{}` is a dead_end; cannot cook cone of a dead end",
                    tk.thread,
                    tk.card
                );
            }
        }
        if let Some(flag_desc) = crate::drivers::dev_driver_unattended_flag_description(&dev_drv) {
            let eff = crate::settings::load_effective_settings(&ws_pre);
            if !eff.allow_unattended_workers {
                bail!(
                    "unattended worker permissions are not enabled for this workspace (driver `{}` requires `{flag_desc}` inside isolated worktrees). Re-run with `--allow-unattended`, check the consent box in the Board Swarm modal, or enable it in /settings.",
                    opts.dev_driver
                );
            }
        }
        let pre_targets: Vec<(String, String)> = if let Some(ref cid) = opts.claim {
            vec![(opts.thread.clone(), cid.clone())]
        } else if let Some(ref tk) = opts.for_target {
            let ws_eval = evaluate_workspace(&ws_pre);
            collect_upstream_cone(&ws_pre, tk)
                .into_iter()
                .filter(|k| {
                    ws_pre
                        .card(&k.thread, &k.card)
                        .is_some_and(|d| d.frontmatter.kind == CardKind::Claim)
                        && ws_eval
                            .card(&k.thread, &k.card)
                            .is_some_and(|st| st.needs_direct_cook_work())
                })
                .map(|k| (k.thread, k.card))
                .collect()
        } else {
            let ws_eval = evaluate_workspace(&ws_pre);
            compute_next_frontier_for(&ws_pre, &ws_eval, Some(&opts.thread), None)
                .into_iter()
                .filter(|f| f.kind == CardKind::Claim)
                .map(|f| (f.thread, f.card))
                .collect()
        };
        let env_pre = crate::swarm::inspect_targets_env_preflight(&ws_pre, &pre_targets);
        if !env_pre.ok {
            let details: Vec<String> = env_pre
                .blockers
                .iter()
                .map(|b| match b.fix_hint {
                    Some(ref h) => format!("{} {h}", b.message),
                    None => b.message.clone(),
                })
                .collect();
            bail!("environment preflight failed: {}", details.join(" | "));
        }
        let git_pre = crate::swarm::inspect_git_preflight(&ws_pre, &pre_targets).await;
        if !git_pre.blockers.is_empty() {
            let details: Vec<String> = git_pre
                .blockers
                .iter()
                .map(|b| match b.fix_hint {
                    Some(ref h) => format!("{} {h}", b.message),
                    None => b.message.clone(),
                })
                .collect();
            bail!("git preflight failed: {}", details.join(" | "));
        }
        for w in &git_pre.warnings {
            emit(&log_tx, format!("[cook] [note] {}", w.message));
        }
    }

    // Verify git repo exists with at least one commit.
    let base_sha = run_git(ws_root, &["rev-parse", "--verify", "HEAD"])
        .await
        .context(
            "autocrank cook requires a git repository with at least one commit (run `git init && git add -A && git commit -m init`)",
        )?
        .trim()
        .to_string();

    let ts = format!(
        "{}-{}",
        Utc::now().format("%Y%m%d-%H%M%S-%3f"),
        std::process::id()
    );
    let branch = branch_override.unwrap_or_else(|| format!("cook/{}/{}", opts.thread, ts));
    let wt_slug = branch.replace('/', "-");
    let wt_base = ws_root.join(".autocrank-worktrees");
    tokio::fs::create_dir_all(&wt_base).await?;
    let wt_dir: PathBuf = wt_base.join(format!("{wt_slug}-{ts}"));

    let wt_dir_str = wt_dir
        .to_str()
        .ok_or_else(|| anyhow!("worktree path is not valid UTF-8: {}", wt_dir.display()))?;
    // Serialize `git worktree add` across concurrent Cook workers: git scans `.git/worktrees/*/commondir`
    // and fails with `failed to read .../commondir` if two workers create worktree dirs simultaneously.
    {
        static WORKTREE_ADD_LOCK: std::sync::OnceLock<tokio::sync::Mutex<()>> =
            std::sync::OnceLock::new();
        let _wt_guard = WORKTREE_ADD_LOCK
            .get_or_init(|| tokio::sync::Mutex::new(()))
            .lock()
            .await;
        run_git(
            ws_root,
            &["worktree", "add", "-b", &branch, wt_dir_str, "HEAD"],
        )
        .await?;
    }

    emit(
        &log_tx,
        format!(
            "[cook] created isolated worktree {} on branch `{branch}`",
            wt_dir.display()
        ),
    );
    let scope_desc = if let Some(ref tk) = opts.for_target {
        format!("for={}/{}", tk.thread, tk.card)
    } else {
        format!("claim={}", opts.claim.as_deref().unwrap_or("(auto)"))
    };
    emit(
        &log_tx,
        format!(
            "[cook] thread={} {scope_desc} max_steps={} dev={} referee={}",
            opts.thread, opts.max_steps, opts.dev_driver, opts.referee_driver
        ),
    );

    let step_dur = Duration::from_secs(opts.step_timeout_secs.max(30));
    let loop_res: Result<CookOutcome> = async {
    let mut seen_rejected_states: HashSet<(String, String, String, String)> = HashSet::new();
    let mut last_refereed_sha: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut final_phase = CookPhase::Stopped;
    let mut summary = String::new();
    let mut steps_run = 0usize;

    let is_frontier_claim_cookable = |ws: &Workspace, ws_eval: &WorkspaceEvaluation, th: &str, cid: &str| -> bool {
        check_card_cookable(ws, ws_eval, th, cid).is_ok()
            && ws.card(th, cid).is_some_and(|doc| {
                !doc.frontmatter.deps.iter().any(|raw| {
                    let (dt, dc) = parse_card_ref(th, raw);
                    ws.card(dt, dc)
                        .is_some_and(|d| d.frontmatter.lifecycle != Lifecycle::Active)
                })
            })
    };

    for step in 1..=opts.max_steps {
        if is_cancelled(&cancel_rx) {
            emit(&log_tx, "[cook] cancelled before step start.".into());
            final_phase = CookPhase::Stopped;
            summary = "Cancelled".into();
            break;
        }

        let ws = Workspace::load(&wt_dir)?;
        let ws_eval = evaluate_workspace(&ws);

        let (step_thread, target_claim) = match &opts.claim {
            Some(c) => {
                let thread = ws
                    .threads
                    .get(&opts.thread)
                    .ok_or_else(|| anyhow!("thread `{}` not found", opts.thread))?;
                let eval = &ws_eval.threads[&opts.thread];
                let Some(doc) = thread.claims.get(c) else {
                    bail!("card `{}/{}` not found", opts.thread, c);
                };
                if doc.frontmatter.kind != CardKind::Claim {
                    bail!(
                        "card `{}/{}` has `kind = \"{}\"` — `cook` only runs on `claim` cards",
                        opts.thread,
                        c,
                        doc.frontmatter.kind.label()
                    );
                }
                if eval.states[c].has_suspect_taint() {
                    bail!(
                        "card `{}/{}` depends on a `suspect` source excerpt — clear or resolve it before running `cook`",
                        opts.thread,
                        c
                    );
                }
                (opts.thread.clone(), c.clone())
            }
            None => {
                let thread_filter = if opts.for_target.is_some() {
                    None
                } else {
                    Some(opts.thread.as_str())
                };
                let frontier =
                    compute_next_frontier_for(&ws, &ws_eval, thread_filter, opts.for_target.as_ref());
                let picked = frontier
                    .into_iter()
                    .find(|f| {
                        f.kind == CardKind::Claim
                            && f.state != EpistemicState::Cycle
                            && is_frontier_claim_cookable(&ws, &ws_eval, &f.thread, &f.card)
                    })
                    .map(|f| (f.thread, f.card));
                match picked {
                    Some(pair) => pair,
                    None => {
                        if let Some(ref tk) = opts.for_target {
                            let cone = collect_upstream_cone(&ws, tk);
                            let mut blockers: Vec<String> = Vec::new();
                            let mut has_abstain = false;
                            for ck in &cone {
                                let Some(doc) = ws.card(&ck.thread, &ck.card) else {
                                    continue;
                                };
                                let Some(st) = ws_eval.card(&ck.thread, &ck.card) else {
                                    continue;
                                };
                                let label = format!("{}/{}", ck.thread, ck.card);
                                if st.state == EpistemicState::RefereeAbstain
                                    || st.has_direct_abstain_note_taint()
                                {
                                    has_abstain = true;
                                    blockers.push(format!("{label} (RefereeAbstain)"));
                                } else if st.has_suspect_taint() {
                                    blockers.push(format!("{label} (suspect source excerpt)"));
                                } else if st.statement_lock_broken {
                                    blockers.push(format!("{label} (broken statement lock)"));
                                } else if st.state == EpistemicState::Cycle {
                                    blockers.push(format!("{label} (dependency cycle)"));
                                } else if st.has_direct_broken_ref() {
                                    blockers.push(format!("{label} (broken convention/source ref)"));
                                } else if doc.frontmatter.kind == CardKind::Claim
                                    && st.needs_direct_cook_work()
                                {
                                    blockers.push(format!("{label} ({})", st.label));
                                } else if doc.frontmatter.kind != CardKind::Claim
                                    && st.has_failed_check
                                {
                                    blockers.push(format!("{label} (failed check)"));
                                }
                            }
                            if !blockers.is_empty() {
                                let detail = blockers.join(", ");
                                if steps_run == 0 {
                                    bail!(
                                        "no cookable claims in cone of `{}/{}` (blocked by: {detail})",
                                        tk.thread,
                                        tk.card
                                    );
                                }
                                emit(
                                    &log_tx,
                                    format!(
                                        "[cook] step {step}: no cookable claims left in cone of `{}/{}` (blocked by: {detail}); stopping.",
                                        tk.thread, tk.card
                                    ),
                                );
                                final_phase = if has_abstain {
                                    CookPhase::Abstained
                                } else {
                                    CookPhase::Stopped
                                };
                                summary = format!("Cone blocked: {detail}");
                                break;
                            }
                            emit(
                                &log_tx,
                                format!(
                                    "[cook] step {step}: cone of `{}/{}` is settled; stopping cleanly.",
                                    tk.thread, tk.card
                                ),
                            );
                            final_phase = CookPhase::Passed;
                            summary = format!("Cone of `{}/{}` settled", tk.thread, tk.card);
                            break;
                        }
                        emit(
                            &log_tx,
                            format!(
                                "[cook] step {step}: no unblocked active claims need attention; stopping cleanly."
                            ),
                        );
                        final_phase = CookPhase::Passed;
                        summary = "No unblocked claims remaining".into();
                        break;
                    }
                }
            }
        };

        steps_run = step;
        let thread = ws
            .threads
            .get(&step_thread)
            .ok_or_else(|| anyhow!("thread `{step_thread}` not found"))?;
        let eval = &ws_eval.threads[&step_thread];
        let target_key = (step_thread.clone(), target_claim.clone());

        let cur_eval = &eval.states[&target_claim];
        let cur_state = cur_eval.state;
        if !last_refereed_sha.contains_key(&target_key)
            && thread
                .evidence
                .get(&target_claim)
                .is_some_and(|ev| !ev.effective_referee_history().is_empty())
        {
            last_refereed_sha.insert(target_key.clone(), base_sha.clone());
        }
        if opts.claim.is_some()
            && (cur_state == EpistemicState::RefereeAbstain
                || cur_eval.has_direct_abstain_note_taint())
        {
            emit(
                &log_tx,
                format!(
                    "[cook] target `{step_thread}/{target_claim}` is in RefereeAbstain on the current revision; halting for human review instead of retrying."
                ),
            );
            final_phase = CookPhase::Abstained;
            summary = "Referee abstained (human review needed)".into();
            break;
        }
        if opts.claim.is_some() && !cur_eval.needs_direct_cook_work() {
            emit(
                &log_tx,
                format!(
                    "[cook] target `{step_thread}/{target_claim}` already in {cur_state:?}; stopping cleanly."
                ),
            );
            final_phase = CookPhase::Passed;
            summary = "Already refereed".into();
            break;
        }

        emit(
            &log_tx,
            format!(
                "[cook] step {step}/{}: target `{step_thread}/{target_claim}` (state={:?}, hash={})",
                opts.max_steps,
                cur_state,
                eval.states[&target_claim].short_hash
            ),
        );

        // 1. If untested, run falsification-first step!
        if cur_state == EpistemicState::Untested {
            notify_phase(
                &phase_cb,
                CookPhase::Falsifying,
                step,
                &format!("Falsifying ({})", opts.dev_driver),
            );
            emit(
                &log_tx,
                format!("[cook] invoking falsify ({}) ...", opts.dev_driver),
            );
            let before_sha = run_git(&wt_dir, &["rev-parse", "HEAD"]).await?;
            let mut prompt =
                compose_prompt(&ws, &step_thread, Some(&target_claim), PromptRole::Falsify)?;
            append_cook_worker_instructions(&mut prompt, &step_thread, &target_claim);
            let dev_opts = InvokeOptions {
                role: DriverRole::Dev,
                model: opts.dev_model.clone(),
                effort: Some(opts.dev_effort),
                no_session_persistence: false,
                cook_worker: true,
                system_prompt: None,
            };
            let inv = match timeout(
                step_dur,
                invoke_driver_with_options_streaming(
                    &dev_drv,
                    &prompt,
                    &wt_dir,
                    &dev_opts,
                    log_tx.as_ref(),
                    cancel_rx.clone(),
                ),
            )
            .await
            {
                Ok(Ok(inv)) => inv,
                Ok(Err(_)) if is_cancelled(&cancel_rx) => {
                    emit(&log_tx, "[cook] cancelled during falsify step.".into());
                    final_phase = CookPhase::Stopped;
                    summary = "Cancelled".into();
                    break;
                }
                Ok(Err(e)) => {
                    return Err(wrap_driver_err(
                        &opts.dev_driver,
                        opts.dev_model.as_deref(),
                        e,
                    ));
                }
                Err(_) => bail!("falsify step timed out"),
            };
            for w in &inv.warnings {
                emit(&log_tx, format!("[warn] {w}"));
            }
            verify_no_evidence_tampering(&wt_dir, &before_sha).await?;
            verify_no_excerpt_self_verification(&wt_dir, &before_sha).await?;
            verify_no_role_or_provenance_tampering(&wt_dir, &before_sha).await?;
            let ws_post_falsify = Workspace::load(&wt_dir).ok();
            let after_falsify_hash = ws_post_falsify.as_ref().and_then(|w| {
                evaluate_workspace(w)
                    .card(&step_thread, &target_claim)
                    .map(|s| s.merkle_hash.clone())
            });
            let entry = crate::ledger::build_ledger_entry(
                "falsify",
                "dev",
                &step_thread,
                Some(&target_claim),
                Some(&eval.states[&target_claim].merkle_hash),
                after_falsify_hash.as_deref(),
                &opts.dev_driver,
                Some(opts.dev_effort.as_str()),
                "ok",
                &inv,
            );
            crate::ledger::record_run_ledger_best_effort(ws_root, &entry);
            stage_and_commit_worker_changes(
                &wt_dir,
                &step_thread,
                &target_claim,
                "falsify",
                &format!("cook({step_thread}): falsify {target_claim}"),
                &ws,
                ws_post_falsify.as_ref(),
                &log_tx,
            )
            .await;

            // Execute any falsification checks immediately
            notify_phase(&phase_cb, CookPhase::Checking, step, "Running bound checks");
            let ws_after = Workspace::load(&wt_dir)?;
            let checks = ws_after.threads[&step_thread].claims[&target_claim]
                .frontmatter
                .checks
                .clone();
            for ch in checks {
                emit(
                    &log_tx,
                    format!(
                        "[cook] running bound check `{}` ({}) ...",
                        ch.id,
                        ch.kind.label()
                    ),
                );
                let rec = run_bound_check(&ws_after, &step_thread, &target_claim, &ch.id).await?;
                emit(
                    &log_tx,
                    format!(
                        "[cook] check `{}` passed={} (exit {})",
                        ch.id, rec.passed, rec.exit_code
                    ),
                );
                if ch.kind == CheckKind::Falsification && !rec.passed {
                    let _ = run_git(&wt_dir, &["add", ".evidence"]).await;
                    let _ = run_git(
                        &wt_dir,
                        &[
                            "commit",
                            "-m",
                            &format!("evidence({step_thread}): falsified {target_claim}"),
                        ],
                    )
                    .await;
                    emit(
                        &log_tx,
                        format!(
                            "[cook] HALT: falsification check `{}` found a counterexample on `{step_thread}/{target_claim}`! Review branch `{branch}`.",
                            ch.id
                        ),
                    );
                    return Ok(CookOutcome {
                        branch: branch.clone(),
                        worktree: wt_dir.clone(),
                        base_sha: base_sha.clone(),
                        final_phase: CookPhase::Falsified,
                        steps_run,
                        summary: format!("Falsification check `{}` failed", ch.id),
                    });
                }
            }
            let _ = run_git(&wt_dir, &["add", ".evidence"]).await;
            let _ = run_git(
                &wt_dir,
                &[
                    "commit",
                    "-m",
                    &format!("evidence({step_thread}): falsify checks {target_claim}"),
                ],
            )
            .await;
            continue;
        }

        if is_cancelled(&cancel_rx) {
            emit(&log_tx, "[cook] cancelled before develop step.".into());
            final_phase = CookPhase::Stopped;
            summary = "Cancelled".into();
            break;
        }

        // 2. Scoped fix (if RefereeGap / Falsified / failed check / direct unwaived gap)
        //    or develop step (if Stale / formal thread missing passing formal_proof check)
        let before_develop_hash = cur_eval.merkle_hash.clone();
        let before_check_digest = card_check_state_digest(thread, &thread.claims[&target_claim]);
        let needs_fix = matches!(
            cur_state,
            EpistemicState::RefereeGap | EpistemicState::Falsified
        ) || cur_eval.has_failed_check
            || cur_eval.has_direct_unwaived_gap();
        let needs_develop =
            cur_state == EpistemicState::Stale || cur_eval.has_direct_missing_formal();
        if needs_fix {
            seen_rejected_states.insert((
                step_thread.clone(),
                target_claim.clone(),
                before_develop_hash.clone(),
                before_check_digest.clone(),
            ));
        }
        if needs_fix || needs_develop {
            let role = if needs_fix {
                PromptRole::Fix
            } else {
                PromptRole::Develop
            };
            let role_lbl = if role == PromptRole::Fix {
                "fix"
            } else {
                "develop"
            };
            notify_phase(
                &phase_cb,
                CookPhase::Developing,
                step,
                &format!("Developing ({role_lbl}, {})", opts.dev_driver),
            );
            emit(
                &log_tx,
                format!("[cook] invoking {role_lbl} ({}) ...", opts.dev_driver),
            );
            let before_sha = run_git(&wt_dir, &["rev-parse", "HEAD"]).await?;
            let mut prompt = compose_prompt(&ws, &step_thread, Some(&target_claim), role)?;
            append_cook_worker_instructions(&mut prompt, &step_thread, &target_claim);
            let dev_opts = InvokeOptions {
                role: DriverRole::Dev,
                model: opts.dev_model.clone(),
                effort: Some(opts.dev_effort),
                no_session_persistence: false,
                cook_worker: true,
                system_prompt: None,
            };
            let inv = match timeout(
                step_dur,
                invoke_driver_with_options_streaming(
                    &dev_drv,
                    &prompt,
                    &wt_dir,
                    &dev_opts,
                    log_tx.as_ref(),
                    cancel_rx.clone(),
                ),
            )
            .await
            {
                Ok(Ok(inv)) => inv,
                Ok(Err(_)) if is_cancelled(&cancel_rx) => {
                    emit(&log_tx, format!("[cook] cancelled during {role_lbl} step."));
                    final_phase = CookPhase::Stopped;
                    summary = "Cancelled".into();
                    break;
                }
                Ok(Err(e)) => {
                    return Err(wrap_driver_err(
                        &opts.dev_driver,
                        opts.dev_model.as_deref(),
                        e,
                    ));
                }
                Err(_) => bail!("develop step timed out"),
            };
            for w in &inv.warnings {
                emit(&log_tx, format!("[warn] {w}"));
            }
            verify_no_evidence_tampering(&wt_dir, &before_sha).await?;
            verify_no_excerpt_self_verification(&wt_dir, &before_sha).await?;
            verify_no_role_or_provenance_tampering(&wt_dir, &before_sha).await?;
            let ws_post_dev = Workspace::load(&wt_dir).ok();
            let after_dev_hash = ws_post_dev.as_ref().and_then(|w| {
                evaluate_workspace(w)
                    .card(&step_thread, &target_claim)
                    .map(|s| s.merkle_hash.clone())
            });
            let entry = crate::ledger::build_ledger_entry(
                role_lbl,
                "dev",
                &step_thread,
                Some(&target_claim),
                Some(&before_develop_hash),
                after_dev_hash.as_deref(),
                &opts.dev_driver,
                Some(opts.dev_effort.as_str()),
                "ok",
                &inv,
            );
            crate::ledger::record_run_ledger_best_effort(ws_root, &entry);
            stage_and_commit_worker_changes(
                &wt_dir,
                &step_thread,
                &target_claim,
                role_lbl,
                &format!("cook({step_thread}): develop {target_claim}"),
                &ws,
                ws_post_dev.as_ref(),
                &log_tx,
            )
            .await;

            // If a fix step left the card in a previously rejected (merkle_hash, check_state_digest)
            // state (A -> A stagnation OR A -> B -> A oscillation), stop BEFORE running checks or
            // paying for a redundant referee pass (still allowing check-script-only fixes!).
            if matches!(
                cur_state,
                EpistemicState::RefereeGap | EpistemicState::Falsified
            ) {
                let ws_post = Workspace::load(&wt_dir)?;
                let post_eval = evaluate_workspace(&ws_post);
                let after_hash = post_eval.threads[&step_thread].states[&target_claim]
                    .merkle_hash
                    .clone();
                let after_check_digest = card_check_state_digest(
                    &ws_post.threads[&step_thread],
                    &ws_post.threads[&step_thread].claims[&target_claim],
                );
                let state_key = (
                    step_thread.clone(),
                    target_claim.clone(),
                    after_hash.clone(),
                    after_check_digest.clone(),
                );
                if seen_rejected_states.contains(&state_key) {
                    let kind_lbl = if after_hash == before_develop_hash
                        && after_check_digest == before_check_digest
                    {
                        "stagnation detected: fix step left card and checks unchanged"
                    } else {
                        "oscillation detected (A -> B -> A): fix step reverted card and checks to a previously rejected state"
                    };
                    emit(
                        &log_tx,
                        format!(
                            "[cook] {kind_lbl} on `{step_thread}/{target_claim}` ({}); skipping redundant checks/referee and stopping early.",
                            &after_hash[..7.min(after_hash.len())]
                        ),
                    );
                    final_phase = if cur_state == EpistemicState::Falsified {
                        CookPhase::Falsified
                    } else {
                        CookPhase::Gap
                    };
                    summary = "Stagnation/oscillation: state unchanged or revisited after fix"
                        .into();
                    break;
                }
            }
        }

        if is_cancelled(&cancel_rx) {
            emit(&log_tx, "[cook] cancelled before bound checks.".into());
            final_phase = CookPhase::Stopped;
            summary = "Cancelled".into();
            break;
        }

        // 3. Deterministic gate: re-run all bound checks on current Merkle hash
        notify_phase(&phase_cb, CookPhase::Checking, step, "Running bound checks");
        let ws_gate = Workspace::load(&wt_dir)?;
        let checks = ws_gate.threads[&step_thread].claims[&target_claim]
            .frontmatter
            .checks
            .clone();
        for ch in checks {
            emit(
                &log_tx,
                format!("[cook] gate check `{}` ({}) ...", ch.id, ch.kind.label()),
            );
            let rec = run_bound_check(&ws_gate, &step_thread, &target_claim, &ch.id).await?;
            emit(
                &log_tx,
                format!(
                    "[cook] check `{}` passed={} (exit {})",
                    ch.id, rec.passed, rec.exit_code
                ),
            );
            if ch.kind == CheckKind::Falsification && !rec.passed {
                emit(
                    &log_tx,
                    format!("[cook] HALT: falsification failed after develop on `{step_thread}/{target_claim}`."),
                );
                let _ = run_git(&wt_dir, &["add", ".evidence"]).await;
                let _ = run_git(
                    &wt_dir,
                    &[
                        "commit",
                        "-m",
                        &format!("evidence({step_thread}): failed check {target_claim}"),
                    ],
                )
                .await;
                return Ok(CookOutcome {
                    branch: branch.clone(),
                    worktree: wt_dir.clone(),
                    base_sha: base_sha.clone(),
                    final_phase: CookPhase::Falsified,
                    steps_run,
                    summary: format!("Falsification check `{}` failed", ch.id),
                });
            }
        }

        // 4. Deterministic referee pre-checks before paying for an LLM referee call
        let ws_ref = Workspace::load(&wt_dir)?;
        let ref_check_digest = card_check_state_digest(
            &ws_ref.threads[&step_thread],
            &ws_ref.threads[&step_thread].claims[&target_claim],
        );
        let prepared_ref: PreparedRefereePass = match prepare_referee_pass_with_diff_base(
            &ws_ref,
            &step_thread,
            &target_claim,
            false,
            None,
            last_refereed_sha.get(&target_key).map(String::as_str),
        )
        .await?
        {
            RefereePrep::BlockedByPrecheck {
                precheck,
                recorded,
                ..
            } => {
                emit(
                    &log_tx,
                    format!(
                        "[cook] pre-check blocked LLM referee on `{step_thread}/{target_claim}` ({} blocker(s))",
                        precheck.blockers.len()
                    ),
                );
                for b in &precheck.blockers {
                    emit(&log_tx, format!("  [precheck:{}] {}", b.code, b.message));
                }
                let _ = run_git(&wt_dir, &["add", ".evidence"]).await;
                let _ = run_git(
                    &wt_dir,
                    &[
                        "commit",
                        "-m",
                        &format!("precheck({step_thread}): GAP on {target_claim}"),
                    ],
                )
                .await;
                final_phase = CookPhase::Gap;
                summary = format!("Pre-check blocked ({} blocker(s))", precheck.blockers.len());
                let state_key = (
                    step_thread.clone(),
                    target_claim.clone(),
                    recorded.claim_hash.clone(),
                    ref_check_digest,
                );
                if !seen_rejected_states.insert(state_key) {
                    emit(
                        &log_tx,
                        format!(
                            "[cook] stagnation detected: pre-check blocker repeated on previously rejected state ({}); stopping early to preserve quota.",
                            recorded.short_hash
                        ),
                    );
                    break;
                }
                continue;
            }
            RefereePrep::Ready(p) => p,
        };

        if is_cancelled(&cancel_rx) {
            emit(&log_tx, "[cook] cancelled before referee pass.".into());
            final_phase = CookPhase::Stopped;
            summary = "Cancelled".into();
            break;
        }

        // 5. Mandatory fresh-context adversarial referee pass
        notify_phase(
            &phase_cb,
            CookPhase::Refereeing,
            step,
            &format!("Refereeing ({})", opts.referee_driver),
        );
        emit(
            &log_tx,
            format!(
                "[cook] invoking fresh-context referee ({}) on hash {} ...",
                opts.referee_driver, prepared_ref.snapshot.short_hash
            ),
        );
        let exec_opts = RefereeExecOptions {
            ws_root: &wt_dir,
            ledger_root: ws_root,
            driver_name: &opts.referee_driver,
            driver: &ref_drv,
            model: opts.referee_model.clone(),
            effort: opts.referee_effort,
            step_timeout: Some(step_dur),
            log_tx: log_tx.as_ref(),
            cancel_rx: cancel_rx.clone(),
            evidence_lock: None,
        };
        let out = match execute_prepared_referee_pass(&prepared_ref, &exec_opts).await {
            Ok(RefereeExecResult::Completed(o)) => o,
            Ok(RefereeExecResult::Cancelled) => {
                emit(&log_tx, "[cook] cancelled during referee step.".into());
                final_phase = CookPhase::Stopped;
                summary = "Cancelled".into();
                break;
            }
            Err(e) => {
                return Err(wrap_driver_err(
                    &opts.referee_driver,
                    opts.referee_model.as_deref(),
                    e,
                ));
            }
        };
        for w in &out.invocation.warnings {
            emit(&log_tx, format!("[warn] {w}"));
        }
        let mut verdict = out.governing_verdict;
        let _ = run_git(&wt_dir, &["add", ".evidence"]).await;
        let _ = run_git(
            &wt_dir,
            &[
                "commit",
                "-m",
                &format!("referee({step_thread}): {verdict} on {target_claim}"),
            ],
        )
        .await;
        if let Ok(head_after_ref) = run_git(&wt_dir, &["rev-parse", "HEAD"]).await {
            last_refereed_sha.insert(target_key.clone(), head_after_ref);
        }
        if out.verdict != out.governing_verdict {
            emit(
                &log_tx,
                format!(
                    "[cook] referee verdict on `{step_thread}/{target_claim}`: {} (governing={})",
                    out.verdict, out.governing_verdict
                ),
            );
        } else {
            emit(
                &log_tx,
                format!("[cook] referee verdict on `{step_thread}/{target_claim}`: {verdict}"),
            );
        }

        let mut second_opinion_ran = false;
        if verdict == RefereeVerdict::Pass
            && let Some((so_name, so_drv)) = second_opinion.as_ref()
        {
            let needs_so = Workspace::load(&wt_dir)
                .ok()
                .and_then(|w| w.load_evidence_strict(&step_thread, &target_claim).ok().flatten())
                .is_some_and(|ev| ev.has_prior_non_precheck_rejection());
            if needs_so {
                if is_cancelled(&cancel_rx) {
                    emit(
                        &log_tx,
                        "[cook] cancelled before second-opinion referee pass.".into(),
                    );
                    final_phase = CookPhase::Stopped;
                    summary = "Cancelled".into();
                    break;
                }
                second_opinion_ran = true;
                let so_effort = opts.second_opinion_effort.unwrap_or(opts.referee_effort);
                notify_phase(
                    &phase_cb,
                    CookPhase::Refereeing,
                    step,
                    &format!("Second opinion ({so_name})"),
                );
                emit(
                    &log_tx,
                    format!(
                        "[cook] card `{step_thread}/{target_claim}` had prior GAP/FAIL; invoking blind second opinion ({so_name}) on hash {} ...",
                        prepared_ref.snapshot.short_hash
                    ),
                );
                let so_exec_opts = RefereeExecOptions {
                    ws_root: &wt_dir,
                    ledger_root: ws_root,
                    driver_name: so_name,
                    driver: so_drv,
                    model: second_opinion_model_norm.clone(),
                    effort: so_effort,
                    step_timeout: Some(step_dur),
                    log_tx: log_tx.as_ref(),
                    cancel_rx: cancel_rx.clone(),
                    evidence_lock: None,
                };
                // Reuse the exact pre-primary blind `&prepared_ref` so the second opinion stays
                // strictly blind to the primary PASS and still sees any `CHECK_MODIFIED` diff.
                let so_out = match execute_prepared_referee_pass(&prepared_ref, &so_exec_opts).await
                {
                    Ok(RefereeExecResult::Completed(o)) => o,
                    Ok(RefereeExecResult::Cancelled) => {
                        emit(
                            &log_tx,
                            "[cook] cancelled during second-opinion referee step.".into(),
                        );
                        final_phase = CookPhase::Stopped;
                        summary = "Cancelled".into();
                        break;
                    }
                    Err(e) => {
                        return Err(wrap_driver_err(
                            so_name,
                            second_opinion_model_norm.as_deref(),
                            e,
                        ));
                    }
                };
                for w in &so_out.invocation.warnings {
                    emit(&log_tx, format!("[warn] {w}"));
                }
                verdict = so_out.governing_verdict;
                let _ = run_git(&wt_dir, &["add", ".evidence"]).await;
                let _ = run_git(
                    &wt_dir,
                    &[
                        "commit",
                        "-m",
                        &format!(
                            "referee({step_thread}): second-opinion {verdict} on {target_claim}"
                        ),
                    ],
                )
                .await;
                if let Ok(head_after_so) = run_git(&wt_dir, &["rev-parse", "HEAD"]).await {
                    last_refereed_sha.insert(target_key.clone(), head_after_so);
                }
                emit(
                    &log_tx,
                    format!(
                        "[cook] second-opinion verdict on `{step_thread}/{target_claim}`: {} (governing={verdict})",
                        so_out.verdict
                    ),
                );
            }
        }

        if verdict == RefereeVerdict::Fail {
            emit(
                &log_tx,
                format!("[cook] HALT: referee returned FAIL on `{step_thread}/{target_claim}`."),
            );
            final_phase = CookPhase::Falsified;
            summary = if second_opinion_ran {
                "Second-opinion referee returned FAIL".into()
            } else {
                "Referee returned FAIL".into()
            };
            break;
        }
        if verdict == RefereeVerdict::Abstain {
            let reason = Workspace::load(&wt_dir)
                .ok()
                .and_then(|w| w.load_evidence_strict(&step_thread, &target_claim).ok().flatten())
                .and_then(|ev| ev.referee)
                .and_then(|r| r.lead_finding(160));
            let prefix = if second_opinion_ran {
                "Second-opinion referee abstained"
            } else {
                "Referee abstained"
            };
            emit(
                &log_tx,
                format!(
                    "[cook] HALT: {prefix} on `{step_thread}/{target_claim}` (human review needed){}.",
                    reason
                        .as_deref()
                        .map(|r| format!(": {r}"))
                        .unwrap_or_default()
                ),
            );
            final_phase = CookPhase::Abstained;
            summary = match reason {
                Some(r) => format!("{prefix}: {r}"),
                None => format!("{prefix} (human review needed)"),
            };
            break;
        }
        let post_ref_eval = Workspace::load(&wt_dir).ok().and_then(|w| {
            let ev = evaluate_workspace(&w);
            ev.card(&step_thread, &target_claim).cloned()
        });
        let still_missing_formal = post_ref_eval
            .as_ref()
            .is_some_and(|st| st.has_direct_missing_formal());
        let still_failed_check = post_ref_eval
            .as_ref()
            .is_some_and(|st| st.has_failed_check);
        if verdict == RefereeVerdict::Pass && !still_missing_formal && !still_failed_check {
            final_phase = CookPhase::Passed;
            summary = if second_opinion_ran {
                "Referee PASS (second opinion confirmed)".into()
            } else {
                "Referee PASS".into()
            };
            if opts.claim.is_some() {
                emit(
                    &log_tx,
                    format!(
                        "[cook] target claim `{step_thread}/{target_claim}` reached RefereedPass; stopping cleanly."
                    ),
                );
                break;
            }
        } else if verdict == RefereeVerdict::Pass {
            final_phase = CookPhase::Gap;
            summary = if still_failed_check {
                "Bound check failed after referee PASS".into()
            } else {
                "Formal thread still missing passing formal_proof check".into()
            };
            emit(
                &log_tx,
                format!("[cook] referee returned PASS on `{step_thread}/{target_claim}`, but {summary}."),
            );
        } else {
            final_phase = CookPhase::Gap;
            summary = if second_opinion_ran {
                "Second-opinion referee GAP".into()
            } else {
                "Referee GAP".into()
            };
        }
        let state_key = (
            step_thread.clone(),
            target_claim.clone(),
            out.snapshot.claim_hash.clone(),
            ref_check_digest,
        );
        if final_phase != CookPhase::Passed && !seen_rejected_states.insert(state_key) {
            emit(
                &log_tx,
                format!(
                    "[cook] stagnation/oscillation detected: `{step_thread}/{target_claim}` returned to previously rejected state {} ({verdict}); stopping early to preserve quota.",
                    out.snapshot.short_hash
                ),
            );
            break;
        }
    }

    emit(
        &log_tx,
        format!(
            "[cook] finished. Inspect with `autocrank cook diff {branch}` (or `autocrank serve` inside {}) and merge via `autocrank cook merge {branch}`.",
            wt_dir.display()
        ),
    );
    Ok(CookOutcome {
        branch: branch.clone(),
        worktree: wt_dir.clone(),
        base_sha: base_sha.clone(),
        final_phase,
        steps_run,
        summary,
    })
    }
    .await;

    if loop_res.is_err()
        || matches!(&loop_res, Ok(o) if o.final_phase == CookPhase::Stopped || o.steps_run == 0)
    {
        cleanup_if_untouched_worktree(ws_root, &wt_dir, &branch, &base_sha, &log_tx).await;
    }
    loop_res
}

/// Remove a cook/swarm worktree and branch if it has zero new commits and zero dirty/untracked files.
/// Never removes worktrees that contain partial edits or commits.
async fn cleanup_if_untouched_worktree(
    ws_root: &Path,
    wt_dir: &Path,
    branch: &str,
    base_sha: &str,
    log_tx: &Option<broadcast::Sender<String>>,
) {
    if !wt_dir.exists() {
        return;
    }
    let wt_head = run_git(wt_dir, &["rev-parse", "HEAD"])
        .await
        .ok()
        .map(|s| s.trim().to_string());
    if wt_head.as_deref() != Some(base_sha) {
        return;
    }
    if !list_porcelain_paths(wt_dir).await.is_empty() {
        return;
    }
    if let Some(wt_str) = wt_dir.to_str() {
        let _ = run_git(ws_root, &["worktree", "remove", "--force", wt_str]).await;
    }
    let _ = run_git(ws_root, &["worktree", "prune"]).await;
    let _ = run_git(ws_root, &["branch", "-D", branch]).await;
    emit(
        log_tx,
        format!("[cook] cleaned up untouched worktree and empty branch `{branch}`."),
    );
}

// ============================================================================
// CLI `autocrank cook diff <branch>` & `autocrank cook merge <branch>`
// ============================================================================

/// Returns true when running inside an automated cook/swarm worker environment (`AUTOCRANK_COOK_WORKER=1`).
pub fn is_cook_worker_env() -> bool {
    std::env::var(crate::drivers::COOK_WORKER_ENV)
        .ok()
        .is_some_and(|v| {
            let t = v.trim();
            !t.is_empty() && t != "0" && !t.eq_ignore_ascii_case("false")
        })
}

#[derive(Debug, Clone)]
pub struct CookBranchInfo {
    pub branch: String,
    pub branch_ref: String,
    pub branch_sha: String,
    pub merge_base: String,
    pub commits_ahead: usize,
    /// Linked worktree path eligible for cleanup (ONLY when strictly inside `.autocrank-worktrees/`).
    pub linked_worktree: Option<PathBuf>,
    /// True if ANY linked worktree checked out on `branch` (inside or outside `.autocrank-worktrees/`) has uncommitted changes.
    pub linked_worktree_dirty: bool,
    pub dirty_worktree_path: Option<PathBuf>,
    pub touched_cards: Vec<(String, String)>,
    pub touched_threads: Vec<String>,
    pub changed_paths: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub struct CookBranchCardSummary {
    pub thread: String,
    pub card: String,
    pub deleted: bool,
    pub statement_changed: bool,
    pub referee_summary: Option<String>,
    pub checks_summary: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CookBranchInspection {
    pub info: CookBranchInfo,
    pub drift_reasons: Vec<String>,
    pub evidence_tampering: Vec<String>,
    pub card_summaries: Vec<CookBranchCardSummary>,
    pub diff_stat: String,
    pub full_diff: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CookMergeOutcome {
    pub message: String,
    pub accepted_revisions: Vec<(String, String)>,
    pub kept_branch: bool,
}

fn parse_card_path(path: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix("threads/")?;
    let (thread, tail) = rest.split_once("/cards/")?;
    if thread.is_empty() || thread.contains('/') || tail.contains('/') {
        return None;
    }
    let card = tail.strip_suffix(".md")?;
    if card.is_empty() {
        return None;
    }
    Some((thread.to_string(), card.to_string()))
}

fn parse_thread_from_path(path: &str) -> Option<String> {
    let rest = path.strip_prefix("threads/")?;
    let (thread, _) = rest.split_once('/')?;
    if thread.is_empty() {
        None
    } else {
        Some(thread.to_string())
    }
}

/// Validate a local branch target and collect commits, worktree status, and touched cards/paths
/// via `git diff --name-status <merge_base>..refs/heads/<branch>`.
pub async fn validate_cook_branch_target(ws_root: &Path, branch: &str) -> Result<CookBranchInfo> {
    let branch = branch.trim();
    if branch.is_empty() || branch.starts_with('-') {
        bail!("invalid branch name `{branch}`");
    }
    if let Ok(cur_branch) = run_git(ws_root, &["symbolic-ref", "--short", "HEAD"]).await
        && cur_branch == branch
    {
        bail!(
            "branch `{branch}` is currently checked out as HEAD; switch to your main branch before diffing/merging it"
        );
    }

    let branch_ref = format!("refs/heads/{branch}");
    let branch_sha = run_git(ws_root, &["rev-parse", "--verify", &branch_ref])
        .await
        .with_context(|| format!("unknown local branch `{branch}`"))?;
    let merge_base = run_git(ws_root, &["merge-base", "HEAD", &branch_ref])
        .await
        .with_context(|| format!("branch `{branch}` shares no common ancestor with HEAD"))?;
    let commits_ahead = run_git(
        ws_root,
        &["rev-list", "--count", &format!("HEAD..{branch_ref}")],
    )
    .await
    .ok()
    .and_then(|s| s.trim().parse::<usize>().ok())
    .unwrap_or(0);

    // Inspect linked worktrees safely using canonical path containment (never match `ws_root`).
    let canon_root = std::fs::canonicalize(ws_root).ok();
    let mut linked_worktree: Option<PathBuf> = None;
    let mut linked_worktree_dirty = false;
    let mut dirty_worktree_path: Option<PathBuf> = None;
    if let Ok(porcelain) = run_git_raw_stdout(ws_root, &["worktree", "list", "--porcelain"]).await {
        let mut cur_path: Option<PathBuf> = None;
        let mut cur_branch: Option<String> = None;
        let flush = |p: PathBuf, br: Option<String>, out: &mut Vec<PathBuf>| {
            if br.as_deref() == Some(branch_ref.as_str()) {
                let is_main_root = canon_root
                    .as_ref()
                    .zip(std::fs::canonicalize(&p).ok().as_ref())
                    .is_some_and(|(a, b)| a == b);
                if !is_main_root {
                    out.push(p);
                }
            }
        };
        let mut matching_wts: Vec<PathBuf> = Vec::new();
        for line in porcelain.lines() {
            if line.trim().is_empty() {
                if let Some(p) = cur_path.take() {
                    flush(p, cur_branch.take(), &mut matching_wts);
                }
            } else if let Some(rest) = line.strip_prefix("worktree ") {
                cur_path = Some(PathBuf::from(rest.trim()));
            } else if let Some(rest) = line.strip_prefix("branch ") {
                cur_branch = Some(rest.trim().to_string());
            }
        }
        if let Some(p) = cur_path.take() {
            flush(p, cur_branch.take(), &mut matching_wts);
        }

        for wt_p in matching_wts {
            let is_dirty = run_git_raw_stdout(&wt_p, &["status", "--porcelain", "-uall"])
                .await
                .ok()
                .is_some_and(|s| !s.trim().is_empty());
            if is_dirty {
                linked_worktree_dirty = true;
                if dirty_worktree_path.is_none() {
                    dirty_worktree_path = Some(wt_p.clone());
                }
            }
            if linked_worktree.is_none()
                && crate::swarm::is_strictly_inside_autocrank_worktrees(ws_root, &wt_p)
            {
                linked_worktree = Some(wt_p);
            }
        }
    }

    let ns_raw = run_git_raw_stdout(
        ws_root,
        &[
            "diff",
            "--name-status",
            &format!("{merge_base}..{branch_ref}"),
        ],
    )
    .await
    .unwrap_or_default();
    let mut touched_cards_set: std::collections::BTreeSet<(String, String)> =
        std::collections::BTreeSet::new();
    let mut touched_threads_set: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    let mut changed_paths: Vec<(String, String)> = Vec::new();

    for line in ns_raw.lines() {
        let mut cols = line.split('\t');
        let Some(status) = cols.next() else {
            continue;
        };
        let Some(path1) = cols.next() else {
            continue;
        };
        let path2 = cols.next();
        let primary = path2.unwrap_or(path1);
        changed_paths.push((status.to_string(), primary.to_string()));
        for p in [Some(path1), path2].into_iter().flatten() {
            if let Some(tc) = parse_card_path(p) {
                touched_threads_set.insert(tc.0.clone());
                touched_cards_set.insert(tc);
            } else if let Some(th) = parse_thread_from_path(p) {
                touched_threads_set.insert(th);
            }
        }
    }

    Ok(CookBranchInfo {
        branch: branch.to_string(),
        branch_ref,
        branch_sha,
        merge_base,
        commits_ahead,
        linked_worktree,
        linked_worktree_dirty,
        dirty_worktree_path,
        touched_cards: touched_cards_set.into_iter().collect(),
        touched_threads: touched_threads_set.into_iter().collect(),
        changed_paths,
    })
}

fn excerpt_receipt_eq(a: &ExcerptVerifyReceipt, b: &ExcerptVerifyReceipt) -> bool {
    a == b
}

fn human_only_statement_history(ev: &EvidenceFile) -> Vec<&StatementHistoryEntry> {
    ev.statement_history
        .iter()
        .filter(|e| {
            matches!(
                e.action,
                StatementAction::Lock
                    | StatementAction::Relock
                    | StatementAction::Unlock
                    | StatementAction::AcceptedRevision
            )
        })
        .collect()
}

/// Detect unauthorized mutations to human-only `.evidence/` fields (`human_signoff`,
/// `waived_referee_gap_hash`, `locked_statement_hash`, human `statement_history` actions,
/// or non-`OpenedTexExact` excerpt verification receipts) on `merge_base..branch_ref`.
pub async fn detect_unauthorized_evidence_tampering(
    ws_root: &Path,
    merge_base: &str,
    branch_ref: &str,
) -> Result<Vec<String>> {
    let mut findings = Vec::new();
    let ns_raw = run_git_raw_stdout(
        ws_root,
        &[
            "diff",
            "--name-status",
            &format!("{merge_base}..{branch_ref}"),
            "--",
            ".evidence",
        ],
    )
    .await
    .unwrap_or_default();

    for line in ns_raw.lines() {
        let mut cols = line.split('\t');
        let Some(status) = cols.next() else {
            continue;
        };
        let Some(path1) = cols.next() else {
            continue;
        };
        let path2 = cols.next();
        let rel = path2.unwrap_or(path1);

        if status.starts_with('D') {
            findings.push(format!("Evidence file `{path1}` was deleted on branch"));
            continue;
        }
        if let Some(rest) = rel.strip_prefix(".evidence/_excerpts/")
            && Path::new(rest)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            let base_raw = run_git_raw_stdout(ws_root, &["show", &format!("{merge_base}:{rel}")])
                .await
                .ok();
            let branch_raw = run_git_raw_stdout(ws_root, &["show", &format!("{branch_ref}:{rel}")])
                .await
                .ok();
            let base_rec = base_raw
                .as_deref()
                .and_then(|s| serde_json::from_str::<ExcerptVerifyReceipt>(s).ok());
            let branch_rec = match branch_raw.as_deref() {
                None => {
                    findings.push(format!("Excerpt receipt `{rel}` is missing on branch"));
                    continue;
                }
                Some(s) => match serde_json::from_str::<ExcerptVerifyReceipt>(s) {
                    Ok(r) => r,
                    Err(e) => {
                        findings.push(format!("Unparseable excerpt receipt `{rel}`: {e}"));
                        continue;
                    }
                },
            };
            let unchanged = base_rec
                .as_ref()
                .is_some_and(|b| excerpt_receipt_eq(b, &branch_rec));
            if !unchanged {
                let downgraded_human = base_rec
                    .as_ref()
                    .is_some_and(|b| b.method == ExcerptVerifyMethod::HumanVerified);
                if downgraded_human || branch_rec.method != ExcerptVerifyMethod::OpenedTexExact {
                    findings.push(format!(
                        "Unauthorized change to excerpt verification receipt `{rel}` (only automatic `OpenedTexExact` receipts may originate from a branch)"
                    ));
                }
            }
            continue;
        }
        if let Some(rest) = rel.strip_prefix(".evidence/")
            && !rest.starts_with('_')
            && Path::new(rest)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            let base_ev: EvidenceFile =
                run_git_raw_stdout(ws_root, &["show", &format!("{merge_base}:{rel}")])
                    .await
                    .ok()
                    .and_then(|s| serde_json::from_str(&s).ok())
                    .unwrap_or_default();
            let branch_raw = run_git_raw_stdout(ws_root, &["show", &format!("{branch_ref}:{rel}")])
                .await
                .ok();
            let branch_ev: EvidenceFile = match branch_raw.as_deref() {
                None => {
                    findings.push(format!("Card evidence `{rel}` is missing on branch"));
                    continue;
                }
                Some(s) => match serde_json::from_str(s) {
                    Ok(e) => e,
                    Err(err) => {
                        findings.push(format!("Unparseable card evidence `{rel}`: {err}"));
                        continue;
                    }
                },
            };
            if base_ev.human_signoff != branch_ev.human_signoff {
                findings.push(format!(
                    "Unauthorized change to `human_signoff` (or `waived_referee_gap_hash`) in `{rel}`"
                ));
            }
            if base_ev.locked_statement_hash != branch_ev.locked_statement_hash {
                findings.push(format!(
                    "Unauthorized change to `locked_statement_hash` in `{rel}`"
                ));
            }
            if human_only_statement_history(&base_ev) != human_only_statement_history(&branch_ev) {
                findings.push(format!(
                    "Unauthorized change to human-only `statement_history` actions in `{rel}`"
                ));
            }
            let erased_check_failure = base_ev.check_failure_history.iter().any(|be| {
                !branch_ev
                    .check_failure_history
                    .iter()
                    .any(|ce| ce.same_failure_payload(be))
            });
            if erased_check_failure {
                findings.push(format!(
                    "Unauthorized removal of `check_failure_history` entries in `{rel}`"
                ));
            }
            if base_ev.checks.values().any(|r| !r.passed) {
                let resolved_base_kind = match rest
                    .strip_suffix(".json")
                    .and_then(|s| s.split_once('/'))
                    .map(|(th, cid)| format!("threads/{th}/cards/{cid}.md"))
                {
                    Some(card_rel) => {
                        run_git_raw_stdout(ws_root, &["show", &format!("{merge_base}:{card_rel}")])
                            .await
                            .ok()
                            .and_then(|raw| crate::workspace::split_frontmatter(&raw).ok())
                            .map(|(fm, _)| fm.kind)
                    }
                    None => None,
                };
                for (cid, base_rec) in &base_ev.checks {
                    if base_rec.passed
                        || resolved_base_kind
                            .is_some_and(|k| crate::model::is_dead_end_cx_witness(k, base_rec.kind))
                    {
                        continue;
                    }
                    let base_entry = CheckFailureEntry::from_receipt(base_rec, None, None);
                    let kept_in_checks = branch_ev
                        .checks
                        .get(cid)
                        .is_some_and(|br| !br.passed && base_entry.matches_receipt(br));
                    let kept_in_history = branch_ev
                        .check_failure_history
                        .iter()
                        .any(|e| e.matches_receipt(base_rec));
                    if !kept_in_checks && !kept_in_history {
                        findings.push(format!(
                            "Unauthorized removal of failing check receipt `{cid}` in `{rel}` without preserving it in `check_failure_history`"
                        ));
                    }
                }
            }
        }
    }

    Ok(findings)
}

/// Inspect a cook/swarm branch without mutating the workspace: touched cards, verdicts/checks,
/// integrity drift, `.evidence/` tampering, diffstat, and optional unified diff.
pub async fn inspect_cook_branch(
    ws_root: &Path,
    branch: &str,
    include_full_diff: bool,
) -> Result<CookBranchInspection> {
    let info = validate_cook_branch_target(ws_root, branch).await?;
    let evidence_tampering =
        detect_unauthorized_evidence_tampering(ws_root, &info.merge_base, &info.branch_ref).await?;

    let mut drift_reasons: Vec<String> = Vec::new();
    let mut seen_reasons: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    let mut push_reason = |prefix: Option<&str>, r: String| {
        let formatted = match prefix {
            Some(p) => format!("[{p}] {r}"),
            None => r,
        };
        if seen_reasons.insert(formatted.clone()) {
            drift_reasons.push(formatted);
        }
    };

    let multi_card = info.touched_cards.len() > 1;
    let mut threads_checked: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for (th, cid) in &info.touched_cards {
        threads_checked.insert(th.clone());
        let rep = detect_card_integrity_drift_between(
            ws_root,
            &info.merge_base,
            &info.branch_ref,
            th,
            cid,
        )
        .await?;
        let pref = if multi_card {
            Some(format!("{th}/{cid}"))
        } else {
            None
        };
        for r in rep.reasons {
            push_reason(pref.as_deref(), r);
        }
    }
    // Also audit threads touched without card edits (e.g., convention/check/source-only branches)
    for th in &info.touched_threads {
        if threads_checked.contains(th) {
            continue;
        }
        let rep = detect_card_integrity_drift_between(
            ws_root,
            &info.merge_base,
            &info.branch_ref,
            th,
            "__thread_only__",
        )
        .await?;
        for r in rep.reasons {
            push_reason(None, r);
        }
    }
    // Also audit root-only branches (e.g., only `conventions.toml` or `library/excerpts/` changed)
    if info.touched_cards.is_empty()
        && info.touched_threads.is_empty()
        && !info.changed_paths.is_empty()
    {
        let rep = detect_card_integrity_drift_between(
            ws_root,
            &info.merge_base,
            &info.branch_ref,
            "__root__",
            "__root__",
        )
        .await?;
        for r in rep.reasons {
            push_reason(None, r);
        }
    }

    // Build per-card summaries on the branch
    let mut card_summaries = Vec::new();
    for (th, cid) in &info.touched_cards {
        let rel = format!("threads/{th}/cards/{cid}.md");
        let old_raw = run_git_raw_stdout(ws_root, &["show", &format!("{}:{rel}", info.merge_base)])
            .await
            .ok();
        let now_raw = run_git_raw_stdout(ws_root, &["show", &format!("{}:{rel}", info.branch_ref)])
            .await
            .ok();
        let deleted = old_raw.is_some() && now_raw.is_none();
        let statement_changed = match (old_raw.as_deref(), now_raw.as_deref()) {
            (Some(o), Some(n)) => {
                match (
                    crate::workspace::split_frontmatter(o),
                    crate::workspace::split_frontmatter(n),
                ) {
                    (Ok((ofm, ob)), Ok((nfm, nb))) => {
                        let (os, _, _) = crate::workspace::split_body_sections(&ob);
                        let (ns, _, _) = crate::workspace::split_body_sections(&nb);
                        compute_card_statement_hash(ofm.kind, &os)
                            != compute_card_statement_hash(nfm.kind, &ns)
                    }
                    _ => true,
                }
            }
            _ => false,
        };
        let ev_rel = format!(".evidence/{th}/{cid}.json");
        let branch_ev: Option<EvidenceFile> =
            run_git_raw_stdout(ws_root, &["show", &format!("{}:{ev_rel}", info.branch_ref)])
                .await
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok());
        let referee_summary = branch_ev
            .as_ref()
            .and_then(|e| e.referee.as_ref())
            .map(|r| {
                format!(
                    "{} ({}, hash {})",
                    r.verdict,
                    r.reviewer,
                    &r.claim_hash[..7.min(r.claim_hash.len())]
                )
            });
        let checks_summary = branch_ev
            .as_ref()
            .filter(|e| !e.checks.is_empty())
            .map(|e| {
                let total = e.checks.len();
                let passed = e.checks.values().filter(|c| c.passed).count();
                format!("{passed}/{total} checks passed")
            });
        card_summaries.push(CookBranchCardSummary {
            thread: th.clone(),
            card: cid.clone(),
            deleted,
            statement_changed,
            referee_summary,
            checks_summary,
        });
    }

    let diff_stat = run_git_raw_stdout(
        ws_root,
        &[
            "diff",
            "--stat",
            "--no-color",
            &format!("{}..{}", info.merge_base, info.branch_ref),
        ],
    )
    .await
    .unwrap_or_default();

    let full_diff = if include_full_diff {
        run_git_raw_stdout(
            ws_root,
            &[
                "diff",
                "--no-color",
                &format!("{}..{}", info.merge_base, info.branch_ref),
                "--",
                ".",
                ":(exclude).evidence",
            ],
        )
        .await
        .ok()
    } else {
        None
    };

    Ok(CookBranchInspection {
        info,
        drift_reasons,
        evidence_tampering,
        card_summaries,
        diff_stat,
        full_diff,
    })
}

/// Format a human-readable `autocrank cook diff <branch>` report.
pub fn format_cook_diff_report(insp: &CookBranchInspection) -> String {
    let mut out = String::new();
    let short_sha = &insp.info.branch_sha[..7.min(insp.info.branch_sha.len())];
    let short_mb = &insp.info.merge_base[..7.min(insp.info.merge_base.len())];
    out.push_str(&format!(
        "== Cook branch `{}` ({short_sha}, {} commit(s) ahead of HEAD, merge-base {short_mb}) ==\n",
        insp.info.branch, insp.info.commits_ahead
    ));
    if let Some(ref wt) = insp.info.linked_worktree {
        out.push_str(&format!(
            "Worktree: {} ({})\n",
            wt.display(),
            if insp.info.linked_worktree_dirty {
                "DIRTY"
            } else {
                "clean"
            }
        ));
    } else if insp.info.linked_worktree_dirty
        && let Some(ref dwt) = insp.info.dirty_worktree_path
    {
        out.push_str(&format!("External worktree: {} (DIRTY)\n", dwt.display()));
    }

    if !insp.card_summaries.is_empty() {
        out.push_str("\nTouched cards:\n");
        for cs in &insp.card_summaries {
            let mut tags = Vec::new();
            if cs.deleted {
                tags.push("DELETED".to_string());
            }
            if cs.statement_changed {
                tags.push("statement changed".to_string());
            }
            if let Some(ref r) = cs.referee_summary {
                tags.push(format!("referee: {r}"));
            }
            if let Some(ref c) = cs.checks_summary {
                tags.push(c.clone());
            }
            let detail = if tags.is_empty() {
                "no receipts on branch".to_string()
            } else {
                tags.join(" | ")
            };
            out.push_str(&format!("  - {}/{}: {detail}\n", cs.thread, cs.card));
        }
    }

    if !insp.evidence_tampering.is_empty() {
        out.push_str("\n[BLOCKED] Unauthorized `.evidence/` tampering detected:\n");
        for t in &insp.evidence_tampering {
            out.push_str(&format!("  ! {t}\n"));
        }
    }
    if !insp.drift_reasons.is_empty() {
        out.push_str("\n[DRIFT] Integrity drift findings (requires `--accept-drift` to merge):\n");
        for r in &insp.drift_reasons {
            out.push_str(&format!("  - {r}\n"));
        }
    } else if insp.evidence_tampering.is_empty() {
        out.push_str(
            "\nIntegrity check: clean (no statement, convention, source, or check drift).\n",
        );
    }

    if !insp.diff_stat.trim().is_empty() {
        out.push_str("\nDiffstat:\n");
        out.push_str(insp.diff_stat.trim_end());
        out.push('\n');
    }
    if let Some(ref patch) = insp.full_diff
        && !patch.trim().is_empty()
    {
        out.push_str("\nPatch (excluding `.evidence/`):\n");
        out.push_str(patch.trim_end());
        out.push('\n');
    }
    out
}

/// Safely merge a cook/swarm branch into the current workspace with full worker-env,
/// dirty-worktree, tamper, drift, and `AcceptedRevision` provenance gates.
pub async fn merge_cook_branch(
    ws_root: &Path,
    branch: &str,
    accept_drift: bool,
    keep_branch: bool,
) -> Result<CookMergeOutcome> {
    if is_cook_worker_env() {
        bail!(
            "refusing to run `autocrank cook merge` inside an automated cook/swarm worker (`{}=1`)",
            crate::drivers::COOK_WORKER_ENV
        );
    }

    let insp = inspect_cook_branch(ws_root, branch, false).await?;
    if insp.info.linked_worktree_dirty {
        let wt_desc = insp
            .info
            .dirty_worktree_path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| branch.to_string());
        bail!(
            "linked worktree `{wt_desc}` for branch `{branch}` has uncommitted changes; commit or discard them before merging"
        );
    }
    if !insp.evidence_tampering.is_empty() {
        let details = insp.evidence_tampering.join("; ");
        bail!(
            "refusing to merge `{branch}` due to unauthorized `.evidence/` tampering (cannot be overridden with `--accept-drift`): {details}"
        );
    }
    if !insp.drift_reasons.is_empty() && !accept_drift {
        let details = insp
            .drift_reasons
            .iter()
            .map(|r| format!("  - {r}"))
            .collect::<Vec<_>>()
            .join("\n");
        bail!(
            "refusing to merge `{branch}` due to {} integrity drift finding(s):\n{details}\nInspect with `autocrank cook diff {branch}` and re-run with `--accept-drift` to confirm.",
            insp.drift_reasons.len()
        );
    }

    // Snapshot pre-land statement hashes on touched cards so any accepted statement revision
    // is recorded in `.evidence/<thread>/<card>.json` after landing.
    let mut pre_sh_map: BTreeMap<(String, String), String> = BTreeMap::new();
    if let Ok(ws_pre) = Workspace::load(ws_root) {
        for (th, cid) in &insp.info.touched_cards {
            if let Some(doc) = ws_pre.card(th, cid) {
                pre_sh_map.insert(
                    (th.clone(), cid.clone()),
                    compute_card_statement_hash(doc.frontmatter.kind, &doc.statement_section),
                );
            }
        }
    }

    let landed_msg = match crate::swarm::land_branch_into_workspace_with_options(
        ws_root,
        &insp.info.branch,
        insp.info.linked_worktree.as_deref(),
        keep_branch,
    )
    .await?
    {
        crate::swarm::LandResult::Landed(msg) => msg,
        crate::swarm::LandResult::Conflict(reason) => {
            bail!(
                "merge conflict (workspace left clean, branch `{}` preserved): {reason}",
                insp.info.branch
            );
        }
    };

    let mut accepted_revisions = Vec::new();
    if !pre_sh_map.is_empty()
        && let Ok(ws_post) = Workspace::load(ws_root)
    {
        let landed_sha = run_git(ws_root, &["rev-parse", "HEAD"]).await.ok();
        let mut updated_ev_paths = Vec::new();
        for ((th, cid), pre_sh) in pre_sh_map {
            if let Some(doc_post) = ws_post.card(&th, &cid) {
                let post_sh = compute_card_statement_hash(
                    doc_post.frontmatter.kind,
                    &doc_post.statement_section,
                );
                if post_sh != pre_sh {
                    ws_post.update_evidence_strict(&th, &cid, |ev| {
                        ev.append_statement_history(StatementHistoryEntry {
                            from_statement_hash: Some(pre_sh),
                            to_statement_hash: post_sh,
                            recorded_at: chrono::Utc::now(),
                            action: StatementAction::AcceptedRevision,
                            reason: Some(format!(
                                "Branch `{}` merged via `autocrank cook merge --accept-drift`",
                                insp.info.branch
                            )),
                            fidelity: None,
                            git_sha: landed_sha.clone(),
                        });
                        Ok(())
                    })?;
                    updated_ev_paths.push(format!(".evidence/{th}/{cid}.json"));
                    accepted_revisions.push((th, cid));
                }
            }
        }
        if !updated_ev_paths.is_empty() {
            let mut add_args: Vec<&str> = vec!["add", "--"];
            for p in &updated_ev_paths {
                add_args.push(p.as_str());
            }
            run_git(ws_root, &add_args).await?;
            let cards_lbl: Vec<String> = accepted_revisions
                .iter()
                .map(|(t, c)| format!("{t}/{c}"))
                .collect();
            let commit_msg = format!(
                "Record accepted statement revision(s) for {} from `{}`",
                cards_lbl.join(", "),
                insp.info.branch
            );
            run_git(ws_root, &["commit", "-m", &commit_msg]).await?;
        }
    }

    Ok(CookMergeOutcome {
        message: landed_msg,
        accepted_revisions,
        kept_branch: keep_branch,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_stray_out_of_scope_files_while_allowing_card_and_checks() {
        let changed = vec![
            "threads/main/cards/c1.md".to_string(),
            "threads/main/checks/test_c1.py".to_string(),
            "threads/main/notes/stray_draft.md".to_string(),
            "threads/main/cards/other.md".to_string(),
            "threads/main/routes.toml".to_string(),
            "library/excerpts/kott5/lem-1.md".to_string(),
            "tmp_scratch.txt".to_string(),
        ];
        let stray = detect_out_of_scope_files(
            &changed,
            "main",
            "c1",
            &["checks/test_c1.py".to_string()],
            None,
            &[],
        );
        assert_eq!(
            stray,
            vec![
                "threads/main/notes/stray_draft.md".to_string(),
                "threads/main/cards/other.md".to_string(),
                "tmp_scratch.txt".to_string(),
            ]
        );
    }

    #[test]
    fn detects_protected_other_card_formal_and_check_files() {
        let changed = vec![
            "threads/t1/cards/c2.md".to_string(),
            "threads/t1/formal/Card2.lean".to_string(),
            "threads/t1/formal/Card2Helper.lean".to_string(),
            "threads/t1/formal/UpstreamCard1.lean".to_string(),
            "threads/t1/checks/test_card1.py".to_string(),
        ];
        let protected = vec![
            "threads/t1/formal/UpstreamCard1.lean".to_string(),
            "threads/t1/checks/test_card1.py".to_string(),
        ];
        let stray = detect_out_of_scope_files(
            &changed,
            "t1",
            "c2",
            &["formal/Card2.lean".to_string()],
            None,
            &protected,
        );
        assert_eq!(
            stray,
            vec![
                "threads/t1/formal/UpstreamCard1.lean".to_string(),
                "threads/t1/checks/test_card1.py".to_string(),
            ]
        );
    }

    #[test]
    fn parse_porcelain_z_handles_untracked_tracked_spaces_and_renames() {
        let raw = " M threads/t1/cards/c1.md\0?? rewrite.py\0?? dir/file with space.txt\0R  new name.md\0old name.md\0";
        let entries = parse_porcelain_z(raw);
        assert_eq!(
            entries,
            vec![
                PorcelainEntry {
                    path: "threads/t1/cards/c1.md".into(),
                    orig_path: None,
                    untracked: false,
                },
                PorcelainEntry {
                    path: "rewrite.py".into(),
                    orig_path: None,
                    untracked: true,
                },
                PorcelainEntry {
                    path: "dir/file with space.txt".into(),
                    orig_path: None,
                    untracked: true,
                },
                PorcelainEntry {
                    path: "new name.md".into(),
                    orig_path: Some("old name.md".into()),
                    untracked: false,
                },
            ]
        );
    }

    #[test]
    fn stage_and_commit_excludes_stray_untracked_files_but_commits_in_scope_changes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Target", CardKind::Claim).unwrap();

        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["add", "-A"]);
        git(&["commit", "-m", "initial"]);

        let ws0 = Workspace::load(root).unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\n+++\n\n## Statement\n\nUpdated statement.\n\n## Proof\n\nUpdated proof.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/checks/test_new.py"),
            "assert 1 + 1 == 2\n",
        )
        .unwrap();
        std::fs::write(root.join("rewrite.py"), "print('stray helper')\n").unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let (tx, mut rx) = broadcast::channel::<String>(16);
        rt.block_on(async {
            let ws_post = Workspace::load(root).ok();
            stage_and_commit_worker_changes(
                root,
                "t1",
                "c1",
                "develop",
                "cook(t1): develop c1",
                &ws0,
                ws_post.as_ref(),
                &Some(tx),
            )
            .await;
        });

        let committed = git(&["show", "--name-only", "--pretty=format:", "HEAD"]);
        assert!(
            committed.contains("threads/t1/cards/c1.md"),
            "expected modified card committed, got:\n{committed}"
        );
        assert!(
            committed.contains("threads/t1/checks/test_new.py"),
            "expected in-scope untracked check committed, got:\n{committed}"
        );
        assert!(
            !committed.contains("rewrite.py"),
            "stray untracked file must NOT be committed, got:\n{committed}"
        );
        assert!(root.join("rewrite.py").is_file());

        let mut logs = Vec::new();
        while let Ok(l) = rx.try_recv() {
            logs.push(l);
        }
        assert!(
            logs.iter()
                .any(|l| l.contains("left out-of-scope untracked file(s) unstaged: rewrite.py")),
            "expected unstaged stray warning, got: {logs:?}"
        );
    }

    #[test]
    fn stage_and_commit_reverts_tracked_stray_and_out_of_scope_renames() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Target", CardKind::Claim).unwrap();
        crate::workspace::create_card(root, "t1", "other", "Other", CardKind::Claim).unwrap();
        crate::workspace::create_card(root, "t1", "moved", "Moved", CardKind::Claim).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["add", "-A"]);
        git(&["commit", "-m", "initial"]);

        let orig_other = std::fs::read_to_string(root.join("threads/t1/cards/other.md")).unwrap();
        let orig_moved = std::fs::read_to_string(root.join("threads/t1/cards/moved.md")).unwrap();
        let ws0 = Workspace::load(root).unwrap();

        // Worker edits target card + legitimate formal helper, pre-stages an out-of-scope card,
        // and tries to `git mv` another card into `checks/`.
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\n+++\n\n## Statement\n\nUpdated.\n\n## Proof\n\nDone.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/formal/Helper.lean"),
            "theorem h : True := trivial\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/other.md"),
            "TAMPERED OTHER CARD\n",
        )
        .unwrap();
        git(&["add", "threads/t1/cards/other.md"]);
        git(&[
            "mv",
            "threads/t1/cards/moved.md",
            "threads/t1/checks/stolen.md",
        ]);

        let rt = tokio::runtime::Runtime::new().unwrap();
        let (tx, _rx) = broadcast::channel::<String>(16);
        rt.block_on(async {
            let ws_post = Workspace::load(root).ok();
            stage_and_commit_worker_changes(
                root,
                "t1",
                "c1",
                "develop",
                "cook(t1): develop c1",
                &ws0,
                ws_post.as_ref(),
                &Some(tx),
            )
            .await;
        });

        let committed = git(&["show", "--name-only", "--pretty=format:", "HEAD"]);
        assert!(committed.contains("threads/t1/cards/c1.md"));
        assert!(committed.contains("threads/t1/formal/Helper.lean"));
        assert!(
            !committed.contains("threads/t1/cards/other.md"),
            "pre-staged stray card must NOT be committed:\n{committed}"
        );
        assert!(
            !committed.contains("threads/t1/cards/moved.md")
                && !committed.contains("threads/t1/checks/stolen.md"),
            "out-of-scope rename must NOT be committed:\n{committed}"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("threads/t1/cards/other.md")).unwrap(),
            orig_other,
            "tracked stray card must be reverted on disk"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("threads/t1/cards/moved.md")).unwrap(),
            orig_moved,
            "renamed out-of-scope card must be restored on disk"
        );
        assert!(
            !root.join("threads/t1/checks/stolen.md").exists(),
            "stolen rename destination must be removed"
        );
    }

    #[test]
    fn sources_toml_provenance_laundering_and_card_drift_are_detected() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        std::fs::write(
            root.join("conventions.toml"),
            "[symbols.base_f]\nsymbol = \"$F$\"\ndefinition = \"Base field.\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/sources.toml"),
            "[sources.preprint1]\ncitation = \"Draft paper\"\nprovenance = \"unrefereed_preprint\"\n",
        )
        .unwrap();
        std::fs::write(root.join("threads/t1/checks/c1.sh"), "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\nconventions = [\"base_f\"]\n[[checks]]\nid = \"chk1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $f(n) > 0$.\n\n## Proof\n\nDirect proof.\n",
        )
        .unwrap();

        let git = |args: &[&str]| -> String {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).to_string()
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        git(&["add", "-A"]);
        git(&["commit", "-m", "init"]);
        let base_sha = git(&["rev-parse", "HEAD"]).trim().to_string();

        let rt = tokio::runtime::Runtime::new().unwrap();

        // 1. Provenance laundering in threads/t1/sources.toml is rejected & reverted
        std::fs::write(
            root.join("threads/t1/sources.toml"),
            "[sources.preprint1]\ncitation = \"Draft paper\"\nprovenance = \"opened_tex\"\n",
        )
        .unwrap();
        let err = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
            .unwrap_err();
        assert!(err.to_string().contains("threads/t1/sources.toml"));
        assert!(
            std::fs::read_to_string(root.join("threads/t1/sources.toml"))
                .unwrap()
                .contains("unrefereed_preprint")
        );

        // 2. Pure proof edit + disjoint new thread convention does NOT trigger drift
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\nconventions = [\"base_f\"]\n[[checks]]\nid = \"chk1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $f(n) > 0$.\n\n## Proof\n\nDirect proof with extra clarifying step.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/conventions.toml"),
            "[symbols.local_k]\nsymbol = \"$k$\"\ndefinition = \"Helper index.\"\n",
        )
        .unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-m", "clean proof edit"]);
        let clean = rt
            .block_on(detect_card_integrity_drift(root, &base_sha, "t1", "c1"))
            .unwrap();
        assert!(
            clean.reasons.is_empty(),
            "expected zero drift on clean proof + disjoint convention, got {:?}",
            clean.reasons
        );

        // 3. Draft excerpt fabrication + convention shadowing + helper shadowing all trigger drift
        std::fs::create_dir_all(root.join("library/excerpts/p1")).unwrap();
        std::fs::write(
            root.join("library/excerpts/p1/magic.md"),
            "+++\ntitle = \"Magic\"\nstatus = \"draft\"\n+++\n\nAsserts theorem.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/conventions.toml"),
            "[symbols.local_k]\nsymbol = \"$k$\"\ndefinition = \"Helper index.\"\n\n[symbols.base_f]\nsymbol = \"$F$\"\ndefinition = \"Redefined shadow field.\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/checks/sympy.py"),
            "# shadowing helper\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\nconventions = [\"base_f\"]\nsources = [\"p1#magic\"]\n[[checks]]\nid = \"chk1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 2$, $f(n) > 0$.\n\n## Proof\n\nBy magic.\n",
        )
        .unwrap();
        git(&["add", "-A"]);
        git(&["commit", "-m", "sneaky drift"]);
        let drift = rt
            .block_on(detect_card_integrity_drift(root, &base_sha, "t1", "c1"))
            .unwrap();
        let joined = drift.reasons.join(" | ");
        assert!(
            joined.contains("Statement text or card kind changed"),
            "{joined}"
        );
        assert!(
            joined.contains("Cited card sources/excerpts changed"),
            "{joined}"
        );
        assert!(
            joined.contains("shadows shared root convention"),
            "{joined}"
        );
        assert!(joined.contains("library/excerpts/"), "{joined}");
        assert!(joined.contains("sympy.py"), "{joined}");
        assert!(
            drift
                .diff
                .as_deref()
                .is_some_and(|d| d.contains("For all $n \\ge 2$"))
        );
    }

    #[test]
    fn cook_allows_check_only_fix_and_halts_aba_oscillation_before_redundant_referee() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
        std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        let chk = root.join("threads/t1/checks/c1.sh");
        std::fs::write(&chk, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&chk, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\n[[checks]]\nid = \"chk1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor every $n \\ge 1$, $h(n) = n$.\n\n## Proof\n\nState A proof by direct definition.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(run_bound_check(&ws0, "t1", "c1", "chk1"))
            .unwrap();
        let ws1 = Workspace::load(root).unwrap();
        crate::referee::record_manual_referee_pass(
            &ws1,
            "t1",
            "c1",
            RefereeVerdict::Gap,
            "seed-ref".into(),
            "Gaps: Strengthen chk1.".into(),
        )
        .unwrap();

        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .output()
                .unwrap();
            assert!(out.status.success());
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test"]);
        git(&["add", "-A"]);
        git(&["commit", "-m", "seed gap"]);

        // 1. Check-script-only fix must NOT false-halt; referee runs and passes
        let dev1 = root.join("dev_check_only.sh");
        std::fs::write(
            &dev1,
            "#!/bin/sh\ncat >/dev/null\nprintf '#!/bin/sh\\necho strengthened\\nexit 0\\n' > threads/t1/checks/c1.sh\nchmod +x threads/t1/checks/c1.sh\n",
        )
        .unwrap();
        let ref_pass = root.join("ref_pass.sh");
        std::fs::write(
            &ref_pass,
            "#!/bin/sh\ncat >/dev/null\nprintf 'VERDICT: PASS\\nPROOF_AUDIT: PASS\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: none\\nSUMMARY: Strengthened check looks solid.\\n'\n",
        )
        .unwrap();

        // 2. A -> B -> A oscillation: step 1 changes proof to State B (gets GAP), step 2 reverts to State A -> must halt BEFORE 2nd referee call!
        let step_counter = root.join("aba_step");
        let ref_counter = root.join("aba_ref_count");
        let dev_aba = root.join("dev_aba.sh");
        std::fs::write(
            &dev_aba,
            format!(
                "#!/bin/sh\ncat >/dev/null\nif [ ! -f \"{sc}\" ]; then\n  echo 1 > \"{sc}\"\n  sed -i 's/State A/State B/' threads/t1/cards/c1.md\nelse\n  sed -i 's/State B/State A/' threads/t1/cards/c1.md\nfi\n",
                sc = step_counter.display()
            ),
        )
        .unwrap();
        let ref_gap = root.join("ref_gap.sh");
        std::fs::write(
            &ref_gap,
            format!(
                "#!/bin/sh\ncat >/dev/null\necho 1 >> \"{rc}\"\nprintf 'VERDICT: GAP\\nPROOF_AUDIT: FAIL\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: [P:1] \"State B proof by direct definition.\" still missing step.\\nSUMMARY: Gap.\\n'\n",
                rc = ref_counter.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&dev1, &ref_pass, &dev_aba, &ref_gap] {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
        std::fs::write(
            root.join("drivers.toml"),
            format!(
                "[drivers.dev-chk]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n[drivers.ref-pass]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n[drivers.dev-aba]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n[drivers.ref-gap]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
                dev1.display(),
                ref_pass.display(),
                dev_aba.display(),
                ref_gap.display(),
            ),
        )
        .unwrap();

        let out1 = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 2,
                    step_timeout_secs: 30,
                    dev_driver: "dev-chk".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(out1.final_phase, CookPhase::Passed);

        let out2 = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 4,
                    step_timeout_secs: 30,
                    dev_driver: "dev-aba".into(),
                    referee_driver: "ref-gap".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(out2.final_phase, CookPhase::Gap);
        assert_eq!(out2.steps_run, 2, "must halt on step 2 when reverting to A");
        let ref_calls = std::fs::read_to_string(&ref_counter)
            .unwrap_or_default()
            .lines()
            .count();
        assert_eq!(
            ref_calls, 1,
            "must NOT pay for a redundant referee pass on revisited state A"
        );
    }

    #[test]
    fn cook_second_opinion_triggers_only_after_prior_rejection_and_attributes_errors() {
        let rt = tokio::runtime::Runtime::new().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
        std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        let chk_sh = root.join("threads/t1/checks/c1.sh");
        std::fs::write(&chk_sh, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&chk_sh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let card = root.join("threads/t1/cards/c1.md");
        std::fs::write(
            &card,
            "+++\ntitle = \"Target\"\n[[checks]]\nid = \"sh1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying both sides by $n > 0$ yields $n^2 \\ge n$ immediately.\n",
        )
        .unwrap();
        let ws_init = Workspace::load(root).unwrap();
        rt.block_on(run_bound_check(&ws_init, "t1", "c1", "sh1"))
            .unwrap();

        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git(&["init"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["add", "."]);
        git(&["commit", "-m", "init"]);

        let dev_fix = dir.path().join("dev_fix.sh");
        let ref_pass = dir.path().join("ref_pass.sh");
        let so_gap = dir.path().join("so_gap.sh");
        let so_pass = dir.path().join("so_pass.sh");
        let so_429 = dir.path().join("so_429.sh");
        let so_called = dir.path().join("so_called.log");
        let so_prompt_dump = dir.path().join("so_prompt.txt");

        let write_exe = |p: &Path, body: &str| {
            std::fs::write(p, body).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mut perms = std::fs::metadata(p).unwrap().permissions();
                perms.set_mode(0o755);
                std::fs::set_permissions(p, perms).unwrap();
            }
        };
        write_exe(
            &dev_fix,
            "#!/bin/sh\ncat >/dev/null\nprintf '\\nRefined induction step for all n >= 1.\\n' >> threads/t1/cards/c1.md\n",
        );
        write_exe(
            &ref_pass,
            "#!/bin/sh\ncat >/dev/null\nprintf 'VERDICT: PASS\\nPROOF_AUDIT: PASS\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: none\\nSUMMARY: Primary clean.\\n'\n",
        );
        write_exe(
            &so_gap,
            &format!(
                "#!/bin/sh\ncat > \"{}\"\necho 1 >> \"{}\"\nprintf 'VERDICT: GAP\\nPROOF_AUDIT: GAP\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: [P:1] \"multiplying both sides by $n > 0$\" misses edge case.\\nSUMMARY: Second opinion caught gap.\\n'\n",
                so_prompt_dump.display(),
                so_called.display()
            ),
        );
        write_exe(
            &so_pass,
            &format!(
                "#!/bin/sh\ncat >/dev/null\necho 1 >> \"{}\"\nprintf 'VERDICT: PASS\\nPROOF_AUDIT: PASS\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: none\\nSUMMARY: Second opinion confirmed.\\n'\n",
                so_called.display()
            ),
        );
        write_exe(
            &so_429,
            "#!/bin/sh\ncat >/dev/null\necho 'HTTP 429 rate limit exceeded: quota exhausted' >&2\nexit 1\n",
        );

        std::fs::write(
            root.join("drivers.toml"),
            format!(
                "[drivers.dev-fix]\nkind = \"cli\"\ncmd = [\"{}\"]\n\n[drivers.ref-pass]\nkind = \"cli\"\ncmd = [\"{}\"]\nmodel_family = \"anthropic\"\n\n[drivers.so-gap]\nkind = \"cli\"\ncmd = [\"{}\"]\nmodel_family = \"openai\"\n\n[drivers.so-pass]\nkind = \"cli\"\ncmd = [\"{}\"]\nmodel_family = \"openai\"\n\n[drivers.so-429]\nkind = \"cli\"\ncmd = [\"{}\"]\nmodel_family = \"openai\"\n",
                dev_fix.display(),
                ref_pass.display(),
                so_gap.display(),
                so_pass.display(),
                so_429.display(),
            ),
        )
        .unwrap();

        // 1. Clean first-try card with zero prior GAP/FAIL -> skips second opinion completely.
        let out_clean = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 2,
                    step_timeout_secs: 30,
                    dev_driver: "dev-fix".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: Some("so-gap".into()),
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(out_clean.final_phase, CookPhase::Passed);
        assert!(
            !so_called.exists(),
            "clean first-try PASS must NOT invoke second opinion"
        );

        // 2. Seed a legacy pre-history GAP receipt (referee_history = []) -> second opinion MUST
        // trigger after primary PASS, receive a strictly blind prompt, and hold at CookPhase::Gap!
        let ws0 = Workspace::load(root).unwrap();
        let h0 = evaluate_workspace(&ws0)
            .card("t1", "c1")
            .unwrap()
            .merkle_hash
            .clone();
        let legacy_ev = EvidenceFile {
            referee: Some(RefereeRecord {
                verdict: RefereeVerdict::Gap,
                claim_hash: h0,
                reviewer: "driver:ref-pass".into(),
                driver: Some("ref-pass".into()),
                model: None,
                model_family: Some("anthropic".into()),
                effort: None,
                notes: "Gaps: legacy gap.".into(),
                recorded_at: Utc::now() - chrono::Duration::seconds(60),
                check_file_hashes: BTreeMap::new(),
                unanchored_quote: false,
            }),
            ..Default::default()
        };
        ws0.save_evidence("t1", "c1", &legacy_ev).unwrap();
        git(&["add", ".evidence/t1/c1.json"]);
        git(&["commit", "-m", "seed legacy gap"]);

        let out_gap = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 1,
                    step_timeout_secs: 30,
                    dev_driver: "dev-fix".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: Some("so-gap".into()),
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(
            out_gap.final_phase,
            CookPhase::Gap,
            "second opinion GAP must prevent Passed even at max_steps=1"
        );
        let dumped = std::fs::read_to_string(&so_prompt_dump).unwrap();
        assert!(!dumped.contains("Refereed PASS"));
        assert!(!dumped.contains("current derived state:"));
        let wt_ev = Workspace::load(&out_gap.worktree)
            .unwrap()
            .load_evidence("t1", "c1");
        assert_eq!(wt_ev.referee_passes.len(), 2);
        assert_eq!(wt_ev.referee.as_ref().unwrap().verdict, RefereeVerdict::Gap);
        assert_eq!(wt_ev.referee_history.len(), 3); // legacy GAP + primary PASS + SO GAP

        // 3. Second opinion PASS confirms and commits both passes.
        let out_ok = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 1,
                    step_timeout_secs: 30,
                    dev_driver: "dev-fix".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: Some("so-pass".into()),
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(out_ok.final_phase, CookPhase::Passed);
        let ok_ev = Workspace::load(&out_ok.worktree)
            .unwrap()
            .load_evidence("t1", "c1");
        assert_eq!(ok_ev.referee_passes.len(), 2);

        // 4. Provider error during second opinion wraps DriverStepError with `so-429` (not `ref-pass`).
        let err = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 1,
                    step_timeout_secs: 30,
                    dev_driver: "dev-fix".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: Some("so-429".into()),
                    second_opinion_model: Some("gpt-5.4".into()),
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap_err();
        let dse = err
            .downcast_ref::<DriverStepError>()
            .expect("expected DriverStepError on second-opinion failure");
        assert_eq!(dse.driver, "so-429");
        assert_eq!(dse.model.as_deref(), Some("gpt-5.4"));
    }

    #[cfg(unix)]
    #[test]
    fn cook_halts_immediately_on_referee_abstain_without_retrying() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        let git = |args: &[&str]| {
            let st = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .status()
                .unwrap();
            assert!(st.success(), "git {:?} failed", args);
        };
        crate::workspace::init_workspace(root, "abstain-test", "t1", VerificationMode::Hybrid)
            .unwrap();
        std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        std::fs::write(root.join("threads/t1/checks/c1.sh"), "exit 0\n").unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Abstain target\"\nkind = \"claim\"\n\n[[checks]]\nid = \"ok\"\nrunner = \"sh\"\npath = \"checks/c1.sh\"\nkind = \"falsification\"\n+++\n\n## Statement\nFor all $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\nApply the regularity theorem from the cited external source directly to $n \\ge 1$ to obtain $n^2 - n = n(n-1) \\ge 0$.\n",
        )
        .unwrap();

        let ws_init = Workspace::load(root).unwrap();
        rt.block_on(crate::runners::run_bound_check(&ws_init, "t1", "c1", "ok"))
            .unwrap();
        git(&["init", "-q"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["config", "user.name", "Test User"]);
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "init"]);

        let dev_count = root.join("dev-count");
        let ref_count = root.join("ref-count");
        let dev_bin = root.join("dev.sh");
        let ref_bin = root.join("ref.sh");
        let write_exe = |p: &Path, body: &str| {
            std::fs::write(p, body).unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(p).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(p, perms).unwrap();
        };
        write_exe(
            &dev_bin,
            &format!(
                "#!/bin/sh\ncat >/dev/null\necho 1 >> \"{}\"\n",
                dev_count.display()
            ),
        );
        write_exe(
            &ref_bin,
            &format!(
                "#!/bin/sh\ncat >/dev/null\necho 1 >> \"{}\"\nprintf 'VERDICT: ABSTAIN\\nPROOF_AUDIT: ABSTAIN\\nCHECK_AUDIT: PASS\\nEXCERPT_COVERAGE: ABSTAIN\\nCRITICAL_ERRORS: none\\nGAPS: none\\nABSTAIN_REASON: Cited external excerpt omits required regularity hypothesis.\\nSUMMARY: Needs human inspection of source.\\n'\n",
                ref_count.display()
            ),
        );
        std::fs::write(
            root.join("drivers.toml"),
            format!(
                "[drivers.dev-mock]\nkind = \"cli\"\ncmd = [\"{}\"]\n\n[drivers.ref-abstain]\nkind = \"cli\"\ncmd = [\"{}\"]\n",
                dev_bin.display(),
                ref_bin.display()
            ),
        )
        .unwrap();

        let out = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t1".into(),
                    claim: Some("c1".into()),
                    for_target: None,
                    max_steps: 3,
                    step_timeout_secs: 30,
                    dev_driver: "dev-mock".into(),
                    referee_driver: "ref-abstain".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(out.final_phase, CookPhase::Abstained);
        assert!(
            !dev_count.exists(),
            "cook must halt immediately on ABSTAIN without invoking dev"
        );
        assert_eq!(
            std::fs::read_to_string(&ref_count).unwrap().lines().count(),
            1
        );
        let ev = Workspace::load(&out.worktree)
            .unwrap()
            .load_evidence("t1", "c1");
        assert_eq!(
            ev.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Abstain
        );
    }

    #[test]
    fn cook_diff_and_merge_enforce_drift_tamper_dirty_worktree_and_accepted_revision() {
        use std::fs;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "cook-merge-test", "t1", VerificationMode::Informal)
            .unwrap();
        fs::create_dir_all(root.join("threads/t1/notes")).unwrap();
        fs::write(
            root.join("threads/t1/notes/paper.tex"),
            "\\begin{document}\n\\begin{theorem}\\label{thm:a}A.\\end{theorem}\n\\begin{proof}Proof A.\\end{proof}\n\\begin{theorem}\\label{thm:b}B.\\end{theorem}\n\\begin{proof}Proof B.\\end{proof}\n\\end{document}\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim One\"\nproof_file = \"notes/paper.tex#thm:a\"\n+++\n\n## Statement\n\nOriginal statement for claim one.\n\n## Proof\n\nInitial draft.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c2.md"),
            "+++\ntitle = \"Claim Two\"\nproof_file = \"notes/paper.tex#thm:b\"\n+++\n\n## Statement\n\nStatement two.\n",
        )
        .unwrap();

        let git_sync = |cwd: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(cwd)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git_sync(root, &["init", "-b", "main"]);
        git_sync(root, &["config", "user.name", "Test"]);
        git_sync(root, &["config", "user.email", "test@example.com"]);
        git_sync(root, &["add", "."]);
        git_sync(root, &["commit", "-m", "initial"]);

        let rt = tokio::runtime::Runtime::new().unwrap();

        // 0. Guardrails: reject `-flag`, current HEAD branch `main`, and worktree containment on `ws_root`
        assert!(!crate::swarm::is_strictly_inside_autocrank_worktrees(
            root, root
        ));
        assert!(
            rt.block_on(validate_cook_branch_target(root, "-D"))
                .is_err()
        );
        assert!(
            rt.block_on(validate_cook_branch_target(root, "main"))
                .is_err()
        );

        // 1. Clean proof-only branch in `.autocrank-worktrees/` with dirty check + clean merge + `--keep-branch`
        let wt_clean = root.join(".autocrank-worktrees/cook-t1-clean");
        fs::create_dir_all(root.join(".autocrank-worktrees")).unwrap();
        git_sync(
            root,
            &[
                "worktree",
                "add",
                "-b",
                "cook/t1/clean",
                wt_clean.to_str().unwrap(),
                "HEAD",
            ],
        );
        fs::write(
            wt_clean.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim One\"\nproof_file = \"notes/paper.tex#thm:a\"\n+++\n\n## Statement\n\nOriginal statement for claim one.\n\n## Proof\n\nExpanded rigorous proof body.\n",
        )
        .unwrap();
        git_sync(&wt_clean, &["add", "threads/t1/cards/c1.md"]);
        git_sync(&wt_clean, &["commit", "-m", "expand proof"]);
        // Leave an untracked dirty file in linked worktree -> merge MUST refuse!
        fs::write(wt_clean.join("dirty.md"), "uncommitted").unwrap();
        let dirty_err = rt
            .block_on(merge_cook_branch(root, "cook/t1/clean", false, false))
            .unwrap_err()
            .to_string();
        assert!(
            dirty_err.contains("uncommitted changes"),
            "got: {dirty_err}"
        );
        fs::remove_file(wt_clean.join("dirty.md")).unwrap();

        // Inspect diff & merge with keep_branch = true
        let insp_clean = rt
            .block_on(inspect_cook_branch(root, "cook/t1/clean", true))
            .unwrap();
        assert!(insp_clean.drift_reasons.is_empty());
        assert!(insp_clean.evidence_tampering.is_empty());
        let diff_txt = format_cook_diff_report(&insp_clean);
        assert!(diff_txt.contains("Expanded rigorous proof body."));
        let res_clean = rt
            .block_on(merge_cook_branch(root, "cook/t1/clean", false, true))
            .unwrap();
        assert!(res_clean.kept_branch);
        assert!(
            !wt_clean.exists(),
            "linked worktree inside .autocrank-worktrees should be removed"
        );
        // Branch ref must still exist because keep_branch = true
        let br_check = std::process::Command::new("git")
            .args(["rev-parse", "--verify", "refs/heads/cook/t1/clean"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(br_check.status.success());

        // 2. Branch with unauthorized `.evidence/` human_signoff tampering MUST be blocked even with `--accept-drift`!
        let wt_tamper = root.join(".autocrank-worktrees/cook-t1-tamper");
        git_sync(
            root,
            &[
                "worktree",
                "add",
                "-b",
                "cook/t1/tamper",
                wt_tamper.to_str().unwrap(),
                "HEAD",
            ],
        );
        let ws_t = Workspace::load(&wt_tamper).unwrap();
        let ev_t = EvidenceFile {
            human_signoff: Some(HumanSignoff {
                claim_hash: "deadbeef".into(),
                note: "forged".into(),
                signed_at: chrono::Utc::now(),
                signed_by: None,
                had_override_warnings: Vec::new(),
                waived_referee_gap_hash: None,
            }),
            ..EvidenceFile::default()
        };
        ws_t.save_evidence("t1", "c1", &ev_t).unwrap();
        git_sync(&wt_tamper, &["add", ".evidence"]);
        git_sync(&wt_tamper, &["commit", "-m", "forged signoff"]);
        let tamper_err = rt
            .block_on(merge_cook_branch(root, "cook/t1/tamper", true, false))
            .unwrap_err()
            .to_string();
        assert!(
            tamper_err.contains("unauthorized `.evidence/` tampering"),
            "got: {tamper_err}"
        );

        // 3. Branch with statement drift AND sibling shared `proof_file` drift:
        // blocked without `--accept-drift`, succeeds with `--accept-drift`, and records `AcceptedRevision`!
        let wt_drift = root.join(".autocrank-worktrees/cook-t1-drift");
        git_sync(
            root,
            &[
                "worktree",
                "add",
                "-b",
                "cook/t1/drift",
                wt_drift.to_str().unwrap(),
                "HEAD",
            ],
        );
        fs::write(
            wt_drift.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim One\"\nproof_file = \"notes/paper.tex#thm:a\"\n+++\n\n## Statement\n\nWeakened statement for claim one.\n\n## Proof\n\nExpanded rigorous proof body.\n",
        )
        .unwrap();
        // Also touch sibling thm:b inside shared paper.tex to verify sibling drift detection
        fs::write(
            wt_drift.join("threads/t1/notes/paper.tex"),
            "\\begin{document}\n\\begin{theorem}\\label{thm:a}A.\\end{theorem}\n\\begin{proof}Proof A.\\end{proof}\n\\begin{theorem}\\label{thm:b}B tampered.\\end{theorem}\n\\begin{proof}Proof B.\\end{proof}\n\\end{document}\n",
        )
        .unwrap();
        git_sync(&wt_drift, &["add", "."]);
        git_sync(
            &wt_drift,
            &["commit", "-m", "statement and shared file drift"],
        );

        let drift_err = rt
            .block_on(merge_cook_branch(root, "cook/t1/drift", false, false))
            .unwrap_err()
            .to_string();
        assert!(
            drift_err.contains("Statement text or card kind changed"),
            "got: {drift_err}"
        );
        assert!(
            drift_err.contains("sibling card `t1/c2`"),
            "got: {drift_err}"
        );

        let accepted = rt
            .block_on(merge_cook_branch(root, "cook/t1/drift", true, false))
            .unwrap();
        assert_eq!(
            accepted.accepted_revisions,
            vec![("t1".into(), "c1".into())]
        );
        let ev_post = Workspace::load(root).unwrap().load_evidence("t1", "c1");
        assert!(
            ev_post
                .statement_history
                .iter()
                .any(|e| e.action == StatementAction::AcceptedRevision),
            "expected AcceptedRevision entry in statement_history: {:?}",
            ev_post.statement_history
        );
    }

    #[test]
    fn detect_unauthorized_evidence_tampering_blocks_check_failure_erasure_and_legacy_wipe() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        crate::workspace::init_workspace(root, "cook-tamper-chk", "t1", VerificationMode::Hybrid)
            .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\n$P$.\n\n## Proof\n\nDraft.\n",
        )
        .unwrap();

        let t0 = chrono::DateTime::parse_from_rfc3339("2026-04-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mk_chk = |passed: bool, err: &str, ran_at: chrono::DateTime<Utc>| CheckReceipt {
            check_id: "cx".into(),
            kind: CheckKind::Falsification,
            claim_hash: "H1".into(),
            file_hash: "F1".into(),
            passed,
            exit_code: if passed { 0 } else { 1 },
            duration_ms: 5,
            ran_at,
            stdout_tail: String::new(),
            stderr_tail: err.into(),
            lean_axioms: None,
            lean_signature: None,
            lean_import_hashes: BTreeMap::new(),
            spec_hash: None,
        };

        // Base commit has a legacy failing receipt (checks["cx"].passed = false, empty history).
        let ws0 = Workspace::load(root).unwrap();
        let mut base_ev = EvidenceFile::default();
        base_ev
            .checks
            .insert("cx".into(), mk_chk(false, "counterexample n=4", t0));
        ws0.save_evidence("t1", "c1", &base_ev).unwrap();

        let git_sync = |dir: &Path, args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(dir)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git_sync(root, &["init", "-b", "main"]);
        git_sync(root, &["config", "user.name", "Test"]);
        git_sync(root, &["config", "user.email", "test@example.com"]);
        git_sync(root, &["add", "."]);
        git_sync(root, &["commit", "-m", "base legacy failure"]);

        let rt = tokio::runtime::Runtime::new().unwrap();

        // Branch 1: rogue worker overwrites checks["cx"] with PASS without preserving history -> BLOCKED!
        git_sync(root, &["checkout", "-b", "cook/t1/wipe"]);
        let mut wiped = EvidenceFile::default();
        wiped.checks.insert(
            "cx".into(),
            mk_chk(true, "", t0 + chrono::Duration::seconds(10)),
        );
        ws0.save_evidence("t1", "c1", &wiped).unwrap();
        git_sync(root, &["add", ".evidence"]);
        git_sync(root, &["commit", "-m", "rogue wipe"]);
        let f_wipe = rt
            .block_on(detect_unauthorized_evidence_tampering(
                root,
                "main",
                "cook/t1/wipe",
            ))
            .unwrap();
        assert!(
            f_wipe
                .iter()
                .any(|m| m.contains("without preserving it in `check_failure_history`")),
            "expected legacy wipe to be caught: {f_wipe:?}"
        );

        // Branch 2: legitimate record_check_receipt preserves base failure in history -> ALLOWED!
        git_sync(root, &["checkout", "main"]);
        git_sync(root, &["checkout", "-b", "cook/t1/legit"]);
        let mut legit = base_ev.clone();
        legit.record_check_receipt(
            mk_chk(true, "", t0 + chrono::Duration::seconds(20)),
            CardKind::Claim,
            Some("S2".into()),
            None,
        );
        ws0.save_evidence("t1", "c1", &legit).unwrap();
        git_sync(root, &["add", ".evidence"]);
        git_sync(root, &["commit", "-m", "legit pass preserving failure"]);
        let f_legit = rt
            .block_on(detect_unauthorized_evidence_tampering(
                root,
                "main",
                "cook/t1/legit",
            ))
            .unwrap();
        assert!(
            f_legit.is_empty(),
            "legitimate preserved pass should have zero findings: {f_legit:?}"
        );

        // Branch 3 (based on cook/t1/legit): erasing check_failure_history -> BLOCKED!
        git_sync(root, &["checkout", "-b", "cook/t1/erase-hist"]);
        let mut erased = legit.clone();
        erased.check_failure_history.clear();
        ws0.save_evidence("t1", "c1", &erased).unwrap();
        git_sync(root, &["add", ".evidence"]);
        git_sync(root, &["commit", "-m", "erase history"]);
        let f_erase = rt
            .block_on(detect_unauthorized_evidence_tampering(
                root,
                "cook/t1/legit",
                "cook/t1/erase-hist",
            ))
            .unwrap();
        assert!(
            f_erase
                .iter()
                .any(|m| m.contains("Unauthorized removal of `check_failure_history`")),
            "expected history erasure to be caught: {f_erase:?}"
        );
    }

    #[test]
    fn cook_blocks_and_reverts_unauthorized_lifecycle_mutation() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "lc-guard", "t1", VerificationMode::Informal)
            .unwrap();
        let card_path = root.join("threads/t1/cards/c1.md");
        std::fs::write(
            &card_path,
            "+++\ntitle = \"Active Claim\"\n+++\n\n## Statement\n\n$2 + 2 = 4$.\n\n## Proof\n\nArithmetic.\n",
        )
        .unwrap();

        let git_sync = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git_sync(&["init", "-b", "main"]);
        git_sync(&["config", "user.name", "Test"]);
        git_sync(&["config", "user.email", "test@example.com"]);
        git_sync(&["add", "."]);
        git_sync(&["commit", "-m", "base active card"]);

        let base_sha = String::from_utf8(
            std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string();

        // Worker attempts to park the card in place -> verify_no_role_or_provenance_tampering reverts and bails.
        std::fs::write(
            &card_path,
            "+++\ntitle = \"Active Claim\"\nlifecycle = \"parked\"\n+++\n\n## Statement\n\n$2 + 2 = 4$.\n\n## Proof\n\nArithmetic.\n",
        )
        .unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let err = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("lifecycle") && err.contains("active") && err.contains("parked"),
            "expected lifecycle tamper error, got: {err}"
        );
        let reverted = std::fs::read_to_string(&card_path).unwrap();
        assert!(
            !reverted.contains("lifecycle = \"parked\""),
            "tampered lifecycle should have been reverted:\n{reverted}"
        );

        // Committed lifecycle mutation on a branch is also flagged by detect_card_integrity_drift_between.
        git_sync(&["checkout", "-b", "cook/t1/park-branch"]);
        std::fs::write(
            &card_path,
            "+++\ntitle = \"Active Claim\"\nlifecycle = \"abandoned\"\n+++\n\n## Statement\n\n$2 + 2 = 4$.\n\n## Proof\n\nArithmetic.\n",
        )
        .unwrap();
        git_sync(&["add", "."]);
        git_sync(&["commit", "-m", "abandon card"]);
        let drift = rt
            .block_on(detect_card_integrity_drift_between(
                root,
                "main",
                "cook/t1/park-branch",
                "t1",
                "c1",
            ))
            .unwrap();
        assert!(
            drift
                .reasons
                .iter()
                .any(|r| r.contains("Card lifecycle changed") && r.contains("abandoned")),
            "expected lifecycle drift reason, got {:?}",
            drift.reasons
        );
    }

    #[test]
    fn cook_blocks_and_reverts_provenance_laundering_to_external_ref() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "cook-prov", "t1", VerificationMode::Informal)
            .unwrap();
        let idx_path = root.join("library/index.toml");
        std::fs::create_dir_all(idx_path.parent().unwrap()).unwrap();
        std::fs::write(
            &idx_path,
            "[sources.pre1]\ncitation = \"Draft\"\nprovenance = \"unrefereed_preprint\"\n",
        )
        .unwrap();
        let ts_path = root.join("threads/t1/sources.toml");
        std::fs::write(
            &ts_path,
            "[sources.mem1]\ncitation = \"Memory\"\nprovenance = \"recalled_unverified\"\n",
        )
        .unwrap();

        let git_sync = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };
        git_sync(&["init", "-b", "main"]);
        git_sync(&["config", "user.name", "Test"]);
        git_sync(&["config", "user.email", "test@example.com"]);
        git_sync(&["add", "."]);
        git_sync(&["commit", "-m", "base sources"]);
        let base_sha = String::from_utf8(
            std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string();

        let rt = tokio::runtime::Runtime::new().unwrap();

        // 1. Library index laundering is blocked and reverted
        std::fs::write(
            &idx_path,
            "[sources.pre1]\ncitation = \"Draft\"\nprovenance = \"external_ref\"\n",
        )
        .unwrap();
        let err1 = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
            .unwrap_err()
            .to_string();
        assert!(err1.contains("library/index.toml") && err1.contains("external_ref"));
        assert!(
            std::fs::read_to_string(&idx_path)
                .unwrap()
                .contains("unrefereed_preprint")
        );

        // 2. Thread sources.toml laundering is also blocked and reverted
        std::fs::write(
            &ts_path,
            "[sources.mem1]\ncitation = \"Memory\"\nprovenance = \"external_ref\"\n",
        )
        .unwrap();
        let err2 = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &base_sha))
            .unwrap_err()
            .to_string();
        assert!(err2.contains("sources.toml") && err2.contains("external_ref"));
        assert!(
            std::fs::read_to_string(&ts_path)
                .unwrap()
                .contains("recalled_unverified")
        );

        // 3. Direct card priority mutation is blocked and reverted, and drift flags priority + transcripts
        let card_path = root.join("threads/main/cards/c1.md");
        std::fs::create_dir_all(card_path.parent().unwrap()).unwrap();
        std::fs::write(
            &card_path,
            "+++\ntitle = \"High Claim\"\npriority = \"high\"\n+++\n\n## Statement\n\nStmt.\n\n## Proof\n\nProof.\n",
        )
        .unwrap();
        let tr_path = root.join("library/transcripts/pre1.md");
        std::fs::create_dir_all(tr_path.parent().unwrap()).unwrap();
        std::fs::write(&tr_path, "# Original transcript\n").unwrap();
        git_sync(&["add", "."]);
        git_sync(&["commit", "-m", "add high card and transcript"]);
        let sha2 = String::from_utf8(
            std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["rev-parse", "HEAD"])
                .output()
                .unwrap()
                .stdout,
        )
        .unwrap()
        .trim()
        .to_string();

        std::fs::write(
            &card_path,
            "+++\ntitle = \"High Claim\"\npriority = \"low\"\n+++\n\n## Statement\n\nStmt.\n\n## Proof\n\nProof.\n",
        )
        .unwrap();
        let err3 = rt
            .block_on(verify_no_role_or_provenance_tampering(root, &sha2))
            .unwrap_err()
            .to_string();
        assert!(
            err3.contains("priority"),
            "expected priority tamper error: {err3}"
        );
        assert!(
            std::fs::read_to_string(&card_path)
                .unwrap()
                .contains("priority = \"high\"")
        );

        // Commit priority + transcript edits on a branch to verify `detect_card_integrity_drift_between` catches both
        git_sync(&["checkout", "-b", "cook-drift-test"]);
        std::fs::write(
            &card_path,
            "+++\ntitle = \"High Claim\"\npriority = \"low\"\n+++\n\n## Statement\n\nStmt.\n\n## Proof\n\nProof.\n",
        )
        .unwrap();
        std::fs::write(&tr_path, "# Tampered transcript\n").unwrap();
        git_sync(&["add", "."]);
        git_sync(&["commit", "-m", "drift"]);
        let drift = rt
            .block_on(detect_card_integrity_drift_between(
                root, &sha2, "HEAD", "main", "c1",
            ))
            .expect("expected drift report");
        assert!(
            drift.reasons.iter().any(|r| r.contains("priority")),
            "drift must flag priority change: {:?}",
            drift.reasons
        );
        assert!(
            drift
                .reasons
                .iter()
                .any(|r| r.contains("library/transcripts/")),
            "drift must flag library/transcripts/ change: {:?}",
            drift.reasons
        );
    }

    #[test]
    fn cook_for_walks_cross_thread_cone_and_rejects_dead_or_blocked_targets() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "cook-for", "t1", VerificationMode::Informal)
            .unwrap();
        crate::workspace::create_thread(
            root,
            "t2",
            "Thread Two",
            "Second",
            VerificationMode::Informal,
        )
        .unwrap();

        // Cross-thread cone with identical slug `shared` across `t1` and `t2`, plus unrelated `t1/other`
        std::fs::write(
            root.join("project.toml"),
            "name = \"cook-for\"\n[runners]\nsh = [\"sh\"]\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        std::fs::create_dir_all(root.join("threads/t2/checks")).unwrap();
        std::fs::write(root.join("threads/t1/checks/ok.sh"), "exit 0\n").unwrap();
        std::fs::write(root.join("threads/t2/checks/ok.sh"), "exit 0\n").unwrap();
        std::fs::write(
            root.join("threads/t1/cards/shared.md"),
            "+++\ntitle = \"Upstream Shared\"\n[[checks]]\nid = \"c\"\nkind = \"falsification\"\npath = \"checks/ok.sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $n \\ge 1$.\n\n## Proof\n\nDirect reflexivity of the order relation on positive integers.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/other.md"),
            "+++\ntitle = \"Unrelated High\"\npriority = \"high\"\n+++\n\n## Statement\n\nUnrelated claim.\n\n## Proof\n\nComplete unrelated argument.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t2/cards/shared.md"),
            "+++\ntitle = \"Target Shared\"\ndeps = [\"t1/shared\"]\n[[checks]]\nid = \"c\"\nkind = \"falsification\"\npath = \"checks/ok.sh\"\n+++\n\n## Statement\n\nTarget follows from upstream.\n\n## Proof\n\nFollows immediately from `t1/shared` by monotonicity.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t2/cards/dead-goal.md"),
            "+++\ntitle = \"Dead Goal\"\nkind = \"dead_end\"\n+++\n\n## Approach\n\nTried.\n\n## Obstruction\n\nCounterexample.\n",
        )
        .unwrap();
        // Minimal POSIX shell drivers: dev is a no-op, referee always returns PASS
        let ref_script = root.join("mock_ref.sh");
        std::fs::write(
            &ref_script,
            "#!/bin/sh\ncat >/dev/null\nprintf '```autocrank-verdict\\nverdict: PASS\\nnotes: Verified cleanly.\\n```\\n'\n",
        )
        .unwrap();
        let dev_script = root.join("mock_dev.sh");
        std::fs::write(&dev_script, "#!/bin/sh\ncat >/dev/null\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&ref_script, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::set_permissions(&dev_script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::write(
            root.join("drivers.toml"),
            format!(
                "[drivers.dev-noop]\nkind = \"cli\"\ncmd = [\"sh\", \"{}\"]\n\n[drivers.ref-pass]\nkind = \"cli\"\ncmd = [\"sh\", \"{}\"]\n",
                dev_script.display(),
                ref_script.display()
            ),
        )
        .unwrap();

        let git = |args: &[&str]| {
            let st = std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        git(&["init", "-b", "main"]);
        git(&["config", "user.name", "Tester"]);
        git(&["config", "user.email", "tester@example.org"]);
        git(&["add", "."]);
        git(&["commit", "-m", "seed cone"]);

        let rt = tokio::runtime::Runtime::new().unwrap();
        // 1. DeadEnd target rejected before creating any worktree
        let dead_err = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t2".into(),
                    claim: None,
                    for_target: Some(CardKey::new("t2", "dead-goal")),
                    max_steps: 2,
                    step_timeout_secs: 30,
                    dev_driver: "dev-noop".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap_err()
            .to_string();
        assert!(dead_err.contains("dead_end"), "got: {dead_err}");
        assert!(!root.join(".autocrank-worktrees").exists());

        // 2. Seed passing check receipts so t1/shared and t2/shared go straight from NeedsReferee -> PASS
        let ws0 = Workspace::load(root).unwrap();
        let ev0 = evaluate_workspace(&ws0);
        for (th, cid) in [("t1", "shared"), ("t2", "shared")] {
            let h = ev0.card(th, cid).unwrap().merkle_hash.clone();
            let fh = crate::merkle::sha256_file(&root.join(format!("threads/{th}/checks/ok.sh")))
                .unwrap();
            let mut checks = BTreeMap::new();
            checks.insert(
                "c".into(),
                CheckReceipt {
                    check_id: "c".into(),
                    kind: CheckKind::Falsification,
                    claim_hash: h,
                    file_hash: fh,
                    passed: true,
                    exit_code: 0,
                    stdout_tail: "ok".into(),
                    stderr_tail: String::new(),
                    ran_at: Utc::now(),
                    duration_ms: 1,
                    lean_axioms: None,
                    lean_signature: None,
                    lean_import_hashes: BTreeMap::new(),
                    spec_hash: None,
                },
            );
            ws0.save_evidence(
                th,
                cid,
                &EvidenceFile {
                    checks,
                    ..Default::default()
                },
            )
            .unwrap();
        }
        git(&["add", ".evidence"]);
        git(&["commit", "-m", "seed checks"]);

        // 3. Cook cone for `t2/shared` -> cooks `t1/shared` then `t2/shared`, ignoring high-priority `t1/other`
        let out = rt
            .block_on(run_cook_with_hooks(
                root,
                CookOptions {
                    thread: "t2".into(),
                    claim: None,
                    for_target: Some(CardKey::new("t2", "shared")),
                    max_steps: 4,
                    step_timeout_secs: 30,
                    dev_driver: "dev-noop".into(),
                    referee_driver: "ref-pass".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                },
                None,
                None,
                None,
                None,
            ))
            .unwrap();
        assert_eq!(out.final_phase, CookPhase::Passed);
        assert_eq!(
            out.steps_run, 2,
            "must execute exactly 2 steps (t1/shared then t2/shared)"
        );
        let wt_ws = Workspace::load(&out.worktree).unwrap();
        assert!(wt_ws.load_evidence("t1", "shared").referee.is_some());
        assert!(wt_ws.load_evidence("t2", "shared").referee.is_some());
        assert!(
            wt_ws.load_evidence("t1", "other").referee.is_none(),
            "unrelated high-priority card outside cone must stay untouched"
        );
    }
}
