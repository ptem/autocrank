use super::{emit, run_git, run_git_raw_stdout, stage_and_commit_paths};
use crate::merkle::{compute_card_statement_hash, current_check_file_hashes, sha256_bytes};
use crate::model::*;
use crate::workspace::{ThreadData, Workspace};
use anyhow::{Context, Result, anyhow, bail};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use tokio::process::Command;
use tokio::sync::broadcast;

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
pub(super) fn card_check_state_digest(thread: &ThreadData, claim: &ClaimDoc) -> String {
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

/// Inspect a worktree branch (`base_sha..HEAD`) for security-sensitive drift (including any
/// committed out-of-scope file edits outside `(thread, claim)`) that must pause automated landing
/// for explicit human review (`SwarmCardPhase::ReviewRequired`).
pub async fn detect_card_integrity_drift(
    wt_dir: &Path,
    base_sha: &str,
    thread: &str,
    claim: &str,
) -> Result<CardDriftReport> {
    let mut rep =
        detect_card_integrity_drift_between(wt_dir, base_sha, "HEAD", thread, claim).await?;
    let allowed = vec![(thread.to_string(), claim.to_string())];
    let (oos_reasons, oos_paths) =
        detect_out_of_scope_branch_paths(wt_dir, base_sha, "HEAD", &allowed).await?;
    if !oos_reasons.is_empty() {
        rep.reasons.extend(oos_reasons);
        if rep.diff.is_none() && !oos_paths.is_empty() {
            rep.diff = compute_truncated_git_diff(wt_dir, base_sha, "HEAD", &oos_paths).await;
        }
    }
    Ok(rep)
}

async fn compute_truncated_git_diff(
    repo_dir: &Path,
    base_ref: &str,
    target_ref: &str,
    paths: &[String],
) -> Option<String> {
    if paths.is_empty() {
        return None;
    }
    let mut args: Vec<&str> = vec!["diff", "--no-color", base_ref, target_ref, "--"];
    for p in paths {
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
}

/// Audit all non-`.evidence/` paths changed in `base_ref..target_ref` against `allowed_cards` so
/// committed edits to sibling/upstream `Definition` cards, other threads, `project.toml`,
/// `thread.toml`, agent hooks, or stray files always surface as review-required drift.
pub async fn detect_out_of_scope_branch_paths(
    repo_dir: &Path,
    base_ref: &str,
    target_ref: &str,
    allowed_cards: &[(String, String)],
) -> Result<(Vec<String>, Vec<String>)> {
    let Ok(ns_out) = run_git_raw_stdout(
        repo_dir,
        &[
            "diff",
            "--name-status",
            &format!("{base_ref}..{target_ref}"),
        ],
    )
    .await
    else {
        return Ok((Vec::new(), Vec::new()));
    };

    let mut allowed_threads: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();
    let mut allowed_card_paths: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();
    let mut allowed_proof_files: std::collections::BTreeSet<String> =
        std::collections::BTreeSet::new();

    for (th, cid) in allowed_cards {
        allowed_threads.insert(th.as_str());
        let card_rel = format!("threads/{th}/cards/{cid}.md");
        allowed_card_paths.insert(card_rel.clone());
        for git_ref in [base_ref, target_ref] {
            if let Ok(raw) =
                run_git_raw_stdout(repo_dir, &["show", &format!("{git_ref}:{card_rel}")]).await
                && let Ok((fm, _)) = crate::workspace::split_frontmatter(&raw)
                && let Some(ref pf) = fm.proof_file
            {
                let phys = crate::proof_file::proof_file_path_str(None, pf);
                allowed_proof_files
                    .insert(format!("threads/{th}/{}", phys.trim_start_matches("./")));
            }
        }
    }

    let mut changed_paths: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for line in ns_out.lines() {
        let mut cols = line.split('\t');
        let Some(_status) = cols.next() else {
            continue;
        };
        let Some(p1) = cols.next() else {
            continue;
        };
        let p2 = cols.next();
        if !p1.is_empty() {
            changed_paths.insert(p1.to_string());
        }
        if let Some(dest) = p2
            && !dest.is_empty()
        {
            changed_paths.insert(dest.to_string());
        }
    }

    let mut reasons = Vec::new();
    let mut oos_paths = Vec::new();
    for path in changed_paths {
        // `.evidence/` is audited by `detect_unauthorized_evidence_tampering`.
        // `conventions.toml`, `library/**`, and Lean/Lake configs are audited explicitly by
        // `detect_card_integrity_drift_between`.
        if path.starts_with(".evidence/")
            || path == "conventions.toml"
            || path.starts_with("library/")
            || matches!(
                path.as_str(),
                "lakefile.toml" | "lakefile.lean" | "lean-toolchain"
            )
        {
            continue;
        }
        if allowed_card_paths.contains(&path) || allowed_proof_files.contains(&path) {
            continue;
        }

        let mut in_allowed_thread_scope = false;
        for th in &allowed_threads {
            let th_pref = format!("threads/{th}/");
            if let Some(rest) = path.strip_prefix(&th_pref) {
                if matches!(
                    rest,
                    "conventions.toml"
                        | "sources.toml"
                        | "routes.toml"
                        | "lakefile.toml"
                        | "lakefile.lean"
                        | "lean-toolchain"
                ) || rest.starts_with("checks/")
                    || rest.starts_with("formal/")
                {
                    in_allowed_thread_scope = true;
                    break;
                }
                // Allow same-thread newly added or updated `kind = "dead_end"` cards.
                if let Some(fname) = rest.strip_prefix("cards/")
                    && Path::new(fname)
                        .extension()
                        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
                    && !fname.contains('/')
                {
                    let base_ok = match run_git_raw_stdout(
                        repo_dir,
                        &["show", &format!("{base_ref}:{path}")],
                    )
                    .await
                    {
                        Err(_) => true,
                        Ok(raw) => crate::workspace::split_frontmatter(&raw)
                            .is_ok_and(|(fm, _)| fm.kind == CardKind::DeadEnd),
                    };
                    let target_ok =
                        run_git_raw_stdout(repo_dir, &["show", &format!("{target_ref}:{path}")])
                            .await
                            .ok()
                            .and_then(|raw| crate::workspace::split_frontmatter(&raw).ok())
                            .is_some_and(|(fm, _)| fm.kind == CardKind::DeadEnd);
                    if base_ok && target_ok {
                        in_allowed_thread_scope = true;
                        break;
                    }
                }
            }
        }
        if in_allowed_thread_scope {
            continue;
        }
        reasons.push(format!("Out-of-scope file `{path}` was modified on branch"));
        oos_paths.push(path);
    }

    Ok((reasons, oos_paths))
}

/// Inspect a git range (`base_ref..target_ref`) inside `repo_dir` for security-sensitive drift on
/// `(thread, claim)` without requiring a checked-out worktree.
async fn diff_card_frontmatter_and_statement(
    repo_dir: &Path,
    base_ref: &str,
    target_ref: &str,
    thread: &str,
    claim: &str,
    reasons: &mut Vec<String>,
) -> bool {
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
                    let (old_stmt, _, _) =
                        crate::workspace::split_body_sections_for_kind(&old_body, old_fm.kind);
                    let (now_stmt, _, _) =
                        crate::workspace::split_body_sections_for_kind(&now_body, now_fm.kind);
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
    had_preexisting_checks
}

async fn diff_conventions_file(
    repo_dir: &Path,
    base_ref: &str,
    target_ref: &str,
    rel: &str,
    is_root: bool,
    reasons: &mut Vec<String>,
) -> (Option<ConventionsFile>, Option<ConventionsFile>) {
    let old_conv: Option<ConventionsFile> =
        run_git_raw_stdout(repo_dir, &["show", &format!("{base_ref}:{rel}")])
            .await
            .ok()
            .and_then(|s| toml::from_str(&s).ok());
    let now_conv: Option<ConventionsFile> =
        run_git_raw_stdout(repo_dir, &["show", &format!("{target_ref}:{rel}")])
            .await
            .ok()
            .and_then(|s| toml::from_str(&s).ok());
    let (scope_label, missing_msg, file_disp) = if is_root {
        (
            "Shared",
            "Root `conventions.toml` was removed or became unparseable".to_string(),
            "conventions.toml".to_string(),
        )
    } else {
        (
            "Thread",
            format!("`{rel}` was removed or became unparseable"),
            format!("`{rel}`"),
        )
    };
    if let Some(ref old_c) = old_conv {
        match now_conv.as_ref() {
            None => reasons.push(missing_msg),
            Some(now_c) => {
                for (k, old_v) in &old_c.symbols {
                    match now_c.symbols.get(k) {
                        None => reasons.push(format!(
                            "{scope_label} convention `{k}` was deleted from {file_disp}"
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
                                "{scope_label} convention `{k}` was modified in {file_disp}"
                            ));
                        }
                        Some(_) => {}
                    }
                }
            }
        }
    }
    (old_conv, now_conv)
}

async fn scan_branch_name_status_drift(
    repo_dir: &Path,
    base_ref: &str,
    target_ref: &str,
    thread: &str,
    had_preexisting_checks: bool,
    reasons: &mut Vec<String>,
) -> Vec<String> {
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
            "-z",
            &format!("{base_ref}..{target_ref}"),
        ],
    )
    .await
    {
        for (status, path1, path2) in parse_diff_name_status_z(&ns_out) {
            let path1 = path1.as_str();
            let primary = path2.as_deref().unwrap_or(path1);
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
    diff_paths
}

async fn load_thread_tex_blobs(
    repo_dir: &Path,
    git_ref: &str,
    thread: &str,
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    if let Ok(all_names) = run_git_raw_stdout(
        repo_dir,
        &[
            "ls-tree",
            "-r",
            "--name-only",
            &format!("{git_ref}:threads/{thread}"),
        ],
    )
    .await
    {
        for rel in all_names.lines() {
            if Path::new(rel)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("tex"))
                && let Ok(txt) = run_git_raw_stdout(
                    repo_dir,
                    &["show", &format!("{git_ref}:threads/{thread}/{rel}")],
                )
                .await
            {
                map.insert(rel.to_string(), txt);
            }
        }
    }
    map
}

async fn check_shared_proof_file_sibling_drift(
    repo_dir: &Path,
    base_ref: &str,
    target_ref: &str,
    thread: &str,
    claim: &str,
    diff_paths: &[String],
    reasons: &mut Vec<String>,
) {
    let thread_prefix = format!("threads/{thread}/");
    let modified_in_thread: std::collections::BTreeSet<String> = diff_paths
        .iter()
        .filter(|p| p.starts_with(&thread_prefix))
        .cloned()
        .collect();
    if modified_in_thread.is_empty() {
        return;
    }
    let Ok(tree_out) = run_git_raw_stdout(
        repo_dir,
        &[
            "ls-tree",
            "--name-only",
            &format!("{base_ref}:threads/{thread}/cards"),
        ],
    )
    .await
    else {
        return;
    };

    let mut base_tex_blobs: Option<BTreeMap<String, String>> = None;
    let mut target_tex_blobs: Option<BTreeMap<String, String>> = None;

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
        let sib_rel_in_thread = sib_ref.path_str.trim_start_matches("./");
        let pf_repo_rel = format!("threads/{thread}/{sib_rel_in_thread}");
        let is_tex_fragment = sib_ref.fragment.is_some()
            && Path::new(&sib_ref.path_str)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("tex"));

        if !is_tex_fragment && !modified_in_thread.contains(&pf_repo_rel) {
            continue;
        }

        if is_tex_fragment && base_tex_blobs.is_none() {
            base_tex_blobs = Some(load_thread_tex_blobs(repo_dir, base_ref, thread).await);
        }

        let old_blob =
            run_git_raw_stdout(repo_dir, &["show", &format!("{base_ref}:{pf_repo_rel}")])
                .await
                .ok();
        let base_reader = |cand: &str| -> Option<(PathBuf, String)> {
            base_tex_blobs
                .as_ref()
                .and_then(|m| m.get(cand))
                .map(|txt| (PathBuf::from(cand), txt.clone()))
        };
        let base_reader_ref: &crate::proof_file::TexIncludeReader<'_> = &base_reader;
        let old_res = old_blob.as_deref().map(|text| {
            crate::proof_file::resolve_proof_file_from_text_with_includes(
                &sib_ref.path_str,
                PathBuf::from(sib_rel_in_thread),
                text,
                sib_ref.fragment.as_deref(),
                None,
                is_tex_fragment.then_some(base_reader_ref),
            )
        });

        let base_includes_modified = old_res.as_ref().is_some_and(|res| {
            res.as_ref().is_ok_and(|r| {
                r.included_paths.iter().any(|inc| {
                    let inc_repo = format!(
                        "threads/{thread}/{}",
                        inc.to_string_lossy().replace('\\', "/")
                    );
                    modified_in_thread.contains(&inc_repo)
                })
            })
        });
        if !modified_in_thread.contains(&pf_repo_rel) && !base_includes_modified {
            continue;
        }

        if is_tex_fragment && target_tex_blobs.is_none() {
            target_tex_blobs = Some(load_thread_tex_blobs(repo_dir, target_ref, thread).await);
        }

        let now_blob =
            run_git_raw_stdout(repo_dir, &["show", &format!("{target_ref}:{pf_repo_rel}")])
                .await
                .ok();
        let target_reader = |cand: &str| -> Option<(PathBuf, String)> {
            target_tex_blobs
                .as_ref()
                .and_then(|m| m.get(cand))
                .map(|txt| (PathBuf::from(cand), txt.clone()))
        };
        let target_reader_ref: &crate::proof_file::TexIncludeReader<'_> = &target_reader;
        let now_res = now_blob.as_deref().map(|text| {
            crate::proof_file::resolve_proof_file_from_text_with_includes(
                &sib_ref.path_str,
                PathBuf::from(sib_rel_in_thread),
                text,
                sib_ref.fragment.as_deref(),
                None,
                is_tex_fragment.then_some(target_reader_ref),
            )
        });

        let res_token = |res: Option<
            Result<crate::proof_file::ResolvedProofFile, crate::proof_file::ProofFileError>,
        >|
         -> String {
            match res {
                None => "MISSING_FILE".to_string(),
                Some(Ok(r)) => r.merkle_hash_token(),
                Some(Err(e)) => e.merkle_sentinel().to_string(),
            }
        };
        if res_token(old_res) != res_token(now_res) {
            reasons.push(format!(
                "Shared proof_file edit modified or broke sibling card `{thread}/{other_slug}` (`{sib_pf}`)"
            ));
        }
    }
}

pub async fn detect_card_integrity_drift_between(
    repo_dir: &Path,
    base_ref: &str,
    target_ref: &str,
    thread: &str,
    claim: &str,
) -> Result<CardDriftReport> {
    let mut reasons = Vec::new();
    let had_preexisting_checks = diff_card_frontmatter_and_statement(
        repo_dir,
        base_ref,
        target_ref,
        thread,
        claim,
        &mut reasons,
    )
    .await;

    let (old_root_conv, _) = diff_conventions_file(
        repo_dir,
        base_ref,
        target_ref,
        "conventions.toml",
        true,
        &mut reasons,
    )
    .await;

    let thread_conv_rel = format!("threads/{thread}/conventions.toml");
    let (old_thread_conv, now_thread_conv) = diff_conventions_file(
        repo_dir,
        base_ref,
        target_ref,
        &thread_conv_rel,
        false,
        &mut reasons,
    )
    .await;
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

    let mut diff_paths = scan_branch_name_status_drift(
        repo_dir,
        base_ref,
        target_ref,
        thread,
        had_preexisting_checks,
        &mut reasons,
    )
    .await;

    check_shared_proof_file_sibling_drift(
        repo_dir,
        base_ref,
        target_ref,
        thread,
        claim,
        &diff_paths,
        &mut reasons,
    )
    .await;

    if reasons.is_empty() {
        return Ok(CardDriftReport::default());
    }

    diff_paths.sort();
    diff_paths.dedup();
    let diff = compute_truncated_git_diff(repo_dir, base_ref, target_ref, &diff_paths).await;
    Ok(CardDriftReport { reasons, diff })
}

pub(super) fn parse_diff_name_status_z(raw: &str) -> Vec<(String, String, Option<String>)> {
    let mut out = Vec::new();
    let mut parts = raw.split('\0');
    while let Some(status) = parts.next() {
        if status.is_empty() {
            continue;
        }
        let Some(path1) = parts.next().filter(|s| !s.is_empty()) else {
            break;
        };
        let path2 = if status.starts_with('R') || status.starts_with('C') {
            parts.next().filter(|s| !s.is_empty()).map(str::to_string)
        } else {
            None
        };
        out.push((status.to_string(), path1.to_string(), path2));
    }
    out
}

async fn touched_paths_under(worktree: &Path, before_sha: &str, scope: &str) -> Vec<String> {
    let mut touched = std::collections::BTreeSet::new();
    let out = Command::new("git")
        .args(["status", "--porcelain", "-uall", "-z", "--", scope])
        .current_dir(worktree)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await;
    if let Ok(o) = out
        && o.status.success()
    {
        for e in parse_porcelain_z(&String::from_utf8_lossy(&o.stdout)) {
            if !e.path.is_empty() {
                touched.insert(e.path);
            }
            if let Some(op) = e.orig_path
                && !op.is_empty()
            {
                touched.insert(op);
            }
        }
    }
    let committed = run_git_raw_stdout(
        worktree,
        &["diff", "--name-only", "-z", before_sha, "--", scope],
    )
    .await
    .unwrap_or_default();
    for p in committed.split('\0').filter(|s| !s.is_empty()) {
        touched.insert(p.to_string());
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
pub(super) async fn verify_no_evidence_tampering(worktree: &Path, before_sha: &str) -> Result<()> {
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
pub(super) async fn verify_no_excerpt_self_verification(
    worktree: &Path,
    before_sha: &str,
) -> Result<()> {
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
pub(super) async fn verify_no_role_or_provenance_tampering(
    worktree: &Path,
    before_sha: &str,
) -> Result<()> {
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
        let now_raw = match tokio::fs::read_to_string(worktree.join(&rel)).await {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                revert_rel_path(worktree, before_sha, &rel).await;
                bail!("agent attempted to delete pre-existing card `{rel}` (reverted and halted)");
            }
            Err(e) => {
                revert_rel_path(worktree, before_sha, &rel).await;
                bail!("failed to read modified card `{rel}` ({e}); reverted and halted");
            }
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

    let touched_idx = touched_paths_under(worktree, before_sha, "library/index.toml").await;
    if !touched_idx.is_empty() {
        let old_idx_raw = run_git_raw_stdout(
            worktree,
            &["show", &format!("{before_sha}:library/index.toml")],
        )
        .await
        .ok();
        let old_idx: LibraryIndex = old_idx_raw
            .as_deref()
            .and_then(|s| toml::from_str(s).ok())
            .unwrap_or_default();
        let now_idx_raw = match tokio::fs::read_to_string(worktree.join("library/index.toml")).await
        {
            Ok(s) => Some(s),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if old_idx_raw.is_some() {
                    revert_rel_path(worktree, before_sha, "library/index.toml").await;
                    bail!("agent attempted to delete `library/index.toml` (reverted and halted)");
                }
                None
            }
            Err(e) => {
                revert_rel_path(worktree, before_sha, "library/index.toml").await;
                bail!("failed to read `library/index.toml` ({e}); reverted and halted");
            }
        };
        if let Some(raw) = now_idx_raw {
            let now_idx: LibraryIndex = match toml::from_str(&raw) {
                Ok(v) => v,
                Err(e) => {
                    revert_rel_path(worktree, before_sha, "library/index.toml").await;
                    bail!("agent corrupted `library/index.toml` ({e}); reverted and halted");
                }
            };
            for (sid, old_src) in &old_idx.sources {
                match now_idx.sources.get(sid) {
                    None => {
                        revert_rel_path(worktree, before_sha, "library/index.toml").await;
                        bail!(
                            "agent attempted to delete library source `{sid}` from `library/index.toml` (reverted and halted)"
                        );
                    }
                    Some(now_src) if old_src.provenance != now_src.provenance => {
                        revert_rel_path(worktree, before_sha, "library/index.toml").await;
                        bail!(
                            "agent attempted to change library source `{sid}` provenance from `{}` to `{}` in `library/index.toml` (reverted and halted)",
                            old_src.provenance.label(),
                            now_src.provenance.label()
                        );
                    }
                    Some(_) => {}
                }
            }
            for (sid, now_src) in &now_idx.sources {
                if old_idx.sources.contains_key(sid) {
                    continue;
                }
                match now_src.provenance {
                    crate::model::SourceProvenance::LocalPdf => {
                        if crate::library::resolve_local_pdf_blob(worktree, sid, now_src).is_err() {
                            revert_rel_path(worktree, before_sha, "library/index.toml").await;
                            bail!(
                                "agent attempted to add unbacked `local_pdf` source `{sid}` to `library/index.toml` without a real PDF blob on disk (reverted and halted)"
                            );
                        }
                    }
                    crate::model::SourceProvenance::OpenedTex => {
                        let has_tex = now_src.tex_dir.as_deref().is_some_and(|d| {
                            crate::workspace::safe_join(&worktree.join("library"), d).is_ok_and(
                                |p| {
                                    p.is_dir()
                                        && std::fs::read_dir(&p)
                                            .is_ok_and(|mut it| it.next().is_some())
                                },
                            )
                        });
                        if !has_tex {
                            revert_rel_path(worktree, before_sha, "library/index.toml").await;
                            bail!(
                                "agent attempted to add unbacked `opened_tex` source `{sid}` to `library/index.toml` without unpacked `.tex` files on disk (reverted and halted)"
                            );
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    let touched_threads = touched_paths_under(worktree, before_sha, "threads").await;
    for rel in touched_threads {
        if !rel.ends_with("/sources.toml") {
            continue;
        }
        let old_raw_opt = run_git_raw_stdout(worktree, &["show", &format!("{before_sha}:{rel}")])
            .await
            .ok();
        let now_raw = match tokio::fs::read_to_string(worktree.join(&rel)).await {
            Ok(s) => s,
            Err(_) => {
                if old_raw_opt.is_some() {
                    revert_rel_path(worktree, before_sha, &rel).await;
                    bail!("agent attempted to delete `{rel}` (reverted and halted)");
                }
                continue;
            }
        };
        let now_sf: SourcesFile = match toml::from_str(&now_raw) {
            Ok(v) => v,
            Err(e) => {
                revert_rel_path(worktree, before_sha, &rel).await;
                bail!("agent corrupted `{rel}` ({e}); reverted and halted");
            }
        };
        let old_sf: SourcesFile = old_raw_opt
            .as_deref()
            .and_then(|s| toml::from_str(s).ok())
            .unwrap_or_default();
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
        for (sid, now_src) in &now_sf.sources {
            if !old_sf.sources.contains_key(sid)
                && matches!(
                    now_src.provenance,
                    crate::model::SourceProvenance::LocalPdf
                        | crate::model::SourceProvenance::OpenedTex
                )
            {
                revert_rel_path(worktree, before_sha, &rel).await;
                bail!(
                    "agent attempted to mint `{}` source `{sid}` in `{rel}` (reverted and halted)",
                    now_src.provenance.label()
                );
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
pub(super) struct PorcelainEntry {
    pub(super) path: String,
    pub(super) orig_path: Option<String>,
    pub(super) untracked: bool,
}

pub(super) fn parse_porcelain_z(raw: &str) -> Vec<PorcelainEntry> {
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
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await;
    let raw = match out {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).to_string(),
        _ => String::new(),
    };
    parse_porcelain_z(&raw)
}

pub(super) async fn list_porcelain_paths(worktree: &Path) -> Vec<String> {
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
pub(super) struct WorkerCommitCtx<'a> {
    pub wt_dir: &'a Path,
    pub before_sha: &'a str,
    pub thread: &'a str,
    pub claim: &'a str,
    pub role_lbl: &'a str,
    pub commit_msg: &'a str,
    pub fallback_ws: &'a Workspace,
    pub post_ws: Option<&'a Workspace>,
    pub log_tx: &'a Option<broadcast::Sender<String>>,
}

pub(super) async fn stage_and_commit_worker_changes(ctx: WorkerCommitCtx<'_>) -> Result<bool> {
    let WorkerCommitCtx {
        wt_dir,
        before_sha,
        thread,
        claim,
        role_lbl,
        commit_msg,
        fallback_ws,
        post_ws,
        log_tx,
    } = ctx;
    // Collapse any direct `git commit` created by the worker back into the working tree so
    // every edit flows through out-of-scope reversion and protected-path guards.
    let head_now = run_git(wt_dir, &["rev-parse", "HEAD"]).await?;
    if head_now != before_sha {
        let is_anc = Command::new("git")
            .args(["merge-base", "--is-ancestor", before_sha, "HEAD"])
            .current_dir(wt_dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .status()
            .await
            .is_ok_and(|s| s.success());
        if !is_anc {
            bail!(
                "automated {role_lbl} worker rewrote Git history in worktree (HEAD `{head_now}` is not a descendant of `{before_sha}`)"
            );
        }
        emit(
            log_tx,
            format!(
                "[cook] [warn] {role_lbl} step created direct git commit(s) ({}..{}); collapsing through scoped commit filter.",
                &before_sha[..7.min(before_sha.len())],
                &head_now[..7.min(head_now.len())]
            ),
        );
        run_git(wt_dir, &["reset", "--mixed", before_sha]).await?;
    }

    let entries = list_porcelain_entries(wt_dir).await;
    if entries.is_empty() {
        return Ok(false);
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
            run_git(wt_dir, &["reset", "-q", "HEAD", "--", p]).await?;
            let in_head = Command::new("git")
                .args(["cat-file", "-e", &format!("HEAD:{p}")])
                .current_dir(wt_dir)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .await
                .is_ok_and(|o| o.status.success());
            if in_head {
                run_git(wt_dir, &["checkout", "HEAD", "--", p]).await?;
            } else if stray_rename_targets.contains(p) {
                let _ = std::fs::remove_file(wt_dir.join(p));
            }
        }
    }

    if !in_scope_paths.is_empty() {
        let paths: Vec<&str> = in_scope_paths.iter().map(String::as_str).collect();
        return stage_and_commit_paths(wt_dir, &paths, commit_msg).await;
    }
    Ok(false)
}

/// Reload the worktree after a worker turn and verify the target card still exists and parses
/// cleanly without introducing parse errors (prevents committing corrupt frontmatter or panicking).
pub(super) fn verify_target_card_parses_cleanly(
    wt_dir: &Path,
    thread: &str,
    claim: &str,
) -> Result<Workspace> {
    let ws_post = Workspace::load(wt_dir).with_context(|| {
        format!("workspace failed to load after worker edit on `{thread}/{claim}`")
    })?;
    let td = ws_post.threads.get(thread).ok_or_else(|| {
        anyhow!(
            "thread `{thread}` is missing from worktree after worker edit on `{thread}/{claim}`"
        )
    })?;
    if !td.claims.contains_key(claim) {
        let card_fname = format!("{claim}.md");
        let card_err = td
            .parse_errors
            .iter()
            .chain(ws_post.parse_errors.iter())
            .find(|e| e.contains(&card_fname) || e.contains(claim))
            .cloned();
        if let Some(detail) = card_err {
            bail!(
                "worker corrupted target card `{thread}/{claim}` (refusing to commit invalid frontmatter): {detail}"
            );
        }
        bail!("target card `{thread}/{claim}` is missing or unparseable after worker edit");
    }
    Ok(ws_post)
}
