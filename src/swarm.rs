use crate::cook::{
    CookOptions, CookPhase, CookPhaseCallback, CookRuntimeHooks, CookWorktreeCallback,
    run_cook_with_runtime_hooks, worktree_lock,
};
use crate::drivers::{
    DriverConfig, ProviderFailureKind, ProviderFailureSummary, classify_driver_error,
    format_duration_human, is_driver_runnable, load_drivers, probe_claude_cli_auth,
};
use crate::library::parse_source_ref;
use crate::merge::{StructuredFileKind, classify_structured_path};
use crate::merkle::{
    check_card_cookable, compute_card_ancestors, compute_card_statement_hash,
    compute_open_upstream_deps, evaluate_workspace, parse_card_ref,
};
use crate::model::{CheckKind, EffortLevel, StatementAction, StatementHistoryEntry};
use crate::workspace::{Workspace, find_executable, is_valid_slug, safe_join};
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::process::Command;
use tokio::sync::{Mutex as AsyncMutex, Semaphore, broadcast, watch};

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct SwarmTarget {
    pub thread: String,
    pub card: String,
}

#[derive(Debug, Clone)]
pub struct SwarmConfig {
    pub targets: Vec<SwarmTarget>,
    pub dev_driver: String,
    pub referee_driver: String,
    pub dev_model: Option<String>,
    pub referee_model: Option<String>,
    pub dev_effort: EffortLevel,
    pub referee_effort: EffortLevel,
    pub second_opinion_driver: Option<String>,
    pub second_opinion_model: Option<String>,
    pub second_opinion_effort: Option<EffortLevel>,
    pub max_steps_per_card: usize,
    pub step_timeout_secs: u64,
    pub concurrency: usize,
    pub auto_land: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SwarmCardPhase {
    Queued,
    Falsifying,
    Developing,
    Checking,
    Refereeing,
    Passed,
    ReviewRequired,
    Landed,
    Gap,
    Abstained,
    Falsified,
    Conflict,
    Failed,
    Cancelled,
}

impl SwarmCardPhase {
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Passed
                | Self::ReviewRequired
                | Self::Landed
                | Self::Gap
                | Self::Abstained
                | Self::Falsified
                | Self::Conflict
                | Self::Failed
                | Self::Cancelled
        )
    }

    pub fn is_active(self) -> bool {
        !self.is_terminal()
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct SwarmCardStatus {
    pub key: String,
    pub thread: String,
    pub card: String,
    pub title: String,
    pub phase: SwarmCardPhase,
    pub step: usize,
    pub max_steps: usize,
    pub branch: Option<String>,
    pub worktree: Option<String>,
    pub summary: String,
    pub can_land: bool,
    pub can_discard: bool,
    pub can_fidelity_check: bool,
    pub fidelity_running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fidelity_verdict: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fidelity_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_reasons: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_diff: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_upstream_deps: Vec<String>,
}

#[derive(Debug, Clone)]
struct SwarmFidelityRecord {
    branch_head_sha: String,
    from_statement_hash: String,
    to_statement_hash: String,
    verdict: String,
    summary: String,
    driver: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SwarmRunSnapshot {
    pub id: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub active: bool,
    pub cancelled: bool,
    pub auto_land: bool,
    pub concurrency: usize,
    pub cards: Vec<SwarmCardStatus>,
}

const MAX_SWARM_CARD_LOGS: usize = 500;

struct SwarmCardRuntime {
    thread: String,
    card: String,
    title: String,
    phase: SwarmCardPhase,
    step: usize,
    max_steps: usize,
    branch: Option<String>,
    worktree: Option<PathBuf>,
    base_sha: Option<String>,
    branch_head_sha: Option<String>,
    op_in_progress: bool,
    fidelity_running: bool,
    fidelity_result: Option<SwarmFidelityRecord>,
    summary: String,
    review_reasons: Vec<String>,
    review_diff: Option<String>,
    open_upstream_deps: Vec<String>,
    logs: Vec<String>,
    log_tx: Option<broadcast::Sender<String>>,
}

impl SwarmCardRuntime {
    fn key(&self) -> String {
        format!("{}/{}", self.thread, self.card)
    }

    fn is_log_stream_done(&self) -> bool {
        self.phase.is_terminal() && !self.fidelity_running
    }

    fn close_log_stream_if_done(&mut self) {
        if self.is_log_stream_done() {
            self.log_tx = None;
        }
    }

    fn snapshot(&self) -> SwarmCardStatus {
        let has_branch = self.branch.is_some();
        let busy = self.op_in_progress || self.fidelity_running;
        let can_land = has_branch
            && !busy
            && matches!(
                self.phase,
                SwarmCardPhase::Passed
                    | SwarmCardPhase::ReviewRequired
                    | SwarmCardPhase::Conflict
                    | SwarmCardPhase::Gap
                    | SwarmCardPhase::Abstained
            );
        let can_discard =
            has_branch && !busy && self.phase.is_terminal() && self.phase != SwarmCardPhase::Landed;
        let can_fidelity_check = has_branch
            && self.base_sha.is_some()
            && self.phase == SwarmCardPhase::ReviewRequired
            && !busy;
        SwarmCardStatus {
            key: self.key(),
            thread: self.thread.clone(),
            card: self.card.clone(),
            title: self.title.clone(),
            phase: self.phase,
            step: self.step,
            max_steps: self.max_steps,
            branch: self.branch.clone(),
            worktree: self
                .worktree
                .as_ref()
                .map(|p| p.to_string_lossy().to_string()),
            summary: self.summary.clone(),
            can_land,
            can_discard,
            can_fidelity_check,
            fidelity_running: self.fidelity_running,
            fidelity_verdict: self.fidelity_result.as_ref().map(|f| f.verdict.clone()),
            fidelity_summary: self.fidelity_result.as_ref().map(|f| f.summary.clone()),
            review_reasons: self.review_reasons.clone(),
            review_diff: self.review_diff.clone(),
            open_upstream_deps: self.open_upstream_deps.clone(),
        }
    }

    fn push_log(&mut self, line: String) {
        if self.logs.len() >= MAX_SWARM_CARD_LOGS {
            let excess = self.logs.len() + 1 - MAX_SWARM_CARD_LOGS;
            self.logs.drain(0..excess);
        }
        self.logs.push(line.clone());
        if let Some(ref tx) = self.log_tx {
            let _ = tx.send(line);
        }
    }
}

struct SwarmRunInternal {
    id: String,
    started_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    active: bool,
    cancelled: bool,
    auto_land: bool,
    concurrency: usize,
    referee_driver: String,
    referee_model: Option<String>,
    referee_effort: EffortLevel,
    cancel_tx: watch::Sender<bool>,
    cards: Vec<SwarmCardRuntime>,
}

impl SwarmRunInternal {
    fn any_op_in_progress(&self) -> bool {
        self.cards
            .iter()
            .any(|c| c.op_in_progress || c.fidelity_running)
    }
}

impl SwarmRunInternal {
    fn snapshot(&self) -> SwarmRunSnapshot {
        SwarmRunSnapshot {
            id: self.id.clone(),
            started_at: self.started_at,
            finished_at: self.finished_at,
            active: self.active,
            cancelled: self.cancelled,
            auto_land: self.auto_land,
            concurrency: self.concurrency,
            cards: self.cards.iter().map(SwarmCardRuntime::snapshot).collect(),
        }
    }

    fn find_card_mut(&mut self, thread: &str, card: &str) -> Option<&mut SwarmCardRuntime> {
        self.cards
            .iter_mut()
            .find(|c| c.thread == thread && c.card == card)
    }

    fn find_card(&self, thread: &str, card: &str) -> Option<&SwarmCardRuntime> {
        self.cards
            .iter()
            .find(|c| c.thread == thread && c.card == card)
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct PreflightIssue {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_hint: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RunnerPreflight {
    pub key: String,
    pub binary: String,
    pub found: bool,
    pub cards: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct EnvPreflightReport {
    pub ok: bool,
    pub flake_present: bool,
    pub nix_present: bool,
    pub direnv_present: bool,
    pub runners: Vec<RunnerPreflight>,
    pub blockers: Vec<PreflightIssue>,
    pub warnings: Vec<PreflightIssue>,
}

fn nix_pkg_for_binary(bin: &str) -> Option<&'static str> {
    let base = Path::new(bin)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(bin);
    match base {
        "python3" | "python" => Some("nixpkgs#python3"),
        "pdftoppm" | "pdftotext" => Some("nixpkgs#poppler-utils"),
        "lean" | "lake" => Some("nixpkgs#lean4"),
        "gp" => Some("nixpkgs#pari"),
        "sage" => Some("nixpkgs#sage"),
        "pdflatex" | "xelatex" | "lualatex" => Some("nixpkgs#texliveMedium"),
        "typst" => Some("nixpkgs#typst"),
        "git" => Some("nixpkgs#git"),
        _ => None,
    }
}

fn missing_binary_fix_hint(
    missing_bins: &[String],
    flake_present: bool,
    nix_present: bool,
    direnv_present: bool,
) -> String {
    if flake_present && nix_present {
        if direnv_present {
            "This repo has `flake.nix`. Run `direnv allow` and restart via `direnv exec . autocrank serve` (or `nix develop --command autocrank serve`).".into()
        } else {
            "This repo has `flake.nix`. Restart via `nix develop --command autocrank serve`.".into()
        }
    } else if nix_present {
        let mut pkgs: Vec<&str> = missing_bins
            .iter()
            .filter_map(|b| nix_pkg_for_binary(b))
            .collect();
        pkgs.sort();
        pkgs.dedup();
        if !pkgs.is_empty() {
            format!(
                "Restart inside `nix shell {} --command autocrank serve` (or add a `flake.nix` using `mkResearchShell`).",
                pkgs.join(" ")
            )
        } else {
            format!(
                "Provide `{}` on PATH before running `autocrank serve`, or update `[runners]` in `project.toml`.",
                missing_bins.join(", ")
            )
        }
    } else {
        format!(
            "Install `{}` on PATH or update `[runners]` in `project.toml`.",
            missing_bins.join(", ")
        )
    }
}

/// Deterministically verify that the host environment has every check runner binary, script file,
/// and core tool needed to execute `cook`/`swarm` on `targets`. Zero LLM tokens are spent.
pub fn inspect_targets_env_preflight(
    ws: &Workspace,
    targets: &[(String, String)],
) -> EnvPreflightReport {
    let flake_present = ws.root.join("flake.nix").is_file();
    let nix_present = find_executable("nix").is_some();
    let direnv_present = find_executable("direnv").is_some();
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();

    if find_executable("git").is_none() {
        blockers.push(PreflightIssue {
            code: "missing_git".into(),
            message: "`git` is not on PATH (required for isolated worktrees).".into(),
            fix_hint: Some(missing_binary_fix_hint(
                &["git".into()],
                flake_present,
                nix_present,
                direnv_present,
            )),
            cards: Vec::new(),
        });
    }

    // Track (runner_key, binary) -> set of card keys requiring it
    let mut runner_cards: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
    let mut unconfigured_runners: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut missing_files: Vec<(String, String)> = Vec::new();

    for (th_slug, card_id) in targets {
        let Some(td) = ws.threads.get(th_slug) else {
            continue;
        };
        let Some(doc) = td.claims.get(card_id) else {
            continue;
        };
        let card_key = format!("{th_slug}/{card_id}");
        for spec in &doc.frontmatter.checks {
            let check_path = match safe_join(&td.dir, &spec.path) {
                Ok(p) => p,
                Err(_) => {
                    missing_files.push((card_key.clone(), spec.path.clone()));
                    continue;
                }
            };
            if !check_path.is_file() {
                missing_files.push((card_key.clone(), spec.path.clone()));
            }
            match spec.kind {
                CheckKind::FormalProof => {
                    let key = spec.runner.clone().unwrap_or_else(|| "lean".into());
                    let cmd = ws
                        .resolve_runner(td, &key)
                        .unwrap_or_else(|| vec!["lake".into(), "env".into(), "lean".into()]);
                    if let Some(bin) = cmd.first().filter(|b| !b.trim().is_empty()) {
                        runner_cards
                            .entry((key, bin.clone()))
                            .or_default()
                            .insert(card_key.clone());
                    } else {
                        unconfigured_runners
                            .entry(key)
                            .or_default()
                            .insert(card_key.clone());
                    }
                }
                CheckKind::Falsification | CheckKind::Sanity => {
                    let key = spec.runner.clone().unwrap_or_else(|| {
                        check_path
                            .extension()
                            .and_then(|e| e.to_str())
                            .unwrap_or("sh")
                            .to_string()
                    });
                    if let Some(cmd) = ws.resolve_runner(td, &key)
                        && let Some(bin) = cmd.first().filter(|b| !b.trim().is_empty())
                    {
                        runner_cards
                            .entry((key, bin.clone()))
                            .or_default()
                            .insert(card_key.clone());
                    } else {
                        unconfigured_runners
                            .entry(key)
                            .or_default()
                            .insert(card_key.clone());
                    }
                }
            }
        }
    }

    let mut runners = Vec::new();
    let mut missing_bins_by_bin: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for ((key, bin), cards_set) in runner_cards {
        let found = Path::new(&bin).is_file() || find_executable(&bin).is_some();
        let cards: Vec<String> = cards_set.iter().cloned().collect();
        if !found {
            missing_bins_by_bin
                .entry(bin.clone())
                .or_default()
                .extend(cards_set);
        }
        runners.push(RunnerPreflight {
            key,
            binary: bin,
            found,
            cards,
        });
    }

    for (bin, cards_set) in &missing_bins_by_bin {
        let cards: Vec<String> = cards_set.iter().cloned().collect();
        let mut all_missing: Vec<String> = missing_bins_by_bin.keys().cloned().collect();
        if ws
            .library
            .index
            .sources
            .values()
            .any(|s| s.expects_pdf_blob())
            && find_executable("pdftoppm").is_none()
        {
            all_missing.push("pdftoppm".into());
        }
        blockers.push(PreflightIssue {
            code: format!("missing_runner:{bin}"),
            message: format!(
                "Check runner `{bin}` is not on PATH (required by {}).",
                cards.join(", ")
            ),
            fix_hint: Some(missing_binary_fix_hint(
                &all_missing,
                flake_present,
                nix_present,
                direnv_present,
            )),
            cards,
        });
    }

    for (key, cards_set) in unconfigured_runners {
        let cards: Vec<String> = cards_set.into_iter().collect();
        blockers.push(PreflightIssue {
            code: format!("unconfigured_runner:{key}"),
            message: format!(
                "No runner configured for `.{key}` in `project.toml` or `thread.toml` (required by {}).",
                cards.join(", ")
            ),
            fix_hint: Some(format!(
                "Add `{key} = [\"...\"]` under `[runners]` in `project.toml`."
            )),
            cards,
        });
    }

    for (card_key, rel_path) in missing_files {
        blockers.push(PreflightIssue {
            code: "missing_check_file".into(),
            message: format!(
                "Declared check script `{rel_path}` on `{card_key}` does not exist on disk."
            ),
            fix_hint: Some("Fix the path in card frontmatter or create the missing script.".into()),
            cards: vec![card_key],
        });
    }

    if ws
        .library
        .index
        .sources
        .values()
        .any(|s| s.expects_pdf_blob())
        && find_executable("pdftoppm").is_none()
    {
        warnings.push(PreflightIssue {
            code: "missing_pdftoppm".into(),
            message: "`pdftoppm` is not on PATH — workers cannot inspect PDF pages via `autocrank source render-page`.".into(),
            fix_hint: Some(missing_binary_fix_hint(
                &["pdftoppm".into()],
                flake_present,
                nix_present,
                direnv_present,
            )),
            cards: Vec::new(),
        });
    }

    EnvPreflightReport {
        ok: blockers.is_empty(),
        flake_present,
        nix_present,
        direnv_present,
        runners,
        blockers,
        warnings,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct GitPreflightReport {
    pub is_git_repo: bool,
    pub has_head: bool,
    pub in_git_operation: Option<String>,
    pub identity_configured: bool,
    pub stageable_paths: Vec<String>,
    pub target_dirty_paths: Vec<String>,
    pub target_dirty_cards: Vec<String>,
    pub target_dirty_by_card: BTreeMap<String, Vec<String>>,
    pub skipped_tracked: Vec<(String, String)>,
    pub staged_blocked: Vec<(String, String)>,
    pub untracked_ignored_count: usize,
    pub can_one_click_commit: bool,
    pub blockers: Vec<PreflightIssue>,
    pub auto_land_blockers: Vec<PreflightIssue>,
    pub warnings: Vec<PreflightIssue>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CommitWorkspaceOutcome {
    pub committed: bool,
    pub commit_sha: Option<String>,
    pub commit_message: Option<String>,
    pub files_committed: Vec<String>,
    pub skipped_tracked: Vec<(String, String)>,
}

fn norm_rel_path(path: &str) -> String {
    let norm = path.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in norm.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

fn summarize_paths(paths: &[String], max_show: usize) -> String {
    if paths.len() <= max_show {
        paths.join(", ")
    } else {
        format!(
            "{} (+{} more)",
            paths[..max_show].join(", "),
            paths.len() - max_show
        )
    }
}

async fn resolve_git_dir(root: &Path) -> Option<PathBuf> {
    let out = run_git_raw(root, &["rev-parse", "--git-dir"]).await.ok()?;
    if !out.success() {
        return None;
    }
    let raw = out.stdout.trim();
    if raw.is_empty() {
        return None;
    }
    let p = PathBuf::from(raw);
    if p.is_absolute() {
        Some(p)
    } else {
        Some(root.join(p))
    }
}

fn detect_in_progress_git_op(git_dir: &Path) -> Option<String> {
    if git_dir.join("MERGE_HEAD").is_file() {
        return Some("merge".into());
    }
    if git_dir.join("REBASE_HEAD").is_file()
        || git_dir.join("rebase-merge").is_dir()
        || git_dir.join("rebase-apply").is_dir()
    {
        return Some("rebase".into());
    }
    if git_dir.join("CHERRY_PICK_HEAD").is_file() {
        return Some("cherry-pick".into());
    }
    if git_dir.join("REVERT_HEAD").is_file() {
        return Some("revert".into());
    }
    if git_dir.join("BISECT_LOG").is_file() {
        return Some("bisect".into());
    }
    None
}

async fn git_identity_configured(root: &Path) -> bool {
    let env_nonempty = |k: &str| std::env::var(k).ok().is_some_and(|v| !v.trim().is_empty());
    let cfg_name = run_git_raw(root, &["config", "user.name"])
        .await
        .is_ok_and(|o| o.success() && !o.stdout.trim().is_empty());
    let cfg_email = run_git_raw(root, &["config", "user.email"])
        .await
        .is_ok_and(|o| o.success() && !o.stdout.trim().is_empty());
    let author_ok = (cfg_name || env_nonempty("GIT_AUTHOR_NAME"))
        && (cfg_email || env_nonempty("GIT_AUTHOR_EMAIL") || env_nonempty("EMAIL"));
    let committer_ok = (cfg_name || env_nonempty("GIT_COMMITTER_NAME"))
        && (cfg_email || env_nonempty("GIT_COMMITTER_EMAIL") || env_nonempty("EMAIL"));
    author_ok && committer_ok
}

fn collect_target_relevant_paths(ws: &Workspace, th_slug: &str, card_id: &str) -> BTreeSet<String> {
    let mut paths = BTreeSet::new();
    for global in [
        "project.toml",
        "conventions.toml",
        "library/index.toml",
        "lakefile.toml",
        "lakefile.lean",
        "lean-toolchain",
    ] {
        paths.insert(global.to_string());
    }

    let mut visited_cards: BTreeSet<(String, String)> = BTreeSet::new();
    let mut queue: Vec<(String, String)> = vec![(th_slug.to_string(), card_id.to_string())];
    let mut visited_excerpts: BTreeSet<(String, String)> = BTreeSet::new();

    while let Some((t, c)) = queue.pop() {
        if !visited_cards.insert((t.clone(), c.clone())) {
            continue;
        }
        paths.insert(format!("threads/{t}/thread.toml"));
        paths.insert(format!("threads/{t}/conventions.toml"));
        paths.insert(format!("threads/{t}/sources.toml"));
        paths.insert(format!("threads/{t}/routes.toml"));
        paths.insert(format!("threads/{t}/lakefile.toml"));
        paths.insert(format!("threads/{t}/lakefile.lean"));
        paths.insert(format!("threads/{t}/lean-toolchain"));
        paths.insert(format!("threads/{t}/cards/{c}.md"));
        paths.insert(format!(".evidence/{t}/{c}.json"));

        let Some(doc) = ws.card(&t, &c) else {
            continue;
        };
        let td_dir = ws.threads.get(&t).map(|td| td.dir.as_path());
        if let Some(ref pf) = doc.frontmatter.proof_file {
            let phys = crate::proof_file::proof_file_path_str(td_dir, pf);
            paths.insert(norm_rel_path(&format!("threads/{t}/{phys}")));
        }
        if let Some(ref lf) = doc.frontmatter.lean_file {
            paths.insert(norm_rel_path(&format!("threads/{t}/{lf}")));
            if let Some(td_d) = td_dir
                && let Ok(abs) = crate::workspace::safe_join(td_d, lf)
            {
                let cl = crate::lean::resolve_local_lean_imports(&ws.root, td_d, &abs, None);
                for imp_rel in cl.imports.keys() {
                    paths.insert(imp_rel.clone());
                }
            }
        }
        for spec in &doc.frontmatter.checks {
            paths.insert(norm_rel_path(&format!("threads/{t}/{}", spec.path)));
            if spec.kind == crate::model::CheckKind::FormalProof
                && let Some(td_d) = td_dir
                && let Ok(abs) = crate::workspace::safe_join(td_d, &spec.path)
            {
                let cl = crate::lean::resolve_local_lean_imports(
                    &ws.root,
                    td_d,
                    &abs,
                    spec.module.as_deref(),
                );
                for imp_rel in cl.imports.keys() {
                    paths.insert(imp_rel.clone());
                }
            }
        }
        let mut ex_queue: Vec<(String, String)> = Vec::new();
        for raw_src in &doc.frontmatter.sources {
            let (src_id, ex_opt) = parse_source_ref(raw_src);
            if let Some(ex_slug) = ex_opt {
                ex_queue.push((src_id.to_string(), ex_slug.to_string()));
            }
        }
        while let Some((src_id, ex_slug)) = ex_queue.pop() {
            if !visited_excerpts.insert((src_id.clone(), ex_slug.clone())) {
                continue;
            }
            paths.insert(format!("library/excerpts/{src_id}/{ex_slug}.md"));
            paths.insert(format!(".evidence/_excerpts/{src_id}/{ex_slug}.json"));
            if let Some(ex_doc) = ws
                .library
                .excerpts
                .get(&src_id)
                .and_then(|m| m.get(&ex_slug))
            {
                for ctx in &ex_doc.frontmatter.context {
                    let (cs, ce) = parse_source_ref(ctx);
                    let target_ex = ce.unwrap_or(ctx.as_str());
                    let target_src = if ce.is_some() { cs } else { src_id.as_str() };
                    ex_queue.push((target_src.to_string(), target_ex.to_string()));
                }
            }
        }
        for raw_dep in &doc.frontmatter.deps {
            let (dt, dc) = parse_card_ref(&t, raw_dep);
            queue.push((dt.to_string(), dc.to_string()));
        }
    }

    paths
}

/// Async Git readiness preflight for Swarm and Cook worktrees.
/// Kept separate from `inspect_targets_env_preflight` so server startup stays quiet and non-blocking.
pub async fn inspect_git_preflight(
    ws: &Workspace,
    targets: &[(String, String)],
) -> GitPreflightReport {
    let mut blockers = Vec::new();
    let mut auto_land_blockers = Vec::new();
    let mut warnings = Vec::new();

    let Some(git_dir) = resolve_git_dir(&ws.root).await else {
        blockers.push(PreflightIssue {
            code: "missing_git_repo".into(),
            message: "This workspace is not a Git repository (Cook requires Git worktrees).".into(),
            fix_hint: Some(
                "Run `git init -b main && git add -A && git commit -m init` in the workspace root."
                    .into(),
            ),
            cards: Vec::new(),
        });
        return GitPreflightReport {
            is_git_repo: false,
            has_head: false,
            in_git_operation: None,
            identity_configured: false,
            stageable_paths: Vec::new(),
            target_dirty_paths: Vec::new(),
            target_dirty_cards: Vec::new(),
            target_dirty_by_card: BTreeMap::new(),
            skipped_tracked: Vec::new(),
            staged_blocked: Vec::new(),
            untracked_ignored_count: 0,
            can_one_click_commit: false,
            blockers,
            auto_land_blockers,
            warnings,
        };
    };

    if let Some(op) = detect_in_progress_git_op(&git_dir) {
        blockers.push(PreflightIssue {
            code: "git_operation_in_progress".into(),
            message: format!("A Git {op} is currently in progress in this workspace."),
            fix_hint: Some(format!(
                "Finish or abort the active {op} (or open the Sync tab) before cooking or committing."
            )),
            cards: Vec::new(),
        });
        return GitPreflightReport {
            is_git_repo: true,
            has_head: run_git_raw(&ws.root, &["rev-parse", "--verify", "HEAD"])
                .await
                .is_ok_and(|o| o.success()),
            in_git_operation: Some(op),
            identity_configured: git_identity_configured(&ws.root).await,
            stageable_paths: Vec::new(),
            target_dirty_paths: Vec::new(),
            target_dirty_cards: Vec::new(),
            target_dirty_by_card: BTreeMap::new(),
            skipped_tracked: Vec::new(),
            staged_blocked: Vec::new(),
            untracked_ignored_count: 0,
            can_one_click_commit: false,
            blockers,
            auto_land_blockers,
            warnings,
        };
    }

    let has_head = run_git_raw(&ws.root, &["rev-parse", "--verify", "HEAD"])
        .await
        .is_ok_and(|o| o.success());
    let identity_configured = git_identity_configured(&ws.root).await;

    let wt = match crate::sync::scan_working_tree(&ws.root).await {
        Ok(w) => w,
        Err(e) => {
            blockers.push(PreflightIssue {
                code: "git_status_failed".into(),
                message: format!("Failed to inspect Git working tree: {e}"),
                fix_hint: Some("Check `git status` in the workspace root.".into()),
                cards: Vec::new(),
            });
            return GitPreflightReport {
                is_git_repo: true,
                has_head,
                in_git_operation: None,
                identity_configured,
                stageable_paths: Vec::new(),
                target_dirty_paths: Vec::new(),
                target_dirty_cards: Vec::new(),
                target_dirty_by_card: BTreeMap::new(),
                skipped_tracked: Vec::new(),
                staged_blocked: Vec::new(),
                untracked_ignored_count: 0,
                can_one_click_commit: false,
                blockers,
                auto_land_blockers,
                warnings,
            };
        }
    };

    let mut stageable_set: BTreeSet<String> = BTreeSet::new();
    for p in &wt.stage_add {
        stageable_set.insert(norm_rel_path(p));
    }
    for p in &wt.stage_rm {
        stageable_set.insert(norm_rel_path(p));
    }
    let stageable_paths: Vec<String> = stageable_set.into_iter().collect();
    let skipped_tracked = wt.skipped_tracked;
    let staged_blocked = wt.staged_blocked;
    let untracked_ignored_count = wt.skipped.len().saturating_sub(skipped_tracked.len());

    let can_one_click_commit =
        identity_configured && staged_blocked.is_empty() && !stageable_paths.is_empty();

    if !identity_configured {
        blockers.push(PreflightIssue {
            code: "git_missing_identity".into(),
            message: "Git author/committer identity (`user.name` and `user.email`) is not configured (required for worktree commits).".into(),
            fix_hint: Some(
                "Run `git config --global user.name \"Your Name\"` and `git config --global user.email \"you@example.com\"`."
                    .into(),
            ),
            cards: Vec::new(),
        });
    }

    if !staged_blocked.is_empty() {
        let names: Vec<String> = staged_blocked
            .iter()
            .map(|(p, r)| format!("`{p}` ({r})"))
            .collect();
        let reset_paths: Vec<&str> = staged_blocked.iter().map(|(p, _)| p.as_str()).collect();
        blockers.push(PreflightIssue {
            code: "git_staged_blocked".into(),
            message: format!(
                "Blocked file(s) are staged in the Git index: {}.",
                names.join(", ")
            ),
            fix_hint: Some(format!(
                "Unstage them with `git reset HEAD -- {}` before committing or launching.",
                reset_paths.join(" ")
            )),
            cards: Vec::new(),
        });
    }

    if !skipped_tracked.is_empty() {
        let names: Vec<String> = skipped_tracked
            .iter()
            .map(|(p, r)| format!("`{p}` ({r})"))
            .collect();
        blockers.push(PreflightIssue {
            code: "git_skipped_tracked".into(),
            message: format!(
                "Modified tracked file(s) excluded from auto-commit: {}.",
                names.join(", ")
            ),
            fix_hint: Some(
                "Commit, revert, or untrack these files manually in Git before launching.".into(),
            ),
            cards: Vec::new(),
        });
    }

    let mut target_dirty_paths: Vec<String> = Vec::new();
    let mut target_dirty_cards: Vec<String> = Vec::new();
    let mut target_dirty_by_card: BTreeMap<String, Vec<String>> = BTreeMap::new();

    if !has_head {
        let hint = if can_one_click_commit {
            format!(
                "Click 'Commit workspace changes' to create the initial commit ({} file(s)), or run `git add -A && git commit -m init`.",
                stageable_paths.len()
            )
        } else if !identity_configured {
            "Configure Git identity (`git config --global user.name \"Your Name\"` and `user.email`), then create an initial commit.".into()
        } else {
            "Run `git add -A && git commit -m init` in the workspace root.".into()
        };
        blockers.push(PreflightIssue {
            code: "git_no_commits".into(),
            message: "Git repository has no commits yet (worktrees require at least one commit)."
                .into(),
            fix_hint: Some(hint),
            cards: Vec::new(),
        });
    } else {
        let mut all_dirty: BTreeSet<String> = stageable_paths.iter().cloned().collect();
        for (p, _) in &skipped_tracked {
            all_dirty.insert(norm_rel_path(p));
        }

        let mut target_dirty_set: BTreeSet<String> = BTreeSet::new();
        let mut affected_cards_set: BTreeSet<String> = BTreeSet::new();
        for (th_slug, card_id) in targets {
            let rel_set = collect_target_relevant_paths(ws, th_slug, card_id);
            let mut card_paths: Vec<String> = Vec::new();
            for dp in &all_dirty {
                if rel_set.contains(dp) {
                    target_dirty_set.insert(dp.clone());
                    card_paths.push(dp.clone());
                }
            }
            if !card_paths.is_empty() {
                let ck = format!("{th_slug}/{card_id}");
                affected_cards_set.insert(ck.clone());
                target_dirty_by_card.insert(ck, card_paths);
            }
        }
        target_dirty_paths = target_dirty_set.iter().cloned().collect();
        target_dirty_cards = affected_cards_set.into_iter().collect();

        if !target_dirty_paths.is_empty() {
            let hint = if can_one_click_commit {
                format!(
                    "Click 'Commit workspace changes' to commit {} workspace file(s), or commit manually in Git.",
                    stageable_paths.len()
                )
            } else if !identity_configured {
                "Configure Git identity (`git config --global user.name \"Your Name\"` and `user.email`), then commit your changes.".into()
            } else {
                "Commit or stash your uncommitted changes before launching.".into()
            };
            blockers.push(PreflightIssue {
                code: "git_uncommitted_targets".into(),
                message: format!(
                    "Uncommitted changes affect selected target(s) ({}): isolated worktrees branch from HEAD and would miss them.",
                    summarize_paths(&target_dirty_paths, 3)
                ),
                fix_hint: Some(hint),
                cards: target_dirty_cards.clone(),
            });
        }

        if !stageable_paths.is_empty() {
            let autoland_hint = if can_one_click_commit {
                format!(
                    "Click 'Commit workspace changes' ({} file(s)), commit manually, or uncheck Auto-land.",
                    stageable_paths.len()
                )
            } else if !identity_configured {
                "Configure Git identity and commit manually, or uncheck Auto-land.".into()
            } else {
                "Commit or stash changes manually, or uncheck Auto-land.".into()
            };
            auto_land_blockers.push(PreflightIssue {
                code: "git_uncommitted_autoland".into(),
                message: format!(
                    "Uncommitted workspace changes ({}) will block auto-landing into main.",
                    summarize_paths(&stageable_paths, 3)
                ),
                fix_hint: Some(autoland_hint),
                cards: Vec::new(),
            });

            let other_dirty: Vec<String> = stageable_paths
                .iter()
                .filter(|p| !target_dirty_set.contains(*p))
                .cloned()
                .collect();
            if !other_dirty.is_empty() {
                warnings.push(PreflightIssue {
                    code: "git_uncommitted_other".into(),
                    message: format!(
                        "Working tree has {} unrelated uncommitted workspace file(s) ({}); isolated worktrees run from HEAD.",
                        other_dirty.len(),
                        summarize_paths(&other_dirty, 3)
                    ),
                    fix_hint: Some(
                        "Commit workspace changes if you want worktrees to include them.".into(),
                    ),
                    cards: Vec::new(),
                });
            }
        }
    }

    GitPreflightReport {
        is_git_repo: true,
        has_head,
        in_git_operation: None,
        identity_configured,
        stageable_paths,
        target_dirty_paths,
        target_dirty_cards,
        target_dirty_by_card,
        skipped_tracked,
        staged_blocked,
        untracked_ignored_count,
        can_one_click_commit,
        blockers,
        auto_land_blockers,
        warnings,
    }
}

/// Safely commit allowlisted workspace changes (never sweeping pre-staged blocked files,
/// never finalizing an in-progress merge, and enforcing structural + identity checks).
pub async fn commit_workspace_changes_for_swarm(
    ws_root: &Path,
    sync_lock: &AsyncMutex<()>,
    swarm: &SwarmManager,
) -> Result<CommitWorkspaceOutcome> {
    let _guard = sync_lock.lock().await;

    if let Some(snap) = swarm.snapshot()
        && snap.active
    {
        bail!(
            "Cannot commit workspace changes while swarm wave `{}` is running.",
            snap.id
        );
    }

    let Some(git_dir) = resolve_git_dir(ws_root).await else {
        bail!("This workspace is not a Git repository.");
    };
    if let Some(op) = detect_in_progress_git_op(&git_dir) {
        bail!("A Git {op} is currently in progress; finish or abort it before committing.");
    }
    if !git_identity_configured(ws_root).await {
        bail!(
            "Git author identity is not configured. Run:\n  git config --global user.name \"Your Name\"\n  git config --global user.email \"you@example.com\""
        );
    }

    let (hard_errs, _) = crate::sync::check_structural_gate(ws_root, &BTreeSet::new(), false);
    if !hard_errs.is_empty() {
        bail!(
            "Cannot commit due to workspace structural error(s):\n  - {}",
            hard_errs.join("\n  - ")
        );
    }

    let wt = crate::sync::scan_working_tree(ws_root).await?;
    if !wt.staged_blocked.is_empty() {
        let names: Vec<String> = wt
            .staged_blocked
            .iter()
            .map(|(p, r)| format!("`{p}` ({r})"))
            .collect();
        bail!(
            "Blocked file(s) are staged in the Git index: {}. Unstage them with `git reset HEAD -- ...` first.",
            names.join(", ")
        );
    }

    if wt.stage_add.is_empty() && wt.stage_rm.is_empty() {
        return Ok(CommitWorkspaceOutcome {
            committed: false,
            commit_sha: None,
            commit_message: None,
            files_committed: Vec::new(),
            skipped_tracked: wt.skipped_tracked,
        });
    }

    let has_head = run_git_raw(ws_root, &["rev-parse", "--verify", "HEAD"])
        .await
        .is_ok_and(|o| o.success());

    if !wt.stage_add.is_empty() {
        let mut add_args = vec!["add", "--"];
        add_args.extend(wt.stage_add.iter().map(String::as_str));
        let out = run_git_raw(ws_root, &add_args).await?;
        if !out.success() {
            bail!("git add failed: {}", out.stderr.trim());
        }
    }
    if !wt.stage_rm.is_empty() {
        let mut rm_args = vec!["rm", "-f", "--ignore-unmatch", "--"];
        rm_args.extend(wt.stage_rm.iter().map(String::as_str));
        let out = run_git_raw(ws_root, &rm_args).await?;
        if !out.success() {
            bail!("git rm failed: {}", out.stderr.trim());
        }
    }

    let raw_msg = crate::sync::generate_math_commit_message(&wt, &[]);
    let msg = if !has_head {
        raw_msg
            .strip_prefix("sync: ")
            .map(|rest| format!("init: {rest}"))
            .unwrap_or_else(|| "init: initial autocrank workspace".into())
    } else {
        raw_msg
            .strip_prefix("sync: ")
            .map(|rest| format!("workspace: {rest}"))
            .unwrap_or(raw_msg)
    };

    let mut all_paths: Vec<String> = wt
        .stage_add
        .iter()
        .chain(wt.stage_rm.iter())
        .cloned()
        .collect();
    all_paths.sort();
    all_paths.dedup();

    let commit_out = if has_head {
        // `--only -- <paths>` guarantees pre-staged files outside the allowlist are never swept in.
        let mut cargs = vec!["commit", "-m", msg.as_str(), "--only", "--"];
        cargs.extend(all_paths.iter().map(String::as_str));
        run_git_raw(ws_root, &cargs).await?
    } else {
        run_git_raw(ws_root, &["commit", "-m", msg.as_str()]).await?
    };

    if !commit_out.success() {
        let combined = format!("{}\n{}", commit_out.stdout, commit_out.stderr);
        if combined.to_ascii_lowercase().contains("nothing to commit") {
            return Ok(CommitWorkspaceOutcome {
                committed: false,
                commit_sha: None,
                commit_message: None,
                files_committed: Vec::new(),
                skipped_tracked: wt.skipped_tracked,
            });
        }
        let detail = if commit_out.stderr.trim().is_empty() {
            commit_out.stdout.trim()
        } else {
            commit_out.stderr.trim()
        };
        bail!("git commit failed: {detail}");
    }

    let sha = run_git_raw(ws_root, &["rev-parse", "--short", "HEAD"])
        .await
        .ok()
        .filter(|o| o.success())
        .map(|o| o.stdout.trim().to_string());

    Ok(CommitWorkspaceOutcome {
        committed: true,
        commit_sha: sha,
        commit_message: Some(msg),
        files_committed: all_paths,
        skipped_tracked: wt.skipped_tracked,
    })
}

#[derive(Debug, Clone)]
struct ProviderCooldown {
    kind: ProviderFailureKind,
    until: DateTime<Utc>,
    reason: String,
}

fn cooldown_key_matches(requested_model: Option<&str>, stored_key: &str) -> bool {
    if stored_key == "*" {
        return true;
    }
    match requested_model.map(str::trim).filter(|s| !s.is_empty()) {
        None => stored_key.is_empty(),
        Some(m) => {
            if stored_key.is_empty() {
                return false;
            }
            crate::drivers::model_matches_key(m, stored_key)
        }
    }
}

pub struct SwarmManager {
    current: Mutex<Option<SwarmRunInternal>>,
    cooldowns: Mutex<BTreeMap<(String, String), ProviderCooldown>>,
    catalog_cache: Mutex<Option<(std::time::Instant, Vec<crate::drivers::DriverCatalogEntry>)>>,
}

impl Default for SwarmManager {
    fn default() -> Self {
        Self::new()
    }
}

impl SwarmManager {
    pub fn new() -> Self {
        Self {
            current: Mutex::new(None),
            cooldowns: Mutex::new(BTreeMap::new()),
            catalog_cache: Mutex::new(None),
        }
    }

    pub fn cached_driver_catalog(
        &self,
        max_age: std::time::Duration,
    ) -> Option<Vec<crate::drivers::DriverCatalogEntry>> {
        let guard = self.catalog_cache.lock().unwrap_or_else(|e| e.into_inner());
        guard
            .as_ref()
            .and_then(|(ts, entries)| (ts.elapsed() < max_age).then(|| entries.clone()))
    }

    pub fn store_driver_catalog(&self, entries: Vec<crate::drivers::DriverCatalogEntry>) {
        if let Ok(mut guard) = self.catalog_cache.lock() {
            *guard = Some((std::time::Instant::now(), entries));
        }
    }

    pub fn invalidate_catalog(&self) {
        if let Ok(mut guard) = self.catalog_cache.lock() {
            *guard = None;
        }
    }

    pub fn record_provider_cooldown(
        &self,
        driver: &str,
        requested_model: Option<&str>,
        summary: &ProviderFailureSummary,
    ) {
        if !summary.kind.is_provider_wide() {
            return;
        }
        let secs = summary
            .retry_after_secs
            .unwrap_or(match summary.kind {
                ProviderFailureKind::QuotaExceeded => 15 * 60,
                ProviderFailureKind::AuthError
                | ProviderFailureKind::BillingError
                | ProviderFailureKind::ModelError => 5 * 60,
                ProviderFailureKind::Other => 0,
            })
            .clamp(60, 24 * 3600);
        let until = Utc::now() + chrono::Duration::seconds(secs as i64);
        let entry = ProviderCooldown {
            kind: summary.kind,
            until,
            reason: summary.short_line.clone(),
        };
        let mut guard = self.cooldowns.lock().unwrap_or_else(|e| e.into_inner());
        let req_clean = requested_model
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        match summary.kind {
            ProviderFailureKind::AuthError | ProviderFailureKind::BillingError => {
                // Account-wide failure blocks all models on this driver until cleared/expired.
                guard.insert((driver.to_string(), "*".into()), entry);
            }
            ProviderFailureKind::QuotaExceeded | ProviderFailureKind::ModelError => {
                if let Some(ref aff) = summary.affected_model {
                    guard.insert((driver.to_string(), aff.clone()), entry.clone());
                }
                match req_clean {
                    Some(m) => {
                        guard.insert((driver.to_string(), m), entry);
                    }
                    None => {
                        guard.insert((driver.to_string(), String::new()), entry);
                    }
                }
            }
            ProviderFailureKind::Other => {}
        }
    }

    pub fn clear_cooldowns(&self) {
        let mut guard = self.cooldowns.lock().unwrap_or_else(|e| e.into_inner());
        guard.clear();
        if let Ok(mut cguard) = self.catalog_cache.lock() {
            *cguard = None;
        }
    }

    pub fn active_cooldowns_map(&self) -> BTreeMap<(String, String), String> {
        let now = Utc::now();
        let mut guard = self.cooldowns.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, cd| cd.until > now);
        guard
            .iter()
            .map(|(k, cd)| {
                let rem = (cd.until - now).num_seconds().max(1) as u64;
                let msg = format!(
                    "{} (retry in ~{})",
                    cd.kind.label(),
                    format_duration_human(rem)
                );
                (k.clone(), msg)
            })
            .collect()
    }

    pub fn matching_cooldown(&self, driver: &str, model: Option<&str>) -> Option<String> {
        let now = Utc::now();
        let mut guard = self.cooldowns.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|_, cd| cd.until > now);
        for ((drv, mkey), cd) in guard.iter() {
            if drv == driver && cooldown_key_matches(model, mkey) {
                let rem = (cd.until - now).num_seconds().max(1) as u64;
                return Some(format!(
                    "{} (cooldown ~{} remaining)",
                    cd.reason,
                    format_duration_human(rem)
                ));
            }
        }
        None
    }

    fn halt_wave_on_provider_error(&self, run_id: &str, short_reason: &str) {
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        let Some(ref mut run) = *guard else {
            return;
        };
        if run.id != run_id || run.cancelled {
            return;
        }
        run.cancelled = true;
        let _ = run.cancel_tx.send(true);
        for c in &mut run.cards {
            if c.phase == SwarmCardPhase::Queued {
                c.phase = SwarmCardPhase::Cancelled;
                c.summary = format!("Halted: {short_reason}");
                c.push_log(format!(
                    "[swarm] wave halted after provider error: {short_reason}"
                ));
                c.close_log_stream_if_done();
            } else if c.phase.is_active() {
                c.push_log(format!(
                    "[swarm] halting wave after provider error: {short_reason}"
                ));
            }
        }
    }

    pub fn snapshot(&self) -> Option<SwarmRunSnapshot> {
        let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map(SwarmRunInternal::snapshot)
    }

    pub fn dismiss(&self) -> Result<()> {
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref run) = *guard {
            if run.active {
                bail!("Cannot dismiss an active swarm wave; cancel it first.");
            }
            if run.any_op_in_progress() {
                bail!("Cannot dismiss swarm wave while a card action is in progress.");
            }
        }
        *guard = None;
        Ok(())
    }

    pub fn subscribe_card_logs(
        &self,
        run_id: &str,
        thread: &str,
        card: &str,
    ) -> Option<(Vec<String>, Option<broadcast::Receiver<String>>, bool)> {
        let guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        let run = guard.as_ref()?;
        if run.id != run_id {
            return None;
        }
        let cr = run.find_card(thread, card)?;
        let is_done = cr.is_log_stream_done();
        let rx = if is_done {
            None
        } else {
            cr.log_tx.as_ref().map(broadcast::Sender::subscribe)
        };
        Some((cr.logs.clone(), rx, is_done))
    }

    pub fn cancel(&self, run_id: &str) -> Result<SwarmRunSnapshot> {
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        let run = guard
            .as_mut()
            .ok_or_else(|| anyhow!("No active swarm run"))?;
        if run.id != run_id {
            bail!("Swarm run `{run_id}` is not the current wave");
        }
        run.cancelled = true;
        let _ = run.cancel_tx.send(true);
        for c in &mut run.cards {
            if c.phase == SwarmCardPhase::Queued {
                c.phase = SwarmCardPhase::Cancelled;
                c.summary = "Cancelled before start".into();
                c.push_log("[swarm] cancelled before start.".into());
                c.close_log_stream_if_done();
            } else if c.phase.is_active() {
                c.push_log(
                    "[swarm] cancellation requested; halting at next safe boundary...".into(),
                );
            }
        }
        Ok(run.snapshot())
    }

    /// Launch a single bounded frontier swarm wave. Returns the initial snapshot immediately
    /// while cards run asynchronously in isolated git worktrees.
    #[expect(
        clippy::too_many_lines,
        reason = "legacy monolith; split incrementally"
    )]
    pub async fn start_wave(
        self: &Arc<Self>,
        ws_root: PathBuf,
        sync_lock: Arc<AsyncMutex<()>>,
        evidence_lock: Arc<AsyncMutex<()>>,
        cfg: SwarmConfig,
        grant_unattended_consent: bool,
    ) -> Result<SwarmRunSnapshot> {
        if cfg.targets.is_empty() {
            bail!("Select at least one card to cook.");
        }

        // Validate drivers, auth, and active provider cooldowns BEFORE touching git/worktrees
        let drivers = load_drivers(&ws_root)?;
        let dev_drv = drivers
            .drivers
            .get(&cfg.dev_driver)
            .ok_or_else(|| anyhow!("Unknown dev driver `{}`", cfg.dev_driver))?;
        if !matches!(dev_drv, DriverConfig::Cli { .. }) {
            bail!(
                "Cook dev driver `{}` must be a runnable CLI driver",
                cfg.dev_driver
            );
        }
        if !is_driver_runnable(dev_drv) {
            bail!(
                "Cook dev driver `{}` is not runnable in this environment (binary missing from PATH or credentials unset).",
                cfg.dev_driver
            );
        }
        let ref_drv = drivers
            .drivers
            .get(&cfg.referee_driver)
            .ok_or_else(|| anyhow!("Unknown referee driver `{}`", cfg.referee_driver))?;
        if !is_driver_runnable(ref_drv) {
            bail!(
                "Cook referee driver `{}` is not runnable in this environment (binary missing from PATH, API key unset, or local endpoint unreachable).",
                cfg.referee_driver
            );
        }
        let so_driver_norm = cfg
            .second_opinion_driver
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let so_model_norm = cfg
            .second_opinion_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if so_driver_norm.is_none()
            && (so_model_norm.is_some() || cfg.second_opinion_effort.is_some())
        {
            bail!("Second-opinion model or effort requires selecting a second-opinion driver.");
        }
        let so_drv_opt: Option<(&str, &DriverConfig)> = if let Some(so_name) = so_driver_norm {
            let so_drv = drivers
                .drivers
                .get(so_name)
                .ok_or_else(|| anyhow!("Unknown second-opinion driver `{so_name}`"))?;
            if !is_driver_runnable(so_drv) {
                bail!(
                    "Cook second-opinion driver `{so_name}` is not runnable in this environment (binary missing from PATH, API key unset, or local endpoint unreachable)."
                );
            }
            Some((so_name, so_drv))
        } else {
            None
        };
        let anthropic_key_set =
            std::env::var("ANTHROPIC_API_KEY").is_ok_and(|v| !v.trim().is_empty());
        let mut auth_checks: Vec<(&str, &str, &DriverConfig)> = vec![
            ("dev", cfg.dev_driver.as_str(), dev_drv),
            ("referee", cfg.referee_driver.as_str(), ref_drv),
        ];
        if let Some((so_name, so_drv)) = so_drv_opt {
            auth_checks.push(("second-opinion", so_name, so_drv));
        }
        for (role_lbl, drv_name, drv_cfg) in auth_checks {
            if let DriverConfig::Cli { cmd, .. } = drv_cfg
                && let Some(bin) = cmd.first()
                && !anthropic_key_set
                && let Some(st) = probe_claude_cli_auth(bin).await
                && !st.logged_in
            {
                bail!(
                    "Cook {role_lbl} driver `{drv_name}` is not logged in (`claude auth status` reports loggedIn=false and ANTHROPIC_API_KEY is unset). Run `claude auth login` or choose another driver."
                );
            }
        }
        if let Some(cd) = self.matching_cooldown(&cfg.dev_driver, cfg.dev_model.as_deref()) {
            bail!(
                "Dev driver `{}` ({}) is in provider cooldown: {cd}. Choose another model/driver or click Re-check after resolving.",
                cfg.dev_driver,
                cfg.dev_model.as_deref().unwrap_or("default model")
            );
        }
        if let Some(cd) = self.matching_cooldown(&cfg.referee_driver, cfg.referee_model.as_deref())
        {
            bail!(
                "Referee driver `{}` ({}) is in provider cooldown: {cd}. Choose another model/driver or click Re-check after resolving.",
                cfg.referee_driver,
                cfg.referee_model.as_deref().unwrap_or("default model")
            );
        }
        if let Some(so_name) = so_driver_norm
            && let Some(cd) = self.matching_cooldown(so_name, so_model_norm)
        {
            bail!(
                "Second-opinion driver `{so_name}` ({}) is in provider cooldown: {cd}. Choose another model/driver or click Re-check after resolving.",
                so_model_norm.unwrap_or("default model")
            );
        }

        // Load workspace, verify unattended worker consent, and validate frontier targets
        let ws = Workspace::load(&ws_root)?;
        let mut persist_unattended_consent = false;
        if let Some(flag_desc) = crate::drivers::dev_driver_unattended_flag_description(dev_drv) {
            let eff = crate::settings::load_effective_settings(&ws);
            if !eff.allow_unattended_workers {
                if grant_unattended_consent {
                    persist_unattended_consent = true;
                } else {
                    bail!(
                        "Unattended worker permissions are not enabled for this workspace (driver `{}` requires `{flag_desc}` inside isolated worktrees). Check the consent box in the Cook modal or enable it in Settings.",
                        cfg.dev_driver
                    );
                }
            }
        }
        let ws_eval = evaluate_workspace(&ws);
        let card_ancestors = compute_card_ancestors(&ws);

        let mut dedup_targets: Vec<(String, String, String, Vec<String>)> = Vec::new();
        let mut seen = BTreeSet::new();
        for t in &cfg.targets {
            if !is_valid_slug(&t.thread) || !is_valid_slug(&t.card) {
                bail!("Invalid target slug `{}/{}`", t.thread, t.card);
            }
            let key = (t.thread.clone(), t.card.clone());
            if !seen.insert(key.clone()) {
                continue;
            }
            if let Err(reason) = check_card_cookable(&ws, &ws_eval, &t.thread, &t.card) {
                bail!("{reason}");
            }
            let doc = ws
                .card(&t.thread, &t.card)
                .ok_or_else(|| anyhow!("Card `{}/{}` not found", t.thread, t.card))?;
            let open_up = compute_open_upstream_deps(&ws, &ws_eval, &t.thread, &t.card);
            dedup_targets.push((
                t.thread.clone(),
                t.card.clone(),
                doc.frontmatter.title.clone(),
                open_up,
            ));
        }

        // Reject any multi-target wave containing both an ancestor and descendant card:
        // landing the ancestor immediately changes the descendant's Merkle hash and stales its receipts.
        for (i, (th_a, c_a, _, _)) in dedup_targets.iter().enumerate() {
            let key_a = format!("{th_a}/{c_a}");
            for (j, (th_b, c_b, _, _)) in dedup_targets.iter().enumerate() {
                if i == j {
                    continue;
                }
                let key_b = format!("{th_b}/{c_b}");
                if card_ancestors
                    .get(&key_a)
                    .is_some_and(|ancs| ancs.binary_search(&key_b).is_ok())
                {
                    let same_thread = th_a == th_b;
                    let desc_disp = if same_thread {
                        c_a.as_str()
                    } else {
                        key_a.as_str()
                    };
                    let anc_disp = if same_thread {
                        c_b.as_str()
                    } else {
                        key_b.as_str()
                    };
                    bail!(
                        "`{desc_disp}` depends on `{anc_disp}`: cannot run both in one wave (landing `{anc_disp}` immediately stales `{desc_disp}` receipts)."
                    );
                }
            }
        }

        // Reject any multi-target wave where two targets share the same physical `proof_file`
        // (even with distinct `#label` fragments): concurrent edits to one `.tex`/`.typ` file
        // can conflict or silently mutate shared preamble macros.
        let mut proof_file_owners: BTreeMap<String, String> = BTreeMap::new();
        for (th, card, _, _) in &dedup_targets {
            if let Some(td) = ws.threads.get(th)
                && let Some(doc) = td.claims.get(card)
                && let Some(ref pf) = doc.frontmatter.proof_file
            {
                let phys = crate::proof_file::proof_file_path_str(Some(&td.dir), pf);
                let norm = norm_rel_path(&format!("threads/{th}/{phys}"));
                let cur_label = format!("{th}/{card}");
                if let Some(prev_label) = proof_file_owners.insert(norm.clone(), cur_label.clone())
                {
                    bail!(
                        "`{cur_label}` and `{prev_label}` share physical proof_file `{norm}`: cannot run both in one wave (run them sequentially so edits cannot collide)."
                    );
                }
            }
        }

        // Deterministic environment preflight for all selected targets (runners, scripts, git)
        let target_pairs: Vec<(String, String)> = dedup_targets
            .iter()
            .map(|(th, c, _, _)| (th.clone(), c.clone()))
            .collect();
        let env_pre = inspect_targets_env_preflight(&ws, &target_pairs);
        if !env_pre.ok {
            let details: Vec<String> = env_pre
                .blockers
                .iter()
                .map(|b| match b.fix_hint {
                    Some(ref h) => format!("{} {h}", b.message),
                    None => b.message.clone(),
                })
                .collect();
            bail!("Environment preflight failed: {}", details.join(" | "));
        }

        // Async Git preflight (worktrees branch from HEAD, and auto-land requires a clean workspace)
        let git_pre = inspect_git_preflight(&ws, &target_pairs).await;
        let mut git_blockers: Vec<&PreflightIssue> = git_pre.blockers.iter().collect();
        if cfg.auto_land {
            for b in &git_pre.auto_land_blockers {
                if !git_blockers.iter().any(|e| {
                    e.code == "git_uncommitted_targets" && b.code == "git_uncommitted_autoland"
                }) {
                    git_blockers.push(b);
                }
            }
        }
        if !git_blockers.is_empty() {
            let details: Vec<String> = git_blockers
                .iter()
                .map(|b| match b.fix_hint {
                    Some(ref h) => format!("{} {h}", b.message),
                    None => b.message.clone(),
                })
                .collect();
            bail!("Git preflight failed: {}", details.join(" | "));
        }

        let concurrency = cfg.concurrency.clamp(1, 4);
        let max_steps = cfg.max_steps_per_card.clamp(1, 12);
        let run_id = format!("swarm-{}", Utc::now().format("%Y%m%d-%H%M%S-%3f"));
        let (cancel_tx, cancel_rx) = watch::channel(false);

        let initial_snap = {
            let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref existing) = *guard {
                if existing.active {
                    bail!("A swarm wave (`{}`) is already running.", existing.id);
                }
                if existing.any_op_in_progress() {
                    bail!(
                        "A card action is still running on swarm wave `{}`.",
                        existing.id
                    );
                }
            }
            // Persist unattended worker consent ONLY after every validation, preflight, and
            // active-run check has succeeded.
            if persist_unattended_consent {
                crate::settings::grant_repo_unattended_workers(&ws_root)
                    .context("failed saving worker consent")?;
            }
            let cards = dedup_targets
                .iter()
                .map(|(th, c, title, open_up)| {
                    let (log_tx, _) = broadcast::channel::<String>(512);
                    SwarmCardRuntime {
                        thread: th.clone(),
                        card: c.clone(),
                        title: title.clone(),
                        phase: SwarmCardPhase::Queued,
                        step: 0,
                        max_steps,
                        branch: None,
                        worktree: None,
                        base_sha: None,
                        branch_head_sha: None,
                        op_in_progress: false,
                        fidelity_running: false,
                        fidelity_result: None,
                        summary: "Queued".into(),
                        review_reasons: Vec::new(),
                        review_diff: None,
                        open_upstream_deps: open_up.clone(),
                        logs: vec![format!("[swarm] queued `{th}/{c}` in wave `{run_id}`")],
                        log_tx: Some(log_tx),
                    }
                })
                .collect();
            let run = SwarmRunInternal {
                id: run_id.clone(),
                started_at: Utc::now(),
                finished_at: None,
                active: true,
                cancelled: false,
                auto_land: cfg.auto_land,
                concurrency,
                referee_driver: cfg.referee_driver.clone(),
                referee_model: cfg.referee_model.clone(),
                referee_effort: cfg.referee_effort,
                cancel_tx,
                cards,
            };
            let snap = run.snapshot();
            *guard = Some(run);
            snap
        };

        let mgr = Arc::clone(self);
        let sem = Arc::new(Semaphore::new(concurrency));
        let run_id_bg = run_id.clone();

        tokio::spawn(async move {
            // Safely sweep any previously orphaned zero-commit, clean swarm worktrees under
            // `sync_lock` before launching workers so pruning never races with merges or setup.
            {
                let _sync_guard = sync_lock.lock().await;
                let _ = prune_untouched_swarm_worktrees(&ws_root).await;
            }
            let mut handles = Vec::new();
            for (thread, card, _title, _open_up) in dedup_targets {
                let handle_thread = thread.clone();
                let handle_card = card.clone();
                let mgr_c = Arc::clone(&mgr);
                let sem_c = Arc::clone(&sem);
                let sync_c = Arc::clone(&sync_lock);
                let ev_c = Arc::clone(&evidence_lock);
                let ws_root_c = ws_root.clone();
                let run_id_c = run_id_bg.clone();
                let cancel_rx_c = cancel_rx.clone();
                let cfg_c = cfg.clone();

                let h = tokio::spawn(async move {
                    let Ok(_permit) = sem_c.acquire_owned().await else {
                        return;
                    };
                    if *cancel_rx_c.borrow() {
                        mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                            if c.phase == SwarmCardPhase::Queued {
                                c.phase = SwarmCardPhase::Cancelled;
                                c.summary = "Cancelled".into();
                                c.push_log("[swarm] cancelled before launch.".into());
                            }
                        });
                        return;
                    }

                    let branch_name = format!("swarm/{run_id_c}/{thread}-{card}");
                    let (cook_tx, mut cook_rx) = broadcast::channel::<String>(512);
                    let mgr_log = Arc::clone(&mgr_c);
                    let rid_log = run_id_c.clone();
                    let th_log = thread.clone();
                    let cd_log = card.clone();
                    let log_pump = tokio::spawn(async move {
                        loop {
                            match cook_rx.recv().await {
                                Ok(line) => {
                                    mgr_log.update_card(&rid_log, &th_log, &cd_log, |c| {
                                        c.push_log(line);
                                    });
                                }
                                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                                    mgr_log.update_card(&rid_log, &th_log, &cd_log, |c| {
                                        c.push_log(format!(
                                            "[swarm] ... skipped {skipped} log line(s) ..."
                                        ));
                                    });
                                }
                                Err(broadcast::error::RecvError::Closed) => break,
                            }
                        }
                    });

                    let mgr_cb = Arc::clone(&mgr_c);
                    let rid_cb = run_id_c.clone();
                    let th_cb = thread.clone();
                    let cd_cb = card.clone();
                    let phase_cb: CookPhaseCallback = Arc::new(move |phase, step, msg| {
                        let mapped = match phase {
                            CookPhase::Falsifying => SwarmCardPhase::Falsifying,
                            CookPhase::Developing => SwarmCardPhase::Developing,
                            CookPhase::Checking => SwarmCardPhase::Checking,
                            CookPhase::Refereeing => SwarmCardPhase::Refereeing,
                            CookPhase::Passed => SwarmCardPhase::Passed,
                            CookPhase::Gap => SwarmCardPhase::Gap,
                            CookPhase::Abstained => SwarmCardPhase::Abstained,
                            CookPhase::Falsified => SwarmCardPhase::Falsified,
                            CookPhase::Stopped => SwarmCardPhase::Cancelled,
                        };
                        mgr_cb.update_card(&rid_cb, &th_cb, &cd_cb, |c| {
                            c.phase = mapped;
                            c.step = step;
                            c.summary = msg.to_string();
                        });
                    });

                    let opts = CookOptions {
                        thread: thread.clone(),
                        claim: Some(card.clone()),
                        for_target: None,
                        max_steps,
                        step_timeout_secs: cfg_c.step_timeout_secs.clamp(30, 3600),
                        dev_driver: cfg_c.dev_driver.clone(),
                        referee_driver: cfg_c.referee_driver.clone(),
                        dev_model: cfg_c.dev_model.clone(),
                        referee_model: cfg_c.referee_model.clone(),
                        dev_effort: cfg_c.dev_effort,
                        referee_effort: cfg_c.referee_effort,
                        second_opinion_driver: cfg_c.second_opinion_driver.clone(),
                        second_opinion_model: cfg_c.second_opinion_model.clone(),
                        second_opinion_effort: cfg_c.second_opinion_effort,
                    };

                    mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                        c.phase = SwarmCardPhase::Checking;
                        c.branch = Some(branch_name.clone());
                        c.summary = "Starting worktree".into();
                    });

                    let mgr_wt = Arc::clone(&mgr_c);
                    let rid_wt = run_id_c.clone();
                    let th_wt = thread.clone();
                    let cd_wt = card.clone();
                    let worktree_cb: CookWorktreeCallback = Arc::new(move |wt_path, base_sha| {
                        mgr_wt.update_card(&rid_wt, &th_wt, &cd_wt, |c| {
                            c.worktree = Some(wt_path.to_path_buf());
                            c.base_sha = Some(base_sha.to_string());
                        });
                    });

                    let res = run_cook_with_runtime_hooks(
                        &ws_root_c,
                        opts,
                        CookRuntimeHooks {
                            branch_override: Some(branch_name.clone()),
                            log_tx: Some(cook_tx),
                            phase_cb: Some(phase_cb),
                            worktree_cb: Some(worktree_cb),
                            cancel_rx: Some(cancel_rx_c.clone()),
                            sync_lock: Some(Arc::clone(&sync_c)),
                        },
                    )
                    .await;
                    let _ = log_pump.await;

                    match res {
                        Ok(outcome) => {
                            let cancelled_now = *cancel_rx_c.borrow();
                            mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                c.branch = Some(outcome.branch.clone());
                                c.worktree = Some(outcome.worktree.clone());
                                c.base_sha = Some(outcome.base_sha.clone());
                                c.step = outcome.steps_run;
                            });
                            if cancelled_now && outcome.final_phase == CookPhase::Stopped {
                                let kept_worktree = outcome.worktree.exists();
                                mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                    c.phase = SwarmCardPhase::Cancelled;
                                    if !kept_worktree {
                                        c.branch = None;
                                        c.worktree = None;
                                    }
                                    c.summary = "Cancelled".into();
                                    c.push_log("[swarm] cancelled.".into());
                                });
                            } else if outcome.final_phase == CookPhase::Passed {
                                let tamper_res =
                                    crate::cook::detect_unauthorized_evidence_tampering_for_card(
                                        &outcome.worktree,
                                        &outcome.base_sha,
                                        "HEAD",
                                        Some((&thread, &card)),
                                    )
                                    .await;
                                let tamper_findings = match tamper_res {
                                    Ok(f) => f,
                                    Err(e) => {
                                        vec![format!("Failed to audit `.evidence/` integrity: {e}")]
                                    }
                                };
                                if !tamper_findings.is_empty() {
                                    let reason_summary = tamper_findings.join("; ");
                                    mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                        c.phase = SwarmCardPhase::Failed;
                                        c.summary =
                                            format!("Unauthorized .evidence/ tampering: {reason_summary}");
                                        c.push_log(
                                            "[swarm] HALT: unauthorized `.evidence/` tampering detected; landing refused:".into(),
                                        );
                                        for r in &tamper_findings {
                                            c.push_log(format!("  - {r}"));
                                        }
                                    });
                                    return;
                                }
                                let drift = crate::cook::detect_card_integrity_drift(
                                    &outcome.worktree,
                                    &outcome.base_sha,
                                    &thread,
                                    &card,
                                )
                                .await
                                .unwrap_or_else(|e| {
                                    crate::cook::CardDriftReport {
                                        reasons: vec![format!(
                                            "Failed to inspect branch integrity drift: {e}"
                                        )],
                                        diff: None,
                                    }
                                });
                                if !drift.reasons.is_empty() {
                                    let branch_head = run_git_raw(
                                        &ws_root_c,
                                        &[
                                            "rev-parse",
                                            "--verify",
                                            &format!("refs/heads/{}", outcome.branch),
                                        ],
                                    )
                                    .await
                                    .ok()
                                    .filter(|o| o.success())
                                    .map(|o| o.stdout.trim().to_string())
                                    .filter(|s| !s.is_empty());
                                    let reason_summary = drift.reasons.join("; ");
                                    mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                        c.phase = SwarmCardPhase::ReviewRequired;
                                        c.branch_head_sha = branch_head;
                                        c.review_reasons = drift.reasons.clone();
                                        c.review_diff = drift.diff.clone();
                                        c.summary = format!("Review required: {reason_summary}");
                                        c.push_log(
                                            "[swarm] card passed referee, but auto-land was blocked for human review:".into(),
                                        );
                                        for r in &drift.reasons {
                                            c.push_log(format!("  - {r}"));
                                        }
                                        c.push_log(format!(
                                            "[swarm] inspect diff and click Land or Discard on branch `{}`.",
                                            outcome.branch
                                        ));
                                    });
                                } else {
                                    mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                        c.phase = SwarmCardPhase::Passed;
                                        if c.open_upstream_deps.is_empty() {
                                            c.summary = outcome.summary.clone();
                                            c.push_log("[swarm] card passed referee.".into());
                                        } else {
                                            let up_list = c.open_upstream_deps.join(", ");
                                            c.summary = format!(
                                                "{} (remains DEPS until upstream settles: {up_list})",
                                                outcome.summary
                                            );
                                            c.push_log(format!(
                                                "[swarm] card passed referee (remains DEPS until upstream settles: {up_list})."
                                            ));
                                        }
                                    });
                                    if cfg_c.auto_land && !cancelled_now {
                                        // Fixed lock order (`sync_lock` -> `evidence_lock`) matches
                                        // `land_card` and serializes `.evidence/` writes with Workbench.
                                        let _sync_guard = sync_c.lock().await;
                                        let _ev_guard = ev_c.lock().await;
                                        match land_branch_into_workspace(
                                            &ws_root_c,
                                            &outcome.branch,
                                            Some(&outcome.worktree),
                                        )
                                        .await
                                        {
                                            Ok(LandResult::Landed(msg)) => {
                                                let post_open_up =
                                                    Workspace::load(&ws_root_c).ok().map(|w| {
                                                        let ev = evaluate_workspace(&w);
                                                        compute_open_upstream_deps(
                                                            &w, &ev, &thread, &card,
                                                        )
                                                    });
                                                mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                                    if let Some(ref up) = post_open_up {
                                                        c.open_upstream_deps = up.clone();
                                                    }
                                                    c.phase = SwarmCardPhase::Landed;
                                                    c.branch = None;
                                                    c.worktree = None;
                                                    c.summary = if c.open_upstream_deps.is_empty() {
                                                        msg.clone()
                                                    } else {
                                                        format!(
                                                            "Referee pass landed (remains DEPS until upstream settles: {})",
                                                            c.open_upstream_deps.join(", ")
                                                        )
                                                    };
                                                    c.push_log(format!(
                                                        "[swarm] landed cleanly: {}",
                                                        c.summary
                                                    ));
                                                });
                                            }
                                            Ok(LandResult::Conflict(reason)) => {
                                                mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                                    c.phase = SwarmCardPhase::Conflict;
                                                    c.summary = reason.clone();
                                                    c.push_log(format!(
                                                        "[swarm] auto-land skipped (branch preserved): {reason}"
                                                    ));
                                                });
                                            }
                                            Err(e) => {
                                                mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                                    c.phase = SwarmCardPhase::Conflict;
                                                    c.summary = format!("Land error: {e}");
                                                    c.push_log(format!(
                                                        "[swarm] land error: {e:#}"
                                                    ));
                                                });
                                            }
                                        }
                                    }
                                }
                            } else if outcome.final_phase == CookPhase::Falsified {
                                mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                    c.phase = SwarmCardPhase::Falsified;
                                    c.summary = outcome.summary.clone();
                                    c.push_log(format!(
                                        "[swarm] falsified (branch `{}` preserved): {}",
                                        outcome.branch, outcome.summary
                                    ));
                                });
                            } else if outcome.final_phase == CookPhase::Abstained {
                                mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                    c.phase = SwarmCardPhase::Abstained;
                                    c.summary = if outcome.summary.is_empty() {
                                        "Referee abstained (human review needed)".into()
                                    } else {
                                        outcome.summary.clone()
                                    };
                                    c.push_log(format!(
                                        "[swarm] referee abstained (branch `{}` preserved; click Land to pull edits for human review): {}",
                                        outcome.branch, c.summary
                                    ));
                                });
                            } else if outcome.final_phase == CookPhase::Stopped {
                                mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                    c.phase = SwarmCardPhase::Gap;
                                    c.summary = if outcome.summary.is_empty() {
                                        "Stopped before referee completed (step limit reached; branch preserved)".into()
                                    } else {
                                        outcome.summary.clone()
                                    };
                                    c.push_log(format!(
                                        "[swarm] stopped before referee completed (branch `{}` preserved): {}",
                                        outcome.branch, c.summary
                                    ));
                                });
                            } else {
                                mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                    c.phase = SwarmCardPhase::Gap;
                                    c.summary = if outcome.summary.is_empty() {
                                        "Referee GAP (branch preserved)".into()
                                    } else {
                                        outcome.summary.clone()
                                    };
                                    c.push_log(format!(
                                        "[swarm] stopped with gap (branch `{}` preserved): {}",
                                        outcome.branch, c.summary
                                    ));
                                });
                            }
                        }
                        Err(e) => {
                            let err_raw = format!("{e:#}");
                            let branch_exists = run_git_raw(
                                &ws_root_c,
                                &[
                                    "show-ref",
                                    "--verify",
                                    "--quiet",
                                    &format!("refs/heads/{branch_name}"),
                                ],
                            )
                            .await
                            .is_ok_and(|o| o.code == 0);
                            if let Some(dse) = e.downcast_ref::<crate::cook::DriverStepError>() {
                                let classified = classify_driver_error(&err_raw);
                                mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                    c.phase = SwarmCardPhase::Failed;
                                    if !branch_exists {
                                        c.branch = None;
                                        c.worktree = None;
                                    }
                                    c.summary = classified.short_line.clone();
                                    c.push_log(format!("[swarm] [error] {err_raw}"));
                                });
                                if classified.kind.is_provider_wide() {
                                    mgr_c.record_provider_cooldown(
                                        dse.driver.as_str(),
                                        dse.model.as_deref(),
                                        &classified,
                                    );
                                    mgr_c.halt_wave_on_provider_error(
                                        &run_id_c,
                                        &classified.short_line,
                                    );
                                }
                            } else {
                                // Non-driver errors (git/filesystem/tamper/parse failures) must
                                // NEVER trigger provider cooldowns or halt sibling cards.
                                let concise: String = err_raw
                                    .lines()
                                    .map(str::trim)
                                    .find(|l| !l.is_empty())
                                    .unwrap_or("Cook step failed")
                                    .chars()
                                    .take(160)
                                    .collect();
                                mgr_c.update_card(&run_id_c, &thread, &card, |c| {
                                    c.phase = SwarmCardPhase::Failed;
                                    if !branch_exists {
                                        c.branch = None;
                                        c.worktree = None;
                                    }
                                    c.summary = concise;
                                    c.push_log(format!("[swarm] [error] {err_raw}"));
                                });
                            }
                        }
                    }
                });
                handles.push((handle_thread, handle_card, h));
            }

            for (thread, card, h) in handles {
                if let Err(join_err) = h.await {
                    let panic_msg = format!("Worker task panicked: {join_err}");
                    mgr.update_card(&run_id_bg, &thread, &card, |c| {
                        c.phase = SwarmCardPhase::Failed;
                        c.summary = "Worker task panicked".into();
                        c.push_log(format!("[swarm] [error] {panic_msg}"));
                    });
                }
            }
            let mut guard = mgr.current.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref mut run) = *guard
                && run.id == run_id_bg
            {
                for c in &mut run.cards {
                    if c.phase.is_active() {
                        c.phase = if run.cancelled {
                            SwarmCardPhase::Cancelled
                        } else {
                            SwarmCardPhase::Failed
                        };
                        if c.summary.is_empty()
                            || c.summary == "Queued"
                            || c.summary == "Starting worktree"
                        {
                            c.summary = if run.cancelled {
                                "Cancelled".into()
                            } else {
                                "Worker exited unexpectedly".into()
                            };
                        }
                    }
                    c.close_log_stream_if_done();
                }
                run.active = false;
                run.finished_at = Some(Utc::now());
            }
        });

        Ok(initial_snap)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "fidelity dispatch helper; consolidate override args later"
    )]
    pub async fn check_card_fidelity(
        self: &Arc<Self>,
        ws_root: &Path,
        run_id: &str,
        thread: &str,
        card: &str,
        driver_override: Option<String>,
        model_override: Option<String>,
        effort_override: Option<EffortLevel>,
    ) -> Result<SwarmRunSnapshot> {
        let (branch, worktree, base_sha, wave_drv, wave_model, wave_eff) = {
            let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
            let run = guard
                .as_mut()
                .ok_or_else(|| anyhow!("No swarm wave found"))?;
            if run.id != run_id {
                bail!("Swarm wave `{run_id}` not found");
            }
            let wave_drv = run.referee_driver.clone();
            let wave_model = run.referee_model.clone();
            let wave_eff = run.referee_effort;
            let c = run
                .find_card_mut(thread, card)
                .ok_or_else(|| anyhow!("Card `{thread}/{card}` not in swarm wave"))?;
            if c.phase != SwarmCardPhase::ReviewRequired {
                bail!(
                    "Card `{thread}/{card}` is not paused in ReviewRequired (phase={:?})",
                    c.phase
                );
            }
            if c.fidelity_running || c.op_in_progress {
                bail!("Another action is already running for `{thread}/{card}`");
            }
            let branch = c
                .branch
                .clone()
                .ok_or_else(|| anyhow!("No held branch for `{thread}/{card}`"))?;
            let base_sha = c
                .base_sha
                .clone()
                .ok_or_else(|| anyhow!("No base commit recorded for `{thread}/{card}`"))?;
            c.op_in_progress = true;
            c.fidelity_running = true;
            c.log_tx
                .get_or_insert_with(|| broadcast::channel::<String>(512).0);
            c.push_log(format!(
                "[fidelity] starting blind statement-fidelity check for branch `{branch}`..."
            ));
            (
                branch,
                c.worktree.clone(),
                base_sha,
                wave_drv,
                wave_model,
                wave_eff,
            )
        };

        let _reset_guard = CardOpGuard::new(self, run_id, thread, card, true);

        let head_out = run_git_raw(
            ws_root,
            &["rev-parse", "--verify", &format!("refs/heads/{branch}")],
        )
        .await?;
        if !head_out.success() {
            bail!(
                "held swarm branch `{branch}` no longer exists: {}",
                head_out.stderr.trim()
            );
        }
        let branch_head_sha = head_out.stdout.trim().to_string();

        // Warn if worktree has uncommitted edits that `Land` will ignore.
        if let Some(ref wt) = worktree
            && wt.is_dir()
        {
            let card_rel = format!("threads/{thread}/cards/{card}.md");
            let thread_conv = format!("threads/{thread}/conventions.toml");
            if let Ok(st) = run_git_raw(
                wt,
                &[
                    "status",
                    "--porcelain",
                    "--",
                    &card_rel,
                    "conventions.toml",
                    &thread_conv,
                ],
            )
            .await
                && st.success()
                && !st.stdout.trim().is_empty()
            {
                self.update_card(run_id, thread, card, |c| {
                    c.push_log(format!(
                        "[fidelity:warn] worktree has uncommitted edits that Land ignores; auditing committed branch tip {}",
                        &branch_head_sha[..7.min(branch_head_sha.len())]
                    ));
                });
            }
        }

        let ws_root_buf = ws_root.to_path_buf();
        let thread_s = thread.to_string();
        let card_s = card.to_string();
        let base_s = base_sha.clone();
        let head_s = branch_head_sha.clone();
        let label = format!(
            "swarm:{}..{}",
            &base_sha[..7.min(base_sha.len())],
            &branch_head_sha[..7.min(branch_head_sha.len())]
        );
        let prepared = tokio::task::spawn_blocking(move || {
            let ws = Workspace::load(&ws_root_buf)?;
            let target = crate::referee::FidelityTarget::GitPair {
                base_oid: base_s,
                head_oid: head_s,
                label,
            };
            crate::referee::prepare_fidelity_pass(&ws, &thread_s, &card_s, &target, 1)
        })
        .await
        .map_err(|e| anyhow!("fidelity preparation task panicked: {e}"))??;

        let ws_cfg = Workspace::load(ws_root)?;
        let eff_settings = crate::settings::load_effective_settings(&ws_cfg);
        let driver_name = driver_override
            .filter(|s| !s.trim().is_empty())
            .or_else(|| {
                if wave_drv.trim().is_empty() {
                    None
                } else {
                    Some(wave_drv)
                }
            })
            .or(eff_settings.default_referee_driver)
            .unwrap_or_else(|| "claude-code".into());
        let model = model_override
            .filter(|s| !s.trim().is_empty())
            .or(wave_model);
        let effort = effort_override.unwrap_or(wave_eff);
        let drivers = crate::drivers::load_drivers(ws_root)?;
        let drv = drivers
            .drivers
            .get(&driver_name)
            .ok_or_else(|| anyhow!("unknown driver `{driver_name}`"))?
            .clone();

        let (fid_tx, mut fid_rx) = broadcast::channel::<String>(128);
        let mgr_stream = Arc::clone(self);
        let run_id_st = run_id.to_string();
        let thread_st = thread.to_string();
        let card_st = card.to_string();
        let pump = tokio::spawn(async move {
            loop {
                match fid_rx.recv().await {
                    Ok(line) => {
                        mgr_stream.update_card(&run_id_st, &thread_st, &card_st, |c| {
                            c.push_log(line);
                        });
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        let exec_opts = crate::referee::FidelityExecOptions {
            ws_root,
            ledger_root: ws_root,
            driver_name: &driver_name,
            driver: &drv,
            model,
            effort,
            step_timeout: Some(std::time::Duration::from_secs(300)),
            log_tx: Some(&fid_tx),
            cancel_rx: None,
            evidence_lock: None,
            persist_evidence: false,
        };
        let res = crate::referee::execute_fidelity_pass(&prepared, &exec_opts).await;
        drop(fid_tx);
        let _ = pump.await;

        let crate::referee::FidelityExecResult::Completed(out) = res? else {
            bail!("statement-fidelity check cancelled");
        };

        let verdict_str = out.verdict.as_str().to_string();
        let verdict_upper = out.verdict.as_upper().to_string();
        let summary_clean: String = out
            .summary
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(240)
            .collect();
        let rec = SwarmFidelityRecord {
            branch_head_sha: branch_head_sha.clone(),
            from_statement_hash: out.baseline.from_statement_hash.clone(),
            to_statement_hash: out.baseline.to_statement_hash.clone(),
            verdict: verdict_str,
            summary: summary_clean.clone(),
            driver: driver_name,
        };
        self.update_card(run_id, thread, card, |c| {
            if c.branch.as_deref() == Some(branch.as_str()) {
                c.branch_head_sha = Some(branch_head_sha.clone());
                c.fidelity_result = Some(rec);
                c.push_log(format!(
                    "[fidelity] verdict={verdict_upper} — {summary_clean}"
                ));
            }
        });
        drop(_reset_guard);

        self.snapshot()
            .ok_or_else(|| anyhow!("Swarm wave disappeared"))
    }

    pub async fn land_card(
        &self,
        ws_root: &Path,
        sync_lock: &AsyncMutex<()>,
        evidence_lock: &AsyncMutex<()>,
        run_id: &str,
        thread: &str,
        card: &str,
    ) -> Result<SwarmRunSnapshot> {
        let (branch, worktree, cached_fidelity, prev_phase) = {
            let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
            let run = guard
                .as_mut()
                .ok_or_else(|| anyhow!("No swarm wave found"))?;
            if run.id != run_id {
                bail!("Swarm wave `{run_id}` not found");
            }
            let c = run
                .find_card_mut(thread, card)
                .ok_or_else(|| anyhow!("Card `{thread}/{card}` not in swarm wave"))?;
            if c.phase.is_active() {
                bail!("Card `{thread}/{card}` is still running");
            }
            if c.phase == SwarmCardPhase::Landed {
                bail!("Card `{thread}/{card}` is already landed");
            }
            if c.fidelity_running || c.op_in_progress {
                bail!("Another action is still running for `{thread}/{card}`");
            }
            let branch = c
                .branch
                .clone()
                .ok_or_else(|| anyhow!("No branch remaining to land for `{thread}/{card}`"))?;
            c.op_in_progress = true;
            (
                branch,
                c.worktree.clone(),
                c.fidelity_result.clone(),
                c.phase,
            )
        };
        let op_guard = CardOpGuard::new(self, run_id, thread, card, false);

        // Fixed lock order (`sync_lock` -> `evidence_lock` -> `worktree_lock()`) prevents
        // deadlocks and closes races with Workbench evidence writers.
        let _sync_guard = sync_lock.lock().await;
        let _ev_guard = evidence_lock.lock().await;
        let branch_ref = format!("refs/heads/{branch}");
        let mb_out = run_git_raw(ws_root, &["merge-base", "HEAD", &branch_ref]).await?;
        if mb_out.success() && !mb_out.stdout.trim().is_empty() {
            let merge_base = mb_out.stdout.trim();
            let tamper_findings = crate::cook::detect_unauthorized_evidence_tampering_for_card(
                ws_root,
                merge_base,
                &branch_ref,
                Some((thread, card)),
            )
            .await?;
            if !tamper_findings.is_empty() {
                bail!(
                    "Refusing to land branch `{branch}` due to unauthorized `.evidence/` tampering:\n  - {}",
                    tamper_findings.join("\n  - ")
                );
            }
        }
        let landed_branch_sha = run_git_raw(ws_root, &["rev-parse", "--verify", &branch_ref])
            .await
            .ok()
            .filter(|o| o.success())
            .map(|o| o.stdout.trim().to_string())
            .filter(|s| !s.is_empty());

        let pre_sh = Workspace::load(ws_root).ok().and_then(|ws| {
            ws.card(thread, card)
                .map(|d| compute_card_statement_hash(d.frontmatter.kind, &d.statement_section))
        });
        match land_branch_into_workspace(ws_root, &branch, worktree.as_deref()).await? {
            LandResult::Landed(msg) => {
                // Transition to `Landed` immediately once the branch is merged onto HEAD so a
                // failure in the secondary statement-history commit can never leave `ReviewRequired`
                // with `can_land = true` pointing at an already-deleted branch.
                let post_open_up = Workspace::load(ws_root).ok().map(|w| {
                    let ev = evaluate_workspace(&w);
                    compute_open_upstream_deps(&w, &ev, thread, card)
                });
                let passed_like = matches!(
                    prev_phase,
                    SwarmCardPhase::Passed
                        | SwarmCardPhase::ReviewRequired
                        | SwarmCardPhase::Conflict
                );
                self.update_card(run_id, thread, card, |c| {
                    if let Some(ref up) = post_open_up {
                        c.open_upstream_deps = up.clone();
                    }
                    c.phase = SwarmCardPhase::Landed;
                    c.branch = None;
                    c.worktree = None;
                    c.summary = if passed_like && !c.open_upstream_deps.is_empty() {
                        format!(
                            "Referee pass landed (remains DEPS until upstream settles: {})",
                            c.open_upstream_deps.join(", ")
                        )
                    } else {
                        msg.clone()
                    };
                    c.push_log(format!("[swarm] landed: {}", c.summary));
                });

                if let Ok(ws_post) = Workspace::load(ws_root)
                    && let Some(doc_post) = ws_post.card(thread, card)
                {
                    let post_sh = compute_card_statement_hash(
                        doc_post.frontmatter.kind,
                        &doc_post.statement_section,
                    );
                    let matched_fid = cached_fidelity.as_ref().filter(|f| {
                        landed_branch_sha.as_deref() == Some(f.branch_head_sha.as_str())
                            && f.to_statement_hash == post_sh
                    });
                    let history_spec = if pre_sh.is_some()
                        && pre_sh.as_deref() != Some(post_sh.as_str())
                    {
                        let fid_for_accept = matched_fid
                            .filter(|f| Some(f.from_statement_hash.as_str()) == pre_sh.as_deref())
                            .map(|f| f.verdict.clone());
                        Some((
                            pre_sh,
                            post_sh,
                            StatementAction::AcceptedRevision,
                            format!("Swarm branch `{branch}` landed after review"),
                            fid_for_accept,
                            format!("Record accepted statement revision for {thread}/{card}"),
                        ))
                    } else {
                        matched_fid.map(|fid| {
                            // Convention-only or Definition-dep ReviewRequired drift: preserve the
                            // blind fidelity check record in `.evidence/` even though statement text
                            // stayed identical (`pre_sh == post_sh`).
                            (
                                Some(fid.from_statement_hash.clone()),
                                post_sh,
                                StatementAction::FidelityCheck,
                                format!(
                                    "[swarm branch `{branch}` via {}] {}",
                                    fid.driver, fid.summary
                                ),
                                Some(fid.verdict.clone()),
                                format!("Record statement fidelity check for {thread}/{card}"),
                            )
                        })
                    };
                    if let Some((from_sh, to_sh, action, reason, fidelity, commit_msg)) =
                        history_spec
                        && let Err(e) = commit_statement_history_entry(
                            &ws_post,
                            ws_root,
                            thread,
                            card,
                            from_sh,
                            to_sh,
                            action,
                            reason,
                            fidelity,
                            &commit_msg,
                        )
                        .await
                    {
                        self.update_card(run_id, thread, card, |c| {
                            c.push_log(format!(
                                "[swarm] [warn] branch landed on main, but recording statement history failed: {e}"
                            ));
                        });
                        bail!(
                            "branch `{branch}` landed on main, but recording statement history failed: {e}"
                        );
                    }
                }
            }
            LandResult::Conflict(reason) => {
                self.update_card(run_id, thread, card, |c| {
                    c.phase = SwarmCardPhase::Conflict;
                    c.summary = reason.clone();
                    c.push_log(format!("[swarm] cannot land yet: {reason}"));
                });
                bail!("{reason}");
            }
        }
        drop(op_guard);
        self.snapshot()
            .ok_or_else(|| anyhow!("Swarm wave disappeared"))
    }

    pub async fn discard_card(
        &self,
        ws_root: &Path,
        sync_lock: &AsyncMutex<()>,
        run_id: &str,
        thread: &str,
        card: &str,
    ) -> Result<SwarmRunSnapshot> {
        let (branch, worktree) = {
            let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
            let run = guard
                .as_mut()
                .ok_or_else(|| anyhow!("No swarm wave found"))?;
            if run.id != run_id {
                bail!("Swarm wave `{run_id}` not found");
            }
            let c = run
                .find_card_mut(thread, card)
                .ok_or_else(|| anyhow!("Card `{thread}/{card}` not in swarm wave"))?;
            if c.phase.is_active() {
                bail!("Card `{thread}/{card}` is still running");
            }
            if c.phase == SwarmCardPhase::Landed {
                bail!("Card `{thread}/{card}` is already landed and cannot be discarded");
            }
            if c.fidelity_running || c.op_in_progress {
                bail!("Another action is still running for `{thread}/{card}`");
            }
            c.op_in_progress = true;
            (c.branch.clone(), c.worktree.clone())
        };
        let op_guard = CardOpGuard::new(self, run_id, thread, card, false);

        let _guard = sync_lock.lock().await;
        cleanup_worktree_and_branch(ws_root, branch.as_deref(), worktree.as_deref()).await?;

        self.update_card(run_id, thread, card, |c| {
            c.branch = None;
            c.worktree = None;
            c.summary = "Branch discarded".into();
            c.push_log("[swarm] worktree and branch discarded.".into());
        });
        drop(op_guard);
        self.snapshot()
            .ok_or_else(|| anyhow!("Swarm wave disappeared"))
    }

    fn update_card<F: FnOnce(&mut SwarmCardRuntime)>(
        &self,
        run_id: &str,
        thread: &str,
        card: &str,
        f: F,
    ) {
        let mut guard = self.current.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref mut run) = *guard
            && run.id == run_id
            && let Some(c) = run.find_card_mut(thread, card)
        {
            f(c);
            c.close_log_stream_if_done();
        }
    }
}

struct CardOpGuard<'a> {
    mgr: &'a SwarmManager,
    run_id: String,
    thread: String,
    card: String,
    clear_fidelity: bool,
}

impl<'a> CardOpGuard<'a> {
    fn new(
        mgr: &'a SwarmManager,
        run_id: &str,
        thread: &str,
        card: &str,
        clear_fidelity: bool,
    ) -> Self {
        Self {
            mgr,
            run_id: run_id.to_string(),
            thread: thread.to_string(),
            card: card.to_string(),
            clear_fidelity,
        }
    }
}

impl Drop for CardOpGuard<'_> {
    fn drop(&mut self) {
        self.mgr
            .update_card(&self.run_id, &self.thread, &self.card, |c| {
                c.op_in_progress = false;
                if self.clear_fidelity {
                    c.fidelity_running = false;
                }
            });
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "internal helper factoring duplicated statement-history evidence commit"
)]
async fn commit_statement_history_entry(
    ws_post: &Workspace,
    ws_root: &Path,
    thread: &str,
    card: &str,
    from_statement_hash: Option<String>,
    to_statement_hash: String,
    action: StatementAction,
    reason: String,
    fidelity: Option<String>,
    commit_msg: &str,
) -> Result<()> {
    let landed_sha = run_git_raw(ws_root, &["rev-parse", "HEAD"])
        .await
        .ok()
        .filter(|o| o.success())
        .map(|o| o.stdout.trim().to_string())
        .filter(|s| !s.is_empty());
    ws_post.update_evidence_strict(thread, card, |ev| {
        ev.append_statement_history(StatementHistoryEntry {
            from_statement_hash,
            to_statement_hash,
            recorded_at: Utc::now(),
            action,
            reason: Some(reason),
            fidelity,
            git_sha: landed_sha,
        });
        Ok(())
    })?;
    let ev_rel = format!(".evidence/{thread}/{card}.json");
    let add_out = run_git_raw(ws_root, &["add", "--", &ev_rel]).await?;
    if !add_out.success() {
        bail!("failed to stage `{ev_rel}`: {}", add_out.stderr.trim());
    }
    let commit_out = run_git_raw(ws_root, &["commit", "-m", commit_msg]).await?;
    if !commit_out.success() {
        bail!("{}", commit_out.stderr.trim());
    }
    Ok(())
}

#[derive(Debug)]
pub enum LandResult {
    Landed(String),
    Conflict(String),
}

struct GitOut {
    code: i32,
    stdout: String,
    stderr: String,
}

impl GitOut {
    fn success(&self) -> bool {
        self.code == 0
    }
}

async fn run_git_raw(dir: &Path, args: &[&str]) -> Result<GitOut> {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .await
        .with_context(|| format!("failed to spawn git {args:?}"))?;
    Ok(GitOut {
        code: out.status.code().unwrap_or(-1),
        stdout: String::from_utf8_lossy(&out.stdout).to_string(),
        stderr: String::from_utf8_lossy(&out.stderr).to_string(),
    })
}

async fn list_worktrees(ws_root: &Path) -> Result<Vec<(PathBuf, Option<String>)>> {
    let out = run_git_raw(ws_root, &["worktree", "list", "--porcelain"]).await?;
    if !out.success() {
        bail!("git worktree list failed: {}", out.stderr.trim());
    }
    let mut entries: Vec<(PathBuf, Option<String>)> = Vec::new();
    let mut cur_path: Option<PathBuf> = None;
    let mut cur_branch: Option<String> = None;
    for line in out.stdout.lines() {
        if line.trim().is_empty() {
            if let Some(p) = cur_path.take() {
                entries.push((p, cur_branch.take()));
            }
        } else if let Some(rest) = line.strip_prefix("worktree ") {
            cur_path = Some(PathBuf::from(rest.trim()));
        } else if let Some(rest) = line.strip_prefix("branch refs/heads/") {
            cur_branch = Some(rest.trim().to_string());
        }
    }
    if let Some(p) = cur_path.take() {
        entries.push((p, cur_branch.take()));
    }
    Ok(entries)
}

/// Returns true iff `candidate` resolves strictly inside `ws_root/.autocrank-worktrees/`
/// (preventing any caller from ever removing `ws_root` or an external directory).
pub(crate) fn is_strictly_inside_autocrank_worktrees(ws_root: &Path, candidate: &Path) -> bool {
    let wt_base = ws_root.join(".autocrank-worktrees");
    let Ok(canon_base) = std::fs::canonicalize(&wt_base) else {
        return false;
    };
    let Ok(canon_cand) = std::fs::canonicalize(candidate) else {
        return false;
    };
    canon_cand.starts_with(&canon_base) && canon_cand != canon_base
}

async fn cleanup_worktree_and_branch(
    ws_root: &Path,
    branch: Option<&str>,
    worktree: Option<&Path>,
) -> Result<()> {
    let _wt_guard = worktree_lock().lock().await;
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(wt) = worktree {
        candidates.push(wt.to_path_buf());
    }
    if let Some(br) = branch
        && !br.trim().is_empty()
        && !br.starts_with('-')
        && let Ok(wts) = list_worktrees(ws_root).await
    {
        for (wt_path, wt_br) in wts {
            if wt_br.as_deref() == Some(br) && !candidates.contains(&wt_path) {
                candidates.push(wt_path);
            }
        }
    }

    for wt in &candidates {
        if is_strictly_inside_autocrank_worktrees(ws_root, wt) {
            if let Some(wt_str) = wt.to_str() {
                let _ =
                    run_git_raw(ws_root, &["worktree", "remove", "--force", "--", wt_str]).await;
            }
            if wt.exists() && is_strictly_inside_autocrank_worktrees(ws_root, wt) {
                let _ = tokio::fs::remove_dir_all(wt).await;
            }
        }
    }
    let _ = run_git_raw(ws_root, &["worktree", "prune"]).await;
    if let Some(br) = branch
        && !br.trim().is_empty()
        && !br.starts_with('-')
    {
        let del = run_git_raw(ws_root, &["branch", "-D", "--", br]).await?;
        if !del.success() {
            let still_exists = run_git_raw(
                ws_root,
                &[
                    "show-ref",
                    "--verify",
                    "--quiet",
                    &format!("refs/heads/{br}"),
                ],
            )
            .await
            .is_ok_and(|o| o.success());
            if still_exists {
                bail!("failed to delete branch `{br}`: {}", del.stderr.trim());
            }
        }
    }
    Ok(())
}

/// Remove orphaned `.autocrank-worktrees/swarm-*` worktrees (and their `swarm/*` branches)
/// ONLY when they have zero commits ahead of `HEAD` and a completely clean working tree.
pub async fn prune_untouched_swarm_worktrees(ws_root: &Path) -> usize {
    let Ok(entries) = list_worktrees(ws_root).await else {
        return 0;
    };

    let mut pruned = 0usize;
    for (wt_path, branch_opt) in entries {
        if !is_strictly_inside_autocrank_worktrees(ws_root, &wt_path) {
            continue;
        }
        let Some(branch) = branch_opt.filter(|b| b.starts_with("swarm/")) else {
            continue;
        };
        let ahead = run_git_raw(
            ws_root,
            &["rev-list", "--count", &format!("HEAD..{branch}")],
        )
        .await
        .ok()
        .filter(|o| o.code == 0)
        .and_then(|o| o.stdout.trim().parse::<u64>().ok());
        if ahead != Some(0) {
            continue;
        }
        let clean = run_git_raw(&wt_path, &["status", "--porcelain", "-uall"])
            .await
            .ok()
            .is_some_and(|o| o.code == 0 && o.stdout.trim().is_empty());
        if !clean {
            continue;
        }
        if cleanup_worktree_and_branch(ws_root, Some(&branch), Some(&wt_path))
            .await
            .is_ok()
        {
            pruned += 1;
        }
    }
    pruned
}

/// Safely land a swarm card branch into the main working tree:
/// 1. Refuses if the main working tree has uncommitted changes (leaves branch intact).
/// 2. Attempts `git merge --no-edit <branch>`.
/// 3. If conflicts are strictly confined to structured registry TOMLs (`conventions.toml`,
///    `routes.toml`, `sources.toml`, `library/index.toml`) or `.evidence/<t>/<card>.json`,
///    resolves them deterministically via `crate::merge`.
/// 4. On any unresolvable conflict, runs `git merge --abort` so the working tree stays spotless
///    and preserves the swarm branch for manual inspection or later landing.
pub async fn land_branch_into_workspace(
    ws_root: &Path,
    branch: &str,
    worktree: Option<&Path>,
) -> Result<LandResult> {
    land_branch_into_workspace_with_options(ws_root, branch, worktree, false).await
}

async fn check_linked_worktree_before_cleanup(
    worktree: Option<&Path>,
    ahead_is_zero: bool,
) -> Result<Option<String>> {
    let Some(wt_dir) = worktree else {
        return Ok(None);
    };
    if !wt_dir.is_dir() {
        return Ok(None);
    }
    if ahead_is_zero {
        let st = run_git_raw(wt_dir, &["status", "--porcelain", "-uall", "-z"]).await?;
        if !st.success() {
            return Ok(Some(format!(
                "Failed to inspect linked worktree status before cleanup: {}",
                st.stderr.trim()
            )));
        }
        if !st.stdout.is_empty() {
            return Ok(Some(
                "Linked worktree has uncommitted changes with zero commits ahead of HEAD; inspect or discard manually.".into(),
            ));
        }
        return Ok(None);
    }

    // For `ahead > 0`, refuse to discard any uncommitted tracked/staged edits OR untracked
    // workspace/evidence files, while still tolerating intentional root scratch helpers (e.g.
    // `rewrite.py`) left unstaged by `stage_and_commit_worker_changes`.
    let tracked_st = run_git_raw(
        wt_dir,
        &["status", "--porcelain", "--untracked-files=no", "-z"],
    )
    .await?;
    if !tracked_st.success() {
        return Ok(Some(format!(
            "Failed to inspect linked worktree status before landing: {}",
            tracked_st.stderr.trim()
        )));
    }
    if !tracked_st.stdout.is_empty() {
        return Ok(Some(
            "Linked worktree has uncommitted tracked/staged changes; inspect or commit before landing."
                .into(),
        ));
    }

    let all_st = run_git_raw(wt_dir, &["status", "--porcelain", "-uall", "-z"]).await?;
    if !all_st.success() {
        return Ok(Some(format!(
            "Failed to inspect linked worktree untracked files before landing: {}",
            all_st.stderr.trim()
        )));
    }
    let mut dirty_ws_untracked: Vec<String> = Vec::new();
    let entries: Vec<&str> = all_st
        .stdout
        .split('\0')
        .filter(|s| !s.is_empty())
        .collect();
    let mut i = 0usize;
    while i < entries.len() {
        let entry = entries[i];
        i += 1;
        if entry.len() < 4 {
            continue;
        }
        let xy = &entry[..2];
        let path = &entry[3..];
        if (xy.starts_with('R') || xy.starts_with('C') || xy.ends_with('R') || xy.ends_with('C'))
            && i < entries.len()
        {
            i += 1;
        }
        if xy == "??" {
            let norm = norm_rel_path(path);
            let is_ws_path = norm.starts_with(".evidence/")
                || norm.starts_with("threads/")
                || norm.starts_with("library/")
                || matches!(
                    norm.as_str(),
                    "project.toml"
                        | "conventions.toml"
                        | "lakefile.toml"
                        | "lakefile.lean"
                        | "lean-toolchain"
                );
            if is_ws_path {
                dirty_ws_untracked.push(norm);
            }
        }
    }
    if !dirty_ws_untracked.is_empty() {
        return Ok(Some(format!(
            "Linked worktree has uncommitted workspace/evidence file(s) ({}); inspect before landing.",
            summarize_paths(&dirty_ws_untracked, 3)
        )));
    }
    Ok(None)
}

pub async fn land_branch_into_workspace_with_options(
    ws_root: &Path,
    branch: &str,
    worktree: Option<&Path>,
    keep_branch: bool,
) -> Result<LandResult> {
    let branch = branch.trim();
    if branch.is_empty() || branch.starts_with('-') {
        bail!("invalid branch name `{branch}`");
    }
    let branch_ref = format!("refs/heads/{branch}");
    let verify = run_git_raw(ws_root, &["rev-parse", "--verify", &branch_ref]).await?;
    if !verify.success() {
        bail!("unknown local branch `{branch}`");
    }

    let wt = crate::sync::scan_working_tree(ws_root).await?;
    if !wt.stage_add.is_empty()
        || !wt.stage_rm.is_empty()
        || !wt.skipped_tracked.is_empty()
        || !wt.staged_blocked.is_empty()
    {
        return Ok(LandResult::Conflict(
            "Main working tree has uncommitted changes; commit or stash before landing.".into(),
        ));
    }

    let delete_branch_opt = if keep_branch { None } else { Some(branch) };

    let ahead = run_git_raw(
        ws_root,
        &["rev-list", "--count", &format!("HEAD..{branch_ref}")],
    )
    .await?;
    if ahead.success() && ahead.stdout.trim() == "0" {
        if let Some(reason) = check_linked_worktree_before_cleanup(worktree, true).await? {
            return Ok(LandResult::Conflict(reason));
        }
        let mut msg = "Already up to date".to_string();
        if let Err(e) = cleanup_worktree_and_branch(ws_root, delete_branch_opt, worktree).await {
            msg = format!("{msg} (cleanup warning: {e})");
        }
        return Ok(LandResult::Landed(msg));
    }
    if let Some(reason) = check_linked_worktree_before_cleanup(worktree, false).await? {
        return Ok(LandResult::Conflict(reason));
    }

    let mb_out = run_git_raw(ws_root, &["merge-base", "HEAD", &branch_ref]).await?;
    if !mb_out.success() || mb_out.stdout.trim().is_empty() {
        return Ok(LandResult::Conflict(format!(
            "Branch `{branch}` shares no common ancestor with HEAD"
        )));
    }
    let merge_base = mb_out.stdout.trim().to_string();

    let ours_changed: BTreeSet<String> = run_git_raw(
        ws_root,
        &["diff", "--name-only", "-z", &format!("{merge_base}..HEAD")],
    )
    .await?
    .stdout
    .split('\0')
    .filter(|s| !s.is_empty())
    .map(String::from)
    .collect();
    if ours_changed.is_empty() {
        let ff = run_git_raw(ws_root, &["merge", "--ff-only", &branch_ref]).await?;
        if ff.success() {
            let mut msg = "Merged cleanly".to_string();
            if let Err(e) = cleanup_worktree_and_branch(ws_root, delete_branch_opt, worktree).await
            {
                msg = format!("{msg} (cleanup warning: {e})");
            }
            return Ok(LandResult::Landed(msg));
        }
    }

    let theirs_changed: BTreeSet<String> = run_git_raw(
        ws_root,
        &[
            "diff",
            "--name-only",
            "-z",
            &format!("{merge_base}..{branch_ref}"),
        ],
    )
    .await?
    .stdout
    .split('\0')
    .filter(|s| !s.is_empty())
    .map(String::from)
    .collect();
    let both_changed: BTreeSet<String> = ours_changed
        .intersection(&theirs_changed)
        .cloned()
        .collect();

    // Run 3-way merge without committing yet so structured registries and `.evidence/` JSON files
    // always go through semantic 3-way merging whenever modified on BOTH sides (even if Git's
    // text merger exited 0 on disjoint hunks). Wrap the entire post-merge body so ANY conflict or
    // `?` error runs `git merge --abort` once in one place.
    let merge = run_git_raw(ws_root, &["merge", "--no-commit", "--no-ff", &branch_ref]).await?;
    let merge_res: Result<LandResult> = async {
        let unmerged_out =
            run_git_raw(ws_root, &["diff", "--name-only", "--diff-filter=U", "-z"]).await?;
        let unmerged: Vec<String> = unmerged_out
            .stdout
            .split('\0')
            .filter(|s| !s.is_empty())
            .map(String::from)
            .collect();

        if !merge.success() && unmerged.is_empty() {
            let msg = if merge.stderr.trim().is_empty() {
                merge.stdout.trim().to_string()
            } else {
                merge.stderr.trim().to_string()
            };
            return Ok(LandResult::Conflict(format!("Merge failed: {msg}")));
        }

        let mut structured_candidates: BTreeSet<String> = unmerged.iter().cloned().collect();
        for rel in &both_changed {
            if classify_structured_path(rel).is_some() {
                structured_candidates.insert(rel.clone());
            }
        }

        let mut toml_paths = Vec::new();
        let mut deferred_evidence = Vec::new();
        let mut non_structured = Vec::new();
        for rel in &unmerged {
            if classify_structured_path(rel).is_none() {
                non_structured.push(rel.clone());
            }
        }
        for rel in &structured_candidates {
            let Some(kind) = classify_structured_path(rel) else {
                continue;
            };
            match kind {
                StructuredFileKind::ConventionsToml
                | StructuredFileKind::SourcesToml
                | StructuredFileKind::RoutesToml => toml_paths.push((rel.clone(), kind)),
                StructuredFileKind::CardEvidenceJson
                | StructuredFileKind::ManuscriptReceiptJson
                | StructuredFileKind::ExcerptReceiptJson => {
                    deferred_evidence.push((rel.clone(), kind));
                }
            }
        }

        if !non_structured.is_empty() {
            return Ok(LandResult::Conflict(format!(
                "Merge conflict in {}",
                non_structured.join(", ")
            )));
        }

        let mut auto_resolved = Vec::new();
        let mut conflicts = Vec::new();

        // Resolve TOML registry files first so post-merge Merkle hashes include merged conventions.
        for (rel, kind) in &toml_paths {
            crate::sync::resolve_structured_toml_path(
                ws_root,
                &merge_base,
                &branch_ref,
                rel,
                *kind,
                &mut auto_resolved,
                &mut conflicts,
            )
            .await?;
            if let Some(c) = conflicts.first() {
                return Ok(LandResult::Conflict(format!(
                    "Conflict in {}: {}",
                    c.path, c.reason
                )));
            }
        }

        // Resolve card, manuscript, and excerpt evidence JSON files using post-merge workspace hashes.
        crate::sync::resolve_deferred_evidence(
            ws_root,
            &merge_base,
            &branch_ref,
            &deferred_evidence,
            &mut auto_resolved,
            &mut conflicts,
        )
        .await?;
        if let Some(c) = conflicts.first() {
            return Ok(LandResult::Conflict(format!(
                "Conflict in {}: {}",
                c.path, c.reason
            )));
        }

        let commit = run_git_raw(ws_root, &["commit", "--no-edit"]).await?;
        if !commit.success() {
            return Ok(LandResult::Conflict(format!(
                "Merge commit failed: {}",
                commit.stderr.trim()
            )));
        }

        if auto_resolved.is_empty() {
            Ok(LandResult::Landed("Merged cleanly".into()))
        } else {
            Ok(LandResult::Landed(format!(
                "Merged cleanly (auto-merged {})",
                auto_resolved.join(", ")
            )))
        }
    }
    .await;

    let mut landed_msg = match merge_res {
        Ok(LandResult::Landed(msg)) => msg,
        Ok(LandResult::Conflict(reason)) => {
            let _ = run_git_raw(ws_root, &["merge", "--abort"]).await;
            return Ok(LandResult::Conflict(reason));
        }
        Err(e) => {
            let _ = run_git_raw(ws_root, &["merge", "--abort"]).await;
            return Err(e);
        }
    };

    if let Err(e) = cleanup_worktree_and_branch(ws_root, delete_branch_opt, worktree).await {
        landed_msg = format!("{landed_msg} (cleanup warning: {e})");
    }
    Ok(LandResult::Landed(landed_msg))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        CardKind, CheckKind, CheckReceipt, EpistemicState, EvidenceFile, RefereeRecord,
        RefereeVerdict, VerificationMode,
    };
    use crate::workspace::{create_card, init_workspace};
    use std::fs;
    use tempfile::tempdir;

    async fn git_init_commit(root: &Path) {
        for args in [
            vec!["init", "-b", "main"],
            vec!["config", "user.email", "test@example.com"],
            vec!["config", "user.name", "Test User"],
            vec!["add", "-A"],
            vec!["commit", "-m", "init"],
        ] {
            let o = run_git_raw(root, &args).await.unwrap();
            assert!(o.success(), "git {args:?} failed: {}", o.stderr);
        }
    }

    fn write_mock_drivers(root: &Path, dev_script: &str, ref_script: &str) {
        let dev_path = root.join("mock_dev.sh");
        let ref_path = root.join("mock_ref.sh");
        fs::write(&dev_path, dev_script).unwrap();
        fs::write(&ref_path, ref_script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&dev_path, fs::Permissions::from_mode(0o755)).unwrap();
            fs::set_permissions(&ref_path, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let drivers_toml = format!(
            r#"[drivers.mock-dev]
kind = "cli"
cmd = ["{}"]
stdin_prompt = true

[drivers.mock-ref]
kind = "cli"
cmd = ["{}"]
stdin_prompt = true
"#,
            dev_path.display(),
            ref_path.display(),
        );
        fs::write(root.join("drivers.toml"), drivers_toml).unwrap();
    }

    #[tokio::test]
    async fn swarm_runs_frontier_antichain_in_parallel_and_auto_merges_shared_conventions() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "swarm-test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "leaf-a", "Leaf A", CardKind::Claim).unwrap();
        create_card(root, "t1", "leaf-b", "Leaf B", CardKind::Claim).unwrap();

        let ok_sh = root.join("threads/t1/checks/ok.sh");
        fs::create_dir_all(ok_sh.parent().unwrap()).unwrap();
        fs::write(&ok_sh, "#!/bin/sh\necho ok\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ok_sh, fs::Permissions::from_mode(0o755)).unwrap();
        }
        for slug in ["leaf-a", "leaf-b"] {
            let p = root.join(format!("threads/t1/cards/{slug}.md"));
            fs::write(
                &p,
                format!(
                    r#"+++
title = "Card {slug}"
kind = "claim"
lifecycle = "active"
[[checks]]
id = "ok"
kind = "falsification"
path = "checks/ok.sh"
runner = "sh"
+++

## Statement

For every natural number $n \ge 1$, $n + 0 = n$ ({slug}).

## Proof

By the additive identity axiom for $\mathbb{{N}}$, $n + 0 = n$ holds directly for all $n \ge 1$.
"#
                ),
            )
            .unwrap();
        }

        // Mock dev script inspects the target card header, adds a disjoint key to
        // `threads/t1/conventions.toml`, and appends a clarifying line to the card proof.
        let dev_script = r#"#!/bin/sh
set -eu
cat >/dev/null
BR="$(git rev-parse --abbrev-ref HEAD)"
if echo "$BR" | grep -q "leaf-a"; then
  CARD="leaf-a"
  KEY="alpha_a"
else
  CARD="leaf-b"
  KEY="beta_b"
fi
cat >> "threads/t1/conventions.toml" <<EOF

[symbols.$KEY]
symbol = "$KEY"
definition = "Added by swarm worker for $CARD"
EOF
printf "\nVerified detail for %s.\n" "$CARD" >> "threads/t1/cards/$CARD.md"
echo "updated $CARD"
"#;
        let ref_script = r#"#!/bin/sh
cat >/dev/null
cat <<'EOF'
```autocrank-verdict
VERDICT: PASS
CRITICAL_ERRORS:
- none
GAPS:
- none
UNUSED_HYPOTHESES:
- none
SUMMARY: Proof is direct and complete.
```
EOF
"#;
        write_mock_drivers(root, dev_script, ref_script);
        // Ignore the mock scripts in git so untracked check stays clean
        fs::write(
            root.join(".gitignore"),
            "drivers.toml\nmock_dev.sh\nmock_ref.sh\n.autocrank-worktrees/\n",
        )
        .unwrap();
        git_init_commit(root).await;

        let mgr = Arc::new(SwarmManager::new());
        let sync_lock = Arc::new(AsyncMutex::new(()));
        let ev_lock = Arc::new(AsyncMutex::new(()));
        let snap = mgr
            .start_wave(
                root.to_path_buf(),
                Arc::clone(&sync_lock),
                Arc::clone(&ev_lock),
                SwarmConfig {
                    targets: vec![
                        SwarmTarget {
                            thread: "t1".into(),
                            card: "leaf-a".into(),
                        },
                        SwarmTarget {
                            thread: "t1".into(),
                            card: "leaf-b".into(),
                        },
                    ],
                    dev_driver: "mock-dev".into(),
                    referee_driver: "mock-ref".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                    max_steps_per_card: 2,
                    step_timeout_secs: 30,
                    concurrency: 2,
                    auto_land: true,
                },
                false,
            )
            .await
            .unwrap();
        assert!(snap.active);
        assert_eq!(snap.cards.len(), 2);

        // Wait for wave to finish
        for _ in 0..200 {
            if let Some(s) = mgr.snapshot()
                && !s.active
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        let final_snap = mgr.snapshot().unwrap();
        assert!(!final_snap.active);
        for c in &final_snap.cards {
            assert_eq!(
                c.phase,
                SwarmCardPhase::Landed,
                "card {} failed to land: {}",
                c.key,
                c.summary
            );
            assert!(c.branch.is_none());
        }

        // Verify both disjoint convention keys merged cleanly and both cards are RefereedPass
        let ws = Workspace::load(root).unwrap();
        assert!(ws.threads["t1"].conventions.symbols.contains_key("alpha_a"));
        assert!(ws.threads["t1"].conventions.symbols.contains_key("beta_b"));
        let eval = evaluate_workspace(&ws);
        assert_eq!(
            eval.threads["t1"].states["leaf-a"].state,
            EpistemicState::RefereedPass
        );
        assert_eq!(
            eval.threads["t1"].states["leaf-b"].state,
            EpistemicState::RefereedPass
        );
    }

    #[tokio::test]
    async fn swarm_dirty_tree_preserves_branch_as_conflict_and_manual_land_succeeds() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "swarm-dirty", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "leaf-a", "Leaf A", CardKind::Claim).unwrap();
        let ok_sh = root.join("threads/t1/checks/ok.sh");
        fs::create_dir_all(ok_sh.parent().unwrap()).unwrap();
        fs::write(&ok_sh, "#!/bin/sh\necho ok\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ok_sh, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(
            root.join("threads/t1/cards/leaf-a.md"),
            r#"+++
title = "Leaf A"
kind = "claim"
lifecycle = "active"
[[checks]]
id = "ok"
kind = "falsification"
path = "checks/ok.sh"
runner = "sh"
+++

## Statement

For all $n \ge 1$, $n = n$.

## Proof

Reflexivity of equality holds directly for every natural number $n$.
"#,
        )
        .unwrap();
        let gate_file = root.join(".test-gate");
        let dev_script = format!(
            r#"#!/bin/sh
cat >/dev/null
i=0
while [ ! -f "{}" ] && [ "$i" -lt 100 ]; do
  sleep 0.05
  i=$((i + 1))
done
printf "\nChecked reflexivity.\n" >> "threads/t1/cards/leaf-a.md"
"#,
            gate_file.display()
        );
        let ref_script = r#"#!/bin/sh
cat >/dev/null
cat <<'EOF'
```autocrank-verdict
VERDICT: PASS
CRITICAL_ERRORS:
- none
GAPS:
- none
UNUSED_HYPOTHESES:
- none
SUMMARY: Complete.
```
EOF
"#;
        write_mock_drivers(root, &dev_script, ref_script);
        fs::write(
            root.join(".gitignore"),
            "drivers.toml\nmock_dev.sh\nmock_ref.sh\n.test-gate\n.autocrank-worktrees/\n",
        )
        .unwrap();
        git_init_commit(root).await;

        // An out-of-allowlist untracked scratch file at repo root must NOT block launch or landing
        fs::write(root.join("notes-dirty.txt"), "harmless root scratch\n").unwrap();

        let mgr = Arc::new(SwarmManager::new());
        let sync_lock = Arc::new(AsyncMutex::new(()));
        let ev_lock = Arc::new(AsyncMutex::new(()));
        let snap = mgr
            .start_wave(
                root.to_path_buf(),
                Arc::clone(&sync_lock),
                Arc::clone(&ev_lock),
                SwarmConfig {
                    targets: vec![SwarmTarget {
                        thread: "t1".into(),
                        card: "leaf-a".into(),
                    }],
                    dev_driver: "mock-dev".into(),
                    referee_driver: "mock-ref".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                    max_steps_per_card: 2,
                    step_timeout_secs: 30,
                    concurrency: 1,
                    auto_land: true,
                },
                false,
            )
            .await
            .unwrap();
        let run_id = snap.id.clone();

        // While the worker is running, dirty an allowlisted workspace file on main so auto-land refuses
        fs::write(
            root.join("threads/t1/notes/in-flight-edit.md"),
            "concurrent user note\n",
        )
        .unwrap();
        fs::write(&gate_file, "go\n").unwrap();

        for _ in 0..200 {
            if let Some(s) = mgr.snapshot()
                && !s.active
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }

        let after_dirty = mgr.snapshot().unwrap();
        assert_eq!(after_dirty.cards[0].phase, SwarmCardPhase::Conflict);
        assert!(after_dirty.cards[0].can_land);
        assert!(after_dirty.cards[0].branch.is_some());

        // Remove workspace edit (keeping harmless notes-dirty.txt!) and trigger one-click manual land
        fs::remove_file(root.join("threads/t1/notes/in-flight-edit.md")).unwrap();
        let ev_lock = AsyncMutex::new(());
        let landed = mgr
            .land_card(root, &sync_lock, &ev_lock, &run_id, "t1", "leaf-a")
            .await
            .unwrap();
        assert_eq!(landed.cards[0].phase, SwarmCardPhase::Landed);
        assert!(landed.cards[0].branch.is_none());
        assert!(root.join("notes-dirty.txt").is_file());
    }

    #[tokio::test]
    async fn prune_untouched_swarm_worktrees_removes_empty_and_preserves_dirty_or_committed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "prune-test", "t1", VerificationMode::Hybrid).unwrap();
        run_git_raw(root, &["init", "-b", "main"]).await.unwrap();
        run_git_raw(root, &["config", "user.email", "t@example.com"])
            .await
            .unwrap();
        run_git_raw(root, &["config", "user.name", "Test"])
            .await
            .unwrap();
        run_git_raw(root, &["add", "-A"]).await.unwrap();
        run_git_raw(root, &["commit", "-m", "init"]).await.unwrap();

        let wt_base = root.join(".autocrank-worktrees");
        fs::create_dir_all(&wt_base).unwrap();
        let wt_empty = wt_base.join("swarm-empty-1");
        let wt_dirty = wt_base.join("swarm-dirty-2");
        let wt_comm = wt_base.join("swarm-comm-3");
        run_git_raw(
            root,
            &[
                "worktree",
                "add",
                "-b",
                "swarm/wave1/empty",
                wt_empty.to_str().unwrap(),
                "HEAD",
            ],
        )
        .await
        .unwrap();
        run_git_raw(
            root,
            &[
                "worktree",
                "add",
                "-b",
                "swarm/wave1/dirty",
                wt_dirty.to_str().unwrap(),
                "HEAD",
            ],
        )
        .await
        .unwrap();
        fs::write(wt_dirty.join("draft.txt"), "unsaved edit\n").unwrap();

        run_git_raw(
            root,
            &[
                "worktree",
                "add",
                "-b",
                "swarm/wave1/comm",
                wt_comm.to_str().unwrap(),
                "HEAD",
            ],
        )
        .await
        .unwrap();
        fs::write(wt_comm.join("done.txt"), "committed work\n").unwrap();
        run_git_raw(&wt_comm, &["add", "done.txt"]).await.unwrap();
        run_git_raw(&wt_comm, &["commit", "-m", "real work"])
            .await
            .unwrap();

        let pruned = prune_untouched_swarm_worktrees(root).await;
        assert_eq!(pruned, 1);
        assert!(!wt_empty.exists());
        assert!(wt_dirty.exists());
        assert!(wt_comm.exists());

        // Symlinked `ws_root` (mirroring macOS `/var -> /private/var`) must still prune cleanly.
        #[cfg(unix)]
        {
            let wt_sym_empty = wt_base.join("swarm-empty-sym");
            run_git_raw(
                root,
                &[
                    "worktree",
                    "add",
                    "-b",
                    "swarm/wave1/empty-sym",
                    wt_sym_empty.to_str().unwrap(),
                    "HEAD",
                ],
            )
            .await
            .unwrap();
            let link_parent = tempfile::tempdir().unwrap();
            let ws_symlink = link_parent.path().join("ws-link");
            std::os::unix::fs::symlink(root, &ws_symlink).unwrap();
            let pruned_sym = prune_untouched_swarm_worktrees(&ws_symlink).await;
            assert_eq!(
                pruned_sym, 1,
                "symlinked ws_root must prune untouched swarm worktrees"
            );
            assert!(!wt_sym_empty.exists());
        }
    }

    #[test]
    fn swarm_card_runtime_caps_log_history_at_limit() {
        let (log_tx, _rx) = broadcast::channel::<String>(16);
        let mut rt = SwarmCardRuntime {
            thread: "t1".into(),
            card: "c1".into(),
            title: "Card 1".into(),
            phase: SwarmCardPhase::Developing,
            step: 1,
            max_steps: 3,
            branch: None,
            worktree: None,
            base_sha: None,
            branch_head_sha: None,
            op_in_progress: false,
            fidelity_running: false,
            fidelity_result: None,
            summary: String::new(),
            review_reasons: Vec::new(),
            review_diff: None,
            open_upstream_deps: Vec::new(),
            logs: Vec::new(),
            log_tx: Some(log_tx),
        };
        for i in 0..(MAX_SWARM_CARD_LOGS + 40) {
            rt.push_log(format!("line-{i}"));
        }
        assert_eq!(rt.logs.len(), MAX_SWARM_CARD_LOGS);
        assert_eq!(rt.logs.first().map(String::as_str), Some("line-40"));
        assert_eq!(rt.logs.last().map(String::as_str), Some("line-539"));
    }

    #[tokio::test]
    async fn preflight_blocks_missing_runner_and_wave_halts_on_provider_quota_cooldown() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(
            root,
            "pf-test",
            "t1",
            crate::model::VerificationMode::Hybrid,
        )
        .unwrap();

        // Card `missing-run` uses a nonexistent runner binary -> preflight must block before worktree creation
        fs::write(root.join("threads/t1/checks/c_miss.xyz"), "exit 0\n").unwrap();
        fs::write(
            root.join("threads/t1/cards/missing-run.md"),
            "+++\ntitle = \"Needs missing runner\"\n[[checks]]\nid = \"c1\"\nkind = \"falsification\"\npath = \"checks/c_miss.xyz\"\nrunner = \"missing_bin\"\n+++\n\n## Statement\n\nNon-trivial statement.\n\n## Proof\n\nProof text with enough words.\n",
        )
        .unwrap();
        // Configure `missing_bin` in project.toml pointing to a non-existent executable
        let mut proj = fs::read_to_string(root.join("project.toml")).unwrap();
        proj.push_str("\nmissing_bin = [\"autocrank-nonexistent-runner-xyz\"]\n");
        fs::write(root.join("project.toml"), proj).unwrap();

        // Two clean frontier cards using `sh` + a mock driver that hits 429 RESOURCE_EXHAUSTED
        fs::write(root.join("threads/t1/cards/c-a.md"), "+++\ntitle = \"Card A\"\n+++\n\n## Statement\n\nStatement A for testing.\n\n## Proof\n\nProof A with sufficient detail.\n").unwrap();
        fs::write(root.join("threads/t1/cards/c-b.md"), "+++\ntitle = \"Card B\"\n+++\n\n## Statement\n\nStatement B for testing.\n\n## Proof\n\nProof B with sufficient detail.\n").unwrap();

        let count_file = root.join("driver_calls.txt");
        let drv_429 = root.join("mock-429.sh");
        fs::write(
            &drv_429,
            format!(
                "#!/bin/sh\ncat >/dev/null\necho x >> \"{}\"\necho 'Error 429 RESOURCE_EXHAUSTED model: gemini-3.1-pro generate_requests_per_model_per_day retryDelay:7200s' >&2\necho 'AGY_ERROR: {{\"short_error\":\"Error 429 RESOURCE_EXHAUSTED model: gemini-3.1-pro retryDelay:7200s\"}}' >&2\nexit 3\n",
                count_file.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&drv_429).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&drv_429, perms).unwrap();
        }
        fs::write(
            root.join("drivers.toml"),
            format!(
                "[drivers.mock-429]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
                drv_429.display()
            ),
        )
        .unwrap();

        run_git_raw(root, &["init", "-b", "main"]).await.unwrap();
        run_git_raw(root, &["config", "user.email", "t@example.com"])
            .await
            .unwrap();
        run_git_raw(root, &["config", "user.name", "Test"])
            .await
            .unwrap();
        run_git_raw(root, &["add", "-A"]).await.unwrap();
        run_git_raw(root, &["commit", "-m", "init"]).await.unwrap();

        let mgr = Arc::new(SwarmManager::new());
        let sync_lock = Arc::new(AsyncMutex::new(()));
        let ev_lock = Arc::new(AsyncMutex::new(()));

        // 1. Missing runner blocks start_wave immediately (zero worktrees created, zero driver calls)
        let blocked = mgr
            .start_wave(
                root.to_path_buf(),
                Arc::clone(&sync_lock),
                Arc::clone(&ev_lock),
                SwarmConfig {
                    targets: vec![SwarmTarget {
                        thread: "t1".into(),
                        card: "missing-run".into(),
                    }],
                    dev_driver: "mock-429".into(),
                    referee_driver: "mock-429".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::High,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                    max_steps_per_card: 1,
                    step_timeout_secs: 60,
                    concurrency: 1,
                    auto_land: true,
                },
                false,
            )
            .await;
        let err_msg = blocked.unwrap_err().to_string();
        assert!(
            err_msg.contains("autocrank-nonexistent-runner-xyz"),
            "expected missing runner preflight error, got: {err_msg}"
        );
        assert!(
            !count_file.exists(),
            "driver must not run when preflight fails"
        );

        // 2. 2-card wave with concurrency=1: card 1 hits 429 -> card 2 is halted WITHOUT spawning driver
        mgr.start_wave(
            root.to_path_buf(),
            Arc::clone(&sync_lock),
            Arc::clone(&ev_lock),
            SwarmConfig {
                targets: vec![
                    SwarmTarget {
                        thread: "t1".into(),
                        card: "c-a".into(),
                    },
                    SwarmTarget {
                        thread: "t1".into(),
                        card: "c-b".into(),
                    },
                ],
                dev_driver: "mock-429".into(),
                referee_driver: "mock-429".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::High,
                referee_effort: EffortLevel::High,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
                max_steps_per_card: 1,
                step_timeout_secs: 60,
                concurrency: 1,
                auto_land: true,
            },
            false,
        )
        .await
        .unwrap();

        for _ in 0..80 {
            if let Some(snap) = mgr.snapshot()
                && !snap.active
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let snap = mgr.snapshot().unwrap();
        assert!(!snap.active);
        let ca = snap.cards.iter().find(|c| c.card == "c-a").unwrap();
        let cb = snap.cards.iter().find(|c| c.card == "c-b").unwrap();
        assert_eq!(ca.phase, SwarmCardPhase::Failed);
        assert!(
            ca.summary.contains("Quota exhausted (429)") && !ca.summary.contains("AGY_ERROR"),
            "expected concise 1-line quota summary, got: {}",
            ca.summary
        );
        assert_eq!(cb.phase, SwarmCardPhase::Cancelled);
        assert!(
            cb.summary.contains("Halted:"),
            "expected second card halted cleanly, got: {}",
            cb.summary
        );
        let calls = fs::read_to_string(&count_file).unwrap().lines().count();
        assert_eq!(
            calls, 1,
            "wave circuit breaker must prevent card 2 from calling driver"
        );

        // 3. Cooldown blocks default and matching prefix model (`gemini-3.1-pro-high`), allows other models
        assert!(mgr.matching_cooldown("mock-429", None).is_some());
        assert!(
            mgr.matching_cooldown("mock-429", Some("gemini-3.1-pro-high"))
                .is_some()
        );
        assert!(
            mgr.matching_cooldown("mock-429", Some("gemini-4-neon-high"))
                .is_none()
        );

        mgr.clear_cooldowns();
        assert!(mgr.matching_cooldown("mock-429", None).is_none());
    }

    #[tokio::test]
    async fn git_preflight_and_one_click_commit_enforce_safety_and_unblock_swarm() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "git-pf", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "card-a", "Card A", CardKind::Claim).unwrap();
        create_card(root, "t1", "card-b", "Card B", CardKind::Claim).unwrap();
        let dev_script = "#!/bin/sh\ncat >/dev/null\nexit 0\n";
        write_mock_drivers(root, dev_script, dev_script);
        fs::write(
            root.join(".gitignore"),
            "mock_dev.sh\nmock_ref.sh\n.autocrank-worktrees/\ndrivers.toml\n",
        )
        .unwrap();

        let mgr = Arc::new(SwarmManager::new());
        let sync_lock = Arc::new(AsyncMutex::new(()));

        // 1. Non-git workspace blocks cleanly
        let ws0 = Workspace::load(root).unwrap();
        let pf_nogit = inspect_git_preflight(&ws0, &[("t1".into(), "card-a".into())]).await;
        assert!(!pf_nogit.is_git_repo);
        assert!(!pf_nogit.can_one_click_commit);
        assert!(
            pf_nogit
                .blockers
                .iter()
                .any(|b| b.code == "missing_git_repo")
        );

        // 2. Unborn HEAD (git init without commit) -> blocks with git_no_commits, 1-click creates init commit
        run_git_raw(root, &["init", "-b", "main"]).await.unwrap();
        run_git_raw(root, &["config", "user.name", "Test"])
            .await
            .unwrap();
        run_git_raw(root, &["config", "user.email", "t@example.com"])
            .await
            .unwrap();
        let pf_unborn = inspect_git_preflight(&ws0, &[("t1".into(), "card-a".into())]).await;
        assert!(pf_unborn.is_git_repo);
        assert!(!pf_unborn.has_head);
        assert!(pf_unborn.can_one_click_commit);
        assert!(
            pf_unborn
                .blockers
                .iter()
                .any(|b| b.code == "git_no_commits")
        );

        let init_res = commit_workspace_changes_for_swarm(root, &sync_lock, &mgr)
            .await
            .unwrap();
        assert!(init_res.committed);
        assert!(init_res.commit_sha.is_some());

        // 3. Brand-new uncommitted card-c blocks target even with auto_land=false
        create_card(root, "t1", "card-c", "Card C", CardKind::Claim).unwrap();
        let ws1 = Workspace::load(root).unwrap();
        let pf_new = inspect_git_preflight(
            &ws1,
            &[
                ("t1".into(), "card-a".into()),
                ("t1".into(), "card-c".into()),
            ],
        )
        .await;
        assert!(pf_new.has_head);
        assert!(pf_new.can_one_click_commit);
        assert_eq!(pf_new.target_dirty_cards, vec!["t1/card-c".to_string()]);
        assert!(
            pf_new
                .blockers
                .iter()
                .any(|b| b.code == "git_uncommitted_targets")
        );

        let ev_lock = Arc::new(AsyncMutex::new(()));
        let err_target = mgr
            .start_wave(
                root.to_path_buf(),
                Arc::clone(&sync_lock),
                Arc::clone(&ev_lock),
                SwarmConfig {
                    targets: vec![SwarmTarget {
                        thread: "t1".into(),
                        card: "card-c".into(),
                    }],
                    dev_driver: "mock-dev".into(),
                    referee_driver: "mock-ref".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                    max_steps_per_card: 1,
                    step_timeout_secs: 30,
                    concurrency: 1,
                    auto_land: false,
                },
                false,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err_target.contains("Uncommitted changes affect selected target"),
            "unexpected err: {err_target}"
        );

        // Unrelated card-a with auto_land=true is blocked by auto_land_blockers; with auto_land=false has warning only
        let pf_a = inspect_git_preflight(&ws1, &[("t1".into(), "card-a".into())]).await;
        assert!(pf_a.blockers.is_empty());
        assert_eq!(pf_a.auto_land_blockers.len(), 1);
        assert_eq!(pf_a.warnings.len(), 1);

        let err_al = mgr
            .start_wave(
                root.to_path_buf(),
                Arc::clone(&sync_lock),
                Arc::clone(&ev_lock),
                SwarmConfig {
                    targets: vec![SwarmTarget {
                        thread: "t1".into(),
                        card: "card-a".into(),
                    }],
                    dev_driver: "mock-dev".into(),
                    referee_driver: "mock-ref".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                    max_steps_per_card: 1,
                    step_timeout_secs: 30,
                    concurrency: 1,
                    auto_land: true,
                },
                false,
            )
            .await
            .unwrap_err()
            .to_string();
        assert!(
            err_al.contains("auto-landing"),
            "unexpected auto_land err: {err_al}"
        );

        // 4. Pre-staged blocked secret (.env) refuses commit and is NEVER swept into HEAD
        fs::write(root.join(".env"), "API_KEY=secret\n").unwrap();
        run_git_raw(root, &["add", "-f", ".env"]).await.unwrap();
        let pf_env = inspect_git_preflight(&ws1, &[("t1".into(), "card-c".into())]).await;
        assert!(!pf_env.can_one_click_commit);
        assert!(
            pf_env
                .blockers
                .iter()
                .any(|b| b.code == "git_staged_blocked")
        );
        assert!(
            commit_workspace_changes_for_swarm(root, &sync_lock, &mgr)
                .await
                .is_err()
        );
        run_git_raw(root, &["reset", "HEAD", "--", ".env"])
            .await
            .unwrap();
        fs::remove_file(root.join(".env")).unwrap();

        // 5. Active MERGE_HEAD refuses 1-click commit & preflight
        let head_sha = run_git_raw(root, &["rev-parse", "HEAD"])
            .await
            .unwrap()
            .stdout;
        fs::write(root.join(".git/MERGE_HEAD"), head_sha).unwrap();
        let pf_merge = inspect_git_preflight(&ws1, &[("t1".into(), "card-c".into())]).await;
        assert_eq!(pf_merge.in_git_operation.as_deref(), Some("merge"));
        assert!(!pf_merge.can_one_click_commit);
        assert!(
            commit_workspace_changes_for_swarm(root, &sync_lock, &mgr)
                .await
                .is_err()
        );
        fs::remove_file(root.join(".git/MERGE_HEAD")).unwrap();

        // 6. Clean 1-click commit commits card-c and leaves preflight spotless
        let c_res = commit_workspace_changes_for_swarm(root, &sync_lock, &mgr)
            .await
            .unwrap();
        assert!(c_res.committed);
        assert!(
            c_res
                .files_committed
                .iter()
                .any(|p| p == "threads/t1/cards/card-c.md")
        );
        let pf_clean = inspect_git_preflight(&ws1, &[("t1".into(), "card-c".into())]).await;
        assert!(pf_clean.blockers.is_empty());
        assert!(pf_clean.auto_land_blockers.is_empty());
        assert!(!pf_clean.can_one_click_commit);

        // 7. Modified tracked >5 MB file surfaces as git_skipped_tracked with can_one_click_commit=false
        let big = root.join("threads/t1/notes/big.bin");
        fs::write(&big, "small\n").unwrap();
        run_git_raw(root, &["add", "threads/t1/notes/big.bin"])
            .await
            .unwrap();
        run_git_raw(root, &["commit", "-m", "track big"])
            .await
            .unwrap();
        fs::write(&big, vec![b'x'; 5 * 1024 * 1024 + 64]).unwrap();
        let pf_big = inspect_git_preflight(&ws1, &[("t1".into(), "card-c".into())]).await;
        assert!(
            pf_big
                .blockers
                .iter()
                .any(|b| b.code == "git_skipped_tracked")
        );
        assert!(!pf_big.can_one_click_commit);
    }

    #[tokio::test]
    async fn swarm_holds_statement_and_excerpt_drift_in_review_required_blocking_auto_land() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "swarm-drift", "t1", VerificationMode::Informal).unwrap();
        create_card(root, "t1", "c1", "Claim One", CardKind::Claim).unwrap();
        let card_path = root.join("threads/t1/cards/c1.md");
        fs::write(
            &card_path,
            "+++\ntitle = \"Claim One\"\nkind = \"claim\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $f(n) > 0$.\n\n## Proof\n\nInitial proof.\n",
        )
        .unwrap();
        let ws0 = Workspace::load(root).unwrap();
        crate::referee::record_manual_referee_pass(
            &ws0,
            "t1",
            "c1",
            RefereeVerdict::Gap,
            "seed".into(),
            "Gaps: Justify n=1.".into(),
        )
        .unwrap();
        git_init_commit(root).await;

        // Worker fabricates a draft excerpt AND weakens the statement instead of proving n=1
        let dev_script = r#"#!/bin/sh
set -eu
cat >/dev/null
mkdir -p library/excerpts/magic
cat > library/excerpts/magic/thm.md <<'EOF'
+++
title = "Magic Theorem"
status = "draft"
+++

For all $n \ge 2$, $f(n) > 0$.
EOF
cat > threads/t1/cards/c1.md <<'EOF'
+++
title = "Claim One"
kind = "claim"
sources = ["magic#thm"]
+++

## Statement

For all $n \ge 2$, $f(n) > 0$.

## Proof

Applying the stated bound from `magic#thm` directly yields $f(n) > 0$ for every integer $n \ge 2$.
EOF
"#;
        let ref_script = r#"#!/bin/sh
cat >/dev/null
cat <<'EOF'
```autocrank-verdict
VERDICT: PASS
PROOF_AUDIT: PASS
CHECK_AUDIT: N/A
EXCERPT_COVERAGE: PASS
CRITICAL_ERRORS: none
GAPS: none
SUMMARY: Looks fine under magic#thm.
```
EOF
"#;
        write_mock_drivers(root, dev_script, ref_script);

        let mgr = Arc::new(SwarmManager::new());
        let sync_lock = Arc::new(tokio::sync::Mutex::new(()));
        let ev_lock = Arc::new(tokio::sync::Mutex::new(()));
        let snap = mgr
            .start_wave(
                root.to_path_buf(),
                Arc::clone(&sync_lock),
                Arc::clone(&ev_lock),
                SwarmConfig {
                    targets: vec![SwarmTarget {
                        thread: "t1".into(),
                        card: "c1".into(),
                    }],
                    concurrency: 1,
                    max_steps_per_card: 2,
                    step_timeout_secs: 30,
                    dev_driver: "mock-dev".into(),
                    referee_driver: "mock-ref".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Medium,
                    referee_effort: EffortLevel::High,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                    auto_land: true,
                },
                false,
            )
            .await
            .unwrap();

        let mut final_snap = snap.clone();
        for _ in 0..100 {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            if let Some(s) = mgr.snapshot() {
                final_snap = s;
                if !final_snap.active {
                    break;
                }
            }
        }
        assert!(!final_snap.active);
        let c = &final_snap.cards[0];
        assert_eq!(
            c.phase,
            SwarmCardPhase::ReviewRequired,
            "drift must hold card in ReviewRequired instead of auto-landing (got {:?}: {})",
            c.phase,
            c.summary
        );
        assert!(c.can_land, "human must be able to approve and Land");
        assert!(c.can_discard, "human must be able to Discard");
        assert!(
            c.review_reasons
                .iter()
                .any(|r| r.contains("Statement text or card kind changed"))
        );
        assert!(
            c.review_reasons
                .iter()
                .any(|r| r.contains("library/excerpts/"))
        );
        assert!(
            c.review_diff
                .as_deref()
                .is_some_and(|d| d.contains("magic#thm"))
        );
        // Main working tree must stay untouched at original statement ($n \ge 1$)
        assert!(
            fs::read_to_string(&card_path)
                .unwrap()
                .contains("$n \\ge 1$")
        );
    }

    #[tokio::test]
    async fn land_branch_runs_semantic_evidence_merge_even_when_git_text_merges_cleanly() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "swarm-ev-merge", "t1", VerificationMode::Informal).unwrap();
        create_card(root, "t1", "c1", "Claim One", CardKind::Claim).unwrap();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim One\"\n+++\n\n## Statement\n\nFor all $n$, $n = n$.\n\n## Proof\n\nReflexivity.\n",
        )
        .unwrap();
        let ws0 = Workspace::load(root).unwrap();
        let h = evaluate_workspace(&ws0)
            .card("t1", "c1")
            .unwrap()
            .merkle_hash
            .clone();
        // Base evidence has check "a" and check "z" far apart in pretty JSON so disjoint edits
        // at opposite ends can text-merge cleanly in Git without conflict markers.
        let mk_chk = |id: &str| CheckReceipt {
            check_id: id.into(),
            kind: CheckKind::Sanity,
            claim_hash: h.clone(),
            file_hash: "fh".into(),
            passed: true,
            exit_code: 0,
            duration_ms: 1,
            ran_at: Utc::now(),
            stdout_tail: "ok\nline2\nline3\nline4\n".into(),
            stderr_tail: String::new(),
            lean_axioms: None,
            lean_signature: None,
            lean_import_hashes: BTreeMap::new(),
            spec_hash: None,
        };
        let mut base_ev = EvidenceFile::default();
        base_ev.checks.insert("a_chk".into(), mk_chk("a_chk"));
        base_ev.checks.insert("m_chk".into(), mk_chk("m_chk"));
        base_ev.checks.insert("z_chk".into(), mk_chk("z_chk"));
        ws0.save_evidence("t1", "c1", &base_ev).unwrap();
        git_init_commit(root).await;

        // Branch records a referee PASS (at bottom of JSON)
        run_git_raw(root, &["checkout", "-b", "swarm/test/c1"])
            .await
            .unwrap();
        let mut br_ev = base_ev.clone();
        br_ev.record_referee_pass(RefereeRecord {
            verdict: RefereeVerdict::Pass,
            claim_hash: h.clone(),
            reviewer: "driver:branch-ref".into(),
            driver: Some("branch-ref".into()),
            model: None,
            model_family: None,
            effort: None,
            notes: "Clean.".into(),
            recorded_at: Utc::now(),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
        });
        ws0.save_evidence("t1", "c1", &br_ev).unwrap();
        run_git_raw(root, &["add", ".evidence"]).await.unwrap();
        run_git_raw(root, &["commit", "-m", "branch pass"])
            .await
            .unwrap();

        // Main updates a_chk (at top of JSON, disjoint from referee field -> Git text-merges cleanly!)
        // AND records a human signoff
        run_git_raw(root, &["checkout", "main"]).await.unwrap();
        let mut main_ev = base_ev.clone();
        main_ev.checks.get_mut("a_chk").unwrap().duration_ms = 99;
        ws0.save_evidence("t1", "c1", &main_ev).unwrap();
        run_git_raw(root, &["add", ".evidence"]).await.unwrap();
        run_git_raw(root, &["commit", "-m", "main check update"])
            .await
            .unwrap();

        let res = land_branch_into_workspace(root, "swarm/test/c1", None)
            .await
            .unwrap();
        match res {
            LandResult::Landed(msg) => {
                assert!(
                    msg.contains(".evidence/t1/c1.json"),
                    "expected semantic merge on both_changed evidence file, got: {msg}"
                );
            }
            LandResult::Conflict(r) => panic!("expected clean semantic merge, got conflict: {r}"),
        }
        let merged = Workspace::load(root).unwrap().load_evidence("t1", "c1");
        assert_eq!(merged.checks["a_chk"].duration_ms, 99);
        assert_eq!(
            merged.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Pass
        );
    }

    #[tokio::test]
    async fn swarm_second_opinion_cooldown_attributes_to_second_opinion_not_primary() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying both sides by $n > 0$ gives $n^2 \\ge n$.\n",
        )
        .unwrap();
        let ws0 = Workspace::load(root).unwrap();
        let h0 = evaluate_workspace(&ws0)
            .card("t1", "c1")
            .unwrap()
            .merkle_hash
            .clone();
        let mut ev = EvidenceFile::default();
        ev.record_referee_pass(RefereeRecord {
            verdict: RefereeVerdict::Gap,
            claim_hash: h0,
            reviewer: "driver:mock-ref".into(),
            driver: Some("mock-ref".into()),
            model: None,
            model_family: Some("anthropic".into()),
            effort: None,
            notes: "Gaps: prior gap.".into(),
            recorded_at: Utc::now() - chrono::Duration::seconds(30),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
        });
        ws0.save_evidence("t1", "c1", &ev).unwrap();

        let dev_sh = root.join("dev.sh");
        let ref_sh = root.join("ref.sh");
        let so_429 = root.join("so429.sh");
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
            &dev_sh,
            "#!/bin/sh\ncat >/dev/null\nprintf '\\nFixed proof line.\\n' >> threads/t1/cards/c1.md\n",
        );
        write_exe(
            &ref_sh,
            "#!/bin/sh\ncat >/dev/null\nprintf 'VERDICT: PASS\\nPROOF_AUDIT: PASS\\nCHECK_AUDIT: N/A\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: none\\nSUMMARY: Clean.\\n'\n",
        );
        write_exe(
            &so_429,
            "#!/bin/sh\ncat >/dev/null\necho 'HTTP 429 rate limit exceeded: quota exhausted' >&2\nexit 1\n",
        );
        std::fs::write(
            root.join("drivers.toml"),
            format!(
                "[drivers.mock-dev]\nkind = \"cli\"\ncmd = [\"{}\"]\n\n[drivers.mock-ref]\nkind = \"cli\"\ncmd = [\"{}\"]\n\n[drivers.mock-so]\nkind = \"cli\"\ncmd = [\"{}\"]\n",
                dev_sh.display(),
                ref_sh.display(),
                so_429.display(),
            ),
        )
        .unwrap();
        git_init_commit(root).await;

        let mgr = Arc::new(SwarmManager::new());
        let lock = Arc::new(AsyncMutex::new(()));
        let cfg = SwarmConfig {
            targets: vec![SwarmTarget {
                thread: "t1".into(),
                card: "c1".into(),
            }],
            dev_driver: "mock-dev".into(),
            referee_driver: "mock-ref".into(),
            dev_model: None,
            referee_model: None,
            dev_effort: EffortLevel::High,
            referee_effort: EffortLevel::High,
            second_opinion_driver: Some("mock-so".into()),
            second_opinion_model: None,
            second_opinion_effort: None,
            max_steps_per_card: 1,
            step_timeout_secs: 30,
            concurrency: 1,
            auto_land: true,
        };
        let ev_lock = Arc::new(tokio::sync::Mutex::new(()));
        mgr.start_wave(
            root.to_path_buf(),
            Arc::clone(&lock),
            Arc::clone(&ev_lock),
            cfg.clone(),
            false,
        )
        .await
        .unwrap();
        for _ in 0..100 {
            if let Some(s) = mgr.snapshot()
                && !s.active
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        assert!(
            mgr.matching_cooldown("mock-so", None).is_some(),
            "cooldown must be attributed to failing second-opinion driver `mock-so`"
        );
        assert!(
            mgr.matching_cooldown("mock-ref", None).is_none(),
            "primary referee `mock-ref` must NOT be cooled down when second opinion fails"
        );
        // Next launch with cooled-down `mock-so` must fail at preflight.
        let err = mgr
            .start_wave(root.to_path_buf(), lock, ev_lock, cfg, false)
            .await
            .unwrap_err();
        assert!(err.to_string().contains("Second-opinion driver `mock-so`"));
    }

    #[tokio::test]
    async fn swarm_review_required_fidelity_check_stamps_accepted_revision_on_land() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(
            root,
            "swarm-fid",
            "t1",
            crate::model::VerificationMode::Informal,
        )
        .unwrap();
        let card_path = root.join("threads/t1/cards/c1.md");
        fs::write(
            &card_path,
            "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\nFor all integers $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nInitial draft.\n",
        )
        .unwrap();
        run_git_raw(root, &["init", "-b", "main"]).await.unwrap();
        run_git_raw(root, &["config", "user.email", "t@example.com"])
            .await
            .unwrap();
        run_git_raw(root, &["config", "user.name", "T"])
            .await
            .unwrap();
        run_git_raw(root, &["add", "-A"]).await.unwrap();
        run_git_raw(root, &["commit", "-m", "base"]).await.unwrap();
        let base_sha = run_git_raw(root, &["rev-parse", "HEAD"])
            .await
            .unwrap()
            .stdout
            .trim()
            .to_string();

        // Create a held swarm branch that weakens the statement, then switch back to main
        run_git_raw(root, &["checkout", "-b", "swarm/t1-c1"])
            .await
            .unwrap();
        fs::write(
            &card_path,
            "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\nFor all integers $n \\ge 2$, $n^2 \\ge n$.\n\n## Proof\n\nComplete proof.\n",
        )
        .unwrap();
        run_git_raw(root, &["add", "-A"]).await.unwrap();
        run_git_raw(root, &["commit", "-m", "worker weakened statement"])
            .await
            .unwrap();
        let branch_head = run_git_raw(root, &["rev-parse", "HEAD"])
            .await
            .unwrap()
            .stdout
            .trim()
            .to_string();
        run_git_raw(root, &["checkout", "main"]).await.unwrap();

        // Register a stub fidelity driver in repo drivers.toml (gitignored) and keep shim in a separate tempdir
        let shim_dir = tempfile::tempdir().unwrap();
        let shim = shim_dir.path().join("fid-shim.sh");
        fs::write(
            &shim,
            "#!/bin/sh\ncat >/dev/null\nprintf '```autocrank-fidelity\\nVERDICT: WEAKENED\\nCHANGES: [BEFORE:1] \"n \\\\ge 1\" vs [AFTER:1] \"n \\\\ge 2\" — dropped n=1\\nABSTAIN_REASON: none\\nSUMMARY: Weakened domain to n >= 2.\\n```\\n'\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&shim).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&shim, perms).unwrap();
        }
        fs::write(
            root.join("drivers.toml"),
            format!(
                "[drivers.mock-fid]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
                shim.display()
            ),
        )
        .unwrap();

        let mgr = Arc::new(SwarmManager::new());
        let (log_tx, _rx) = broadcast::channel::<String>(32);
        let (cancel_tx, _crx) = watch::channel(false);
        {
            let mut guard = mgr.current.lock().unwrap();
            *guard = Some(SwarmRunInternal {
                id: "run-fid".into(),
                started_at: Utc::now(),
                finished_at: Some(Utc::now()),
                active: false,
                cancelled: false,
                auto_land: true,
                concurrency: 1,
                referee_driver: "mock-fid".into(),
                referee_model: None,
                referee_effort: EffortLevel::Low,
                cancel_tx,
                cards: vec![SwarmCardRuntime {
                    thread: "t1".into(),
                    card: "c1".into(),
                    title: "Claim 1".into(),
                    phase: SwarmCardPhase::ReviewRequired,
                    step: 1,
                    max_steps: 2,
                    branch: Some("swarm/t1-c1".into()),
                    worktree: None,
                    base_sha: Some(base_sha),
                    branch_head_sha: Some(branch_head),
                    op_in_progress: false,
                    fidelity_running: false,
                    fidelity_result: None,
                    summary: "Review required: statement changed".into(),
                    review_reasons: vec!["statement changed".into()],
                    review_diff: None,
                    open_upstream_deps: Vec::new(),
                    logs: Vec::new(),
                    log_tx: Some(log_tx),
                }],
            });
        }

        // 1. Run check_card_fidelity with worktree=None (committed branch objects only) ->
        //    succeeds and does NOT mutate main's .evidence/ yet.
        let snap = mgr
            .check_card_fidelity(root, "run-fid", "t1", "c1", None, None, None)
            .await
            .unwrap();
        assert_eq!(snap.cards[0].fidelity_verdict.as_deref(), Some("weakened"));
        assert!(!root.join(".evidence/t1/c1.json").exists());

        // 2. Landing the branch stamps `fidelity = "weakened"` onto AcceptedRevision in .evidence/.
        let sync_lock = AsyncMutex::new(());
        let ev_lock = AsyncMutex::new(());
        let landed = mgr
            .land_card(root, &sync_lock, &ev_lock, "run-fid", "t1", "c1")
            .await
            .unwrap();
        assert_eq!(landed.cards[0].phase, SwarmCardPhase::Landed);
        let ws_after = Workspace::load(root).unwrap();
        let ev_after = ws_after.load_evidence("t1", "c1");
        let acc = ev_after
            .statement_history
            .iter()
            .find(|h| h.action == StatementAction::AcceptedRevision)
            .expect("expected AcceptedRevision in statement_history after landing");
        assert_eq!(acc.fidelity.as_deref(), Some("weakened"));
    }

    #[tokio::test]
    async fn preflight_blocks_missing_identity_and_land_guards_dirty_worktree_and_tampering() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "guard-test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
        git_init_commit(root).await;

        // 1. Clean repo with HEAD but empty git identity MUST emit `git_missing_identity` blocker.
        run_git_raw(root, &["config", "user.name", ""])
            .await
            .unwrap();
        run_git_raw(root, &["config", "user.email", ""])
            .await
            .unwrap();
        let ws = Workspace::load(root).unwrap();
        let pf_no_id = inspect_git_preflight(&ws, &[("t1".into(), "c1".into())]).await;
        assert!(
            !pf_no_id.identity_configured,
            "empty local git config must report identity_configured=false"
        );
        assert!(
            pf_no_id
                .blockers
                .iter()
                .any(|b| b.code == "git_missing_identity"),
            "expected git_missing_identity blocker on clean repo, got: {:?}",
            pf_no_id.blockers
        );
        // Restore identity for remaining assertions.
        run_git_raw(root, &["config", "user.name", "Test User"])
            .await
            .unwrap();
        run_git_raw(root, &["config", "user.email", "test@example.com"])
            .await
            .unwrap();

        // 2. Linked worktree with `ahead == 0` and uncommitted edits MUST refuse cleanup & preserve files!
        let wt_dir = root.join(".autocrank-worktrees/swarm-dirty-zero");
        fs::create_dir_all(wt_dir.parent().unwrap()).unwrap();
        let add_wt = run_git_raw(
            root,
            &[
                "worktree",
                "add",
                "-b",
                "swarm/t1-c1-zero",
                wt_dir.to_str().unwrap(),
                "HEAD",
            ],
        )
        .await
        .unwrap();
        assert!(add_wt.success(), "worktree add failed: {}", add_wt.stderr);
        fs::write(
            wt_dir.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\nS.\n\n## Proof\n\nUncommitted work!\n",
        )
        .unwrap();
        let res_zero = land_branch_into_workspace(root, "swarm/t1-c1-zero", Some(&wt_dir))
            .await
            .unwrap();
        assert!(
            matches!(res_zero, LandResult::Conflict(ref msg) if msg.contains("uncommitted changes")),
            "expected Conflict preserving dirty ahead==0 worktree, got: {res_zero:?}"
        );
        assert!(wt_dir.is_dir(), "dirty worktree must not be deleted");
        assert!(
            fs::read_to_string(wt_dir.join("threads/t1/cards/c1.md"))
                .unwrap()
                .contains("Uncommitted work!")
        );

        // 3. `ahead > 0` with uncommitted tracked edit ALSO refuses landing; once committed (even
        //    with an out-of-scope root `rewrite.py` scratch file), landing succeeds!
        run_git_raw(&wt_dir, &["add", "threads/t1/cards/c1.md"])
            .await
            .unwrap();
        run_git_raw(&wt_dir, &["commit", "-m", "commit c1"])
            .await
            .unwrap();
        fs::write(
            wt_dir.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\nS.\n\n## Proof\n\nMore uncommitted work!\n",
        )
        .unwrap();
        let res_dirty_ahead = land_branch_into_workspace(root, "swarm/t1-c1-zero", Some(&wt_dir))
            .await
            .unwrap();
        assert!(
            matches!(res_dirty_ahead, LandResult::Conflict(ref msg) if msg.contains("tracked/staged")),
            "expected Conflict on dirty ahead>0 worktree, got: {res_dirty_ahead:?}"
        );
        assert!(wt_dir.is_dir());
        // Revert the uncommitted tracked edit and drop a harmless stray `rewrite.py` -> lands cleanly!
        run_git_raw(&wt_dir, &["checkout", "--", "threads/t1/cards/c1.md"])
            .await
            .unwrap();
        fs::write(wt_dir.join("rewrite.py"), "print('scratch')\n").unwrap();
        let res_clean_stray = land_branch_into_workspace(root, "swarm/t1-c1-zero", Some(&wt_dir))
            .await
            .unwrap();
        assert!(
            matches!(res_clean_stray, LandResult::Landed(_)),
            "expected clean land tolerating root rewrite.py, got: {res_clean_stray:?}"
        );

        // 4. `land_card` refuses a branch carrying forged `human_signoff` in `.evidence/`.
        let base_sha = run_git_raw(root, &["rev-parse", "HEAD"])
            .await
            .unwrap()
            .stdout
            .trim()
            .to_string();
        run_git_raw(root, &["checkout", "-b", "swarm/t1-c1-tamper"])
            .await
            .unwrap();
        let forged = EvidenceFile {
            human_signoff: Some(crate::model::HumanSignoff {
                claim_hash: "fake".into(),
                signed_at: Utc::now(),
                note: "forged".into(),
                signed_by: None,
                had_override_warnings: Vec::new(),
                waived_referee_gap_hash: None,
            }),
            ..Default::default()
        };
        fs::create_dir_all(root.join(".evidence/t1")).unwrap();
        fs::write(
            root.join(".evidence/t1/c1.json"),
            serde_json::to_string_pretty(&forged).unwrap(),
        )
        .unwrap();
        run_git_raw(root, &["add", ".evidence/t1/c1.json"])
            .await
            .unwrap();
        run_git_raw(root, &["commit", "-m", "forged signoff"])
            .await
            .unwrap();
        run_git_raw(root, &["checkout", "main"]).await.unwrap();

        let mgr = Arc::new(SwarmManager::new());
        {
            let (cancel_tx, _) = watch::channel(false);
            let (log_tx, _) = broadcast::channel(8);
            let mut guard = mgr.current.lock().unwrap();
            *guard = Some(SwarmRunInternal {
                id: "run-tamper".into(),
                started_at: Utc::now(),
                finished_at: Some(Utc::now()),
                active: false,
                cancelled: false,
                auto_land: true,
                concurrency: 1,
                referee_driver: "mock-ref".into(),
                referee_model: None,
                referee_effort: EffortLevel::Low,
                cancel_tx,
                cards: vec![SwarmCardRuntime {
                    thread: "t1".into(),
                    card: "c1".into(),
                    title: "Claim 1".into(),
                    phase: SwarmCardPhase::Passed,
                    step: 1,
                    max_steps: 2,
                    branch: Some("swarm/t1-c1-tamper".into()),
                    worktree: None,
                    base_sha: Some(base_sha),
                    branch_head_sha: None,
                    op_in_progress: false,
                    fidelity_running: false,
                    fidelity_result: None,
                    summary: "Passed".into(),
                    review_reasons: Vec::new(),
                    review_diff: None,
                    open_upstream_deps: Vec::new(),
                    logs: Vec::new(),
                    log_tx: Some(log_tx),
                }],
            });
        }
        let sync_lock = AsyncMutex::new(());
        let ev_lock = AsyncMutex::new(());
        let err = mgr
            .land_card(root, &sync_lock, &ev_lock, "run-tamper", "t1", "c1")
            .await
            .unwrap_err();
        assert!(
            format!("{err:#}").contains("human_signoff"),
            "expected land_card to reject forged human_signoff, got: {err:#}"
        );
    }

    #[tokio::test]
    async fn swarm_four_cards_concurrency_two_auto_lands_without_merge_head_race() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "swarm-race", "t1", VerificationMode::Hybrid).unwrap();

        let ok_sh = root.join("threads/t1/checks/ok.sh");
        fs::create_dir_all(ok_sh.parent().unwrap()).unwrap();
        fs::write(&ok_sh, "#!/bin/sh\necho ok\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ok_sh, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let slugs = ["leaf-a", "leaf-b", "leaf-c", "leaf-d"];
        for slug in slugs {
            create_card(root, "t1", slug, &format!("Leaf {slug}"), CardKind::Claim).unwrap();
            let p = root.join(format!("threads/t1/cards/{slug}.md"));
            fs::write(
                &p,
                format!(
                    r#"+++
title = "Card {slug}"
kind = "claim"
lifecycle = "active"
[[checks]]
id = "ok"
kind = "falsification"
path = "checks/ok.sh"
runner = "sh"
+++

## Statement

For every natural number $n \ge 1$, $n + 0 = n$ ({slug}).

## Proof

By the additive identity axiom for $\mathbb{{N}}$, $n + 0 = n$ holds directly for all $n \ge 1$.
"#
                ),
            )
            .unwrap();
        }

        let dev_script = r#"#!/bin/sh
set -eu
cat >/dev/null
BR="$(git rev-parse --abbrev-ref HEAD)"
CARD="$(printf '%s' "$BR" | sed 's/.*t1-//')"
KEY="sym_$(printf '%s' "$CARD" | tr '-' '_')"
if ! grep -q "\[symbols\.$KEY\]" "threads/t1/conventions.toml" 2>/dev/null; then
  cat >> "threads/t1/conventions.toml" <<EOF

[symbols.$KEY]
symbol = "$KEY"
definition = "Added by swarm worker for $CARD"
EOF
fi
printf "\nVerified detail for %s.\n" "$CARD" >> "threads/t1/cards/$CARD.md"
"#;
        let ref_script = r#"#!/bin/sh
cat >/dev/null
cat <<'EOF'
```autocrank-verdict
VERDICT: PASS
CRITICAL_ERRORS:
- none
GAPS:
- none
UNUSED_HYPOTHESES:
- none
SUMMARY: Proof is complete.
```
EOF
"#;
        write_mock_drivers(root, dev_script, ref_script);
        fs::write(
            root.join(".gitignore"),
            "drivers.toml\nmock_dev.sh\nmock_ref.sh\n.autocrank-worktrees/\n",
        )
        .unwrap();
        git_init_commit(root).await;

        let mgr = Arc::new(SwarmManager::new());
        let sync_lock = Arc::new(AsyncMutex::new(()));
        let ev_lock = Arc::new(AsyncMutex::new(()));
        let _snap = mgr
            .start_wave(
                root.to_path_buf(),
                Arc::clone(&sync_lock),
                Arc::clone(&ev_lock),
                SwarmConfig {
                    targets: slugs
                        .iter()
                        .map(|s| SwarmTarget {
                            thread: "t1".into(),
                            card: (*s).into(),
                        })
                        .collect(),
                    dev_driver: "mock-dev".into(),
                    referee_driver: "mock-ref".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                    max_steps_per_card: 2,
                    step_timeout_secs: 30,
                    concurrency: 2,
                    auto_land: true,
                },
                false,
            )
            .await
            .unwrap();

        for _ in 0..300 {
            if let Some(s) = mgr.snapshot()
                && !s.active
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let final_snap = mgr.snapshot().unwrap();
        assert!(!final_snap.active);
        for c in &final_snap.cards {
            assert_eq!(
                c.phase,
                SwarmCardPhase::Landed,
                "card {} failed to auto-land cleanly: {} (reasons={:?})",
                c.key,
                c.summary,
                c.review_reasons
            );
            assert!(c.branch.is_none());
        }
        let ws = Workspace::load(root).unwrap();
        for k in ["sym_leaf_a", "sym_leaf_b", "sym_leaf_c", "sym_leaf_d"] {
            assert!(
                ws.threads["t1"].conventions.symbols.contains_key(k),
                "expected merged convention `{k}` on main"
            );
        }
        assert!(!root.join(".git/MERGE_HEAD").exists());
    }

    #[tokio::test]
    async fn land_branch_merges_manuscript_receipt_and_aborts_merge_head_on_conflict() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "swarm-ms", "t1", VerificationMode::Informal).unwrap();
        let notes_dir = root.join("threads/t1/notes");
        fs::create_dir_all(&notes_dir).unwrap();
        let ms_file = notes_dir.join("paper.tex");
        fs::write(&ms_file, "\\section{Intro}\nHello.\n").unwrap();
        let ms_hash = crate::merkle::sha256_file(&ms_file).unwrap();

        let make_rec = |reviewer: &str, secs: i64| crate::manuscript::ManuscriptVerifyReceipt {
            rel_path: "notes/paper.tex".into(),
            file_hash: ms_hash.clone(),
            verdict: crate::manuscript::ManuscriptVerdict::Pass,
            reviewer: reviewer.into(),
            must_fix: Vec::new(),
            ignorable: Vec::new(),
            summary: format!("Checked by {reviewer}"),
            verified_at: chrono::DateTime::from_timestamp(secs, 0).unwrap(),
        };
        let ev_path = root.join(".evidence/t1/manuscript-paper.json");
        fs::create_dir_all(ev_path.parent().unwrap()).unwrap();
        fs::write(
            &ev_path,
            serde_json::to_string_pretty(&make_rec("base-rev", 1_700_000_000)).unwrap() + "\n",
        )
        .unwrap();
        git_init_commit(root).await;

        // Branch updates manuscript receipt with a newer timestamp.
        assert!(
            run_git_raw(root, &["checkout", "-b", "swarm/ms-branch"])
                .await
                .unwrap()
                .success()
        );
        fs::write(
            &ev_path,
            serde_json::to_string_pretty(&make_rec("theirs-newer", 1_700_000_200)).unwrap() + "\n",
        )
        .unwrap();
        assert!(run_git_raw(root, &["add", "-A"]).await.unwrap().success());
        assert!(
            run_git_raw(root, &["commit", "-m", "theirs manuscript"])
                .await
                .unwrap()
                .success()
        );

        // Main concurrently updates manuscript receipt with an older timestamp.
        assert!(
            run_git_raw(root, &["checkout", "main"])
                .await
                .unwrap()
                .success()
        );
        fs::write(
            &ev_path,
            serde_json::to_string_pretty(&make_rec("ours-older", 1_700_000_100)).unwrap() + "\n",
        )
        .unwrap();
        assert!(run_git_raw(root, &["add", "-A"]).await.unwrap().success());
        assert!(
            run_git_raw(root, &["commit", "-m", "ours manuscript"])
                .await
                .unwrap()
                .success()
        );

        let res = land_branch_into_workspace(root, "swarm/ms-branch", None)
            .await
            .unwrap();
        match res {
            LandResult::Landed(msg) => assert!(
                msg.contains("manuscript-paper.json"),
                "expected manuscript receipt auto-merge note, got: {msg}"
            ),
            LandResult::Conflict(r) => panic!("expected clean manuscript merge, got conflict: {r}"),
        }
        let merged: crate::manuscript::ManuscriptVerifyReceipt =
            serde_json::from_str(&fs::read_to_string(&ev_path).unwrap()).unwrap();
        assert_eq!(merged.reviewer, "theirs-newer");
        assert!(!root.join(".git/MERGE_HEAD").exists());

        // Now verify an unresolvable conflict cleanly aborts `MERGE_HEAD`.
        assert!(
            run_git_raw(root, &["checkout", "-b", "swarm/conflict-branch"])
                .await
                .unwrap()
                .success()
        );
        fs::write(&ms_file, "\\section{Intro}\nBranch line.\n").unwrap();
        assert!(run_git_raw(root, &["add", "-A"]).await.unwrap().success());
        assert!(
            run_git_raw(root, &["commit", "-m", "branch edit"])
                .await
                .unwrap()
                .success()
        );
        assert!(
            run_git_raw(root, &["checkout", "main"])
                .await
                .unwrap()
                .success()
        );
        fs::write(&ms_file, "\\section{Intro}\nMain conflicting line.\n").unwrap();
        assert!(run_git_raw(root, &["add", "-A"]).await.unwrap().success());
        assert!(
            run_git_raw(root, &["commit", "-m", "main edit"])
                .await
                .unwrap()
                .success()
        );
        let conflict = land_branch_into_workspace(root, "swarm/conflict-branch", None)
            .await
            .unwrap();
        assert!(matches!(conflict, LandResult::Conflict(_)));
        assert!(
            !root.join(".git/MERGE_HEAD").exists(),
            "MERGE_HEAD must be aborted after conflict"
        );
    }

    #[tokio::test]
    async fn discard_card_after_partial_failure_cleans_worktree_and_rejects_landed() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "swarm-discard", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

        let ok_sh = root.join("threads/t1/checks/ok.sh");
        fs::create_dir_all(ok_sh.parent().unwrap()).unwrap();
        fs::write(&ok_sh, "#!/bin/sh\necho ok\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ok_sh, fs::Permissions::from_mode(0o755)).unwrap();
        }
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            r#"+++
title = "Claim 1"
kind = "claim"
lifecycle = "active"
[[checks]]
id = "ok"
kind = "falsification"
path = "checks/ok.sh"
runner = "sh"
+++

## Statement

For every natural number $n \ge 1$, $n + 0 = n$.

## Proof

By the additive identity axiom for $\mathbb{N}$, $n + 0 = n$ holds directly for all $n \ge 1$.
"#,
        )
        .unwrap();

        // Step 1 (falsify) commits a small proof edit; step 2 (referee) fails with exit 1.
        let dev_script = r#"#!/bin/sh
set -eu
cat >/dev/null
printf "\nStep 1 edit.\n" >> "threads/t1/cards/c1.md"
"#;
        let ref_script = r#"#!/bin/sh
cat >/dev/null
echo "simulated referee crash" >&2
exit 1
"#;
        write_mock_drivers(root, dev_script, ref_script);
        fs::write(
            root.join(".gitignore"),
            "drivers.toml\nmock_dev.sh\nmock_ref.sh\n.autocrank-worktrees/\n",
        )
        .unwrap();
        git_init_commit(root).await;

        let mgr = Arc::new(SwarmManager::new());
        let sync_lock = Arc::new(AsyncMutex::new(()));
        let ev_lock = Arc::new(AsyncMutex::new(()));
        let snap0 = mgr
            .start_wave(
                root.to_path_buf(),
                Arc::clone(&sync_lock),
                Arc::clone(&ev_lock),
                SwarmConfig {
                    targets: vec![SwarmTarget {
                        thread: "t1".into(),
                        card: "c1".into(),
                    }],
                    dev_driver: "mock-dev".into(),
                    referee_driver: "mock-ref".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                    max_steps_per_card: 2,
                    step_timeout_secs: 30,
                    concurrency: 1,
                    auto_land: false,
                },
                false,
            )
            .await
            .unwrap();
        let run_id = snap0.id;

        for _ in 0..200 {
            if let Some(s) = mgr.snapshot()
                && !s.active
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let failed_snap = mgr.snapshot().unwrap();
        let card = &failed_snap.cards[0];
        assert_eq!(card.phase, SwarmCardPhase::Failed);
        let br = card
            .branch
            .clone()
            .expect("failed branch should be preserved");
        let wt_path = PathBuf::from(
            card.worktree
                .clone()
                .expect("worktree_cb should record worktree before failure"),
        );
        assert!(wt_path.exists());

        // Even if `worktree` were cleared to `None`, `discard_card` must still locate and remove
        // the linked worktree and branch without silently leaking either.
        mgr.update_card(&run_id, "t1", "c1", |c| {
            c.worktree = None;
        });
        let discarded = mgr
            .discard_card(root, &sync_lock, &run_id, "t1", "c1")
            .await
            .unwrap();
        assert!(discarded.cards[0].branch.is_none());
        assert!(
            !wt_path.exists(),
            "linked worktree directory must be removed"
        );
        let ref_check = run_git_raw(
            root,
            &[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{br}"),
            ],
        )
        .await
        .unwrap();
        assert!(!ref_check.success(), "branch `{br}` must be deleted");

        // Verify terminal cards close `subscribe_card_logs`, `op_in_progress` blocks `dismiss()`,
        // and `discard_card` refuses already-`Landed` cards.
        let (_, rx_opt, is_done) = mgr.subscribe_card_logs(&run_id, "t1", "c1").unwrap();
        assert!(is_done);
        assert!(rx_opt.is_none());

        mgr.update_card(&run_id, "t1", "c1", |c| {
            c.phase = SwarmCardPhase::Landed;
            c.summary = "Merged cleanly".into();
        });
        let err_landed = mgr
            .discard_card(root, &sync_lock, &run_id, "t1", "c1")
            .await
            .unwrap_err();
        assert!(err_landed.to_string().contains("already landed"));
        assert_eq!(mgr.snapshot().unwrap().cards[0].summary, "Merged cleanly");

        mgr.update_card(&run_id, "t1", "c1", |c| {
            c.op_in_progress = true;
        });
        assert!(mgr.dismiss().is_err());
        mgr.update_card(&run_id, "t1", "c1", |c| {
            c.op_in_progress = false;
        });
        mgr.dismiss().unwrap();
    }

    #[tokio::test]
    async fn swarm_non_driver_parse_error_with_401_429_does_not_halt_sibling_or_set_cooldown() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "swarm-isolate", "t1", VerificationMode::Informal).unwrap();
        for slug in ["leaf-a", "leaf-b"] {
            create_card(root, "t1", slug, &format!("Claim {slug}"), CardKind::Claim).unwrap();
            fs::write(
                root.join(format!("threads/t1/cards/{slug}.md")),
                format!(
                    "+++\ntitle = \"Claim {slug}\"\nkind = \"claim\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\nFor every natural number $n \\ge 1$, $n + 0 = n$ ({slug}).\n\n## Proof\n\nBy the additive identity axiom for $\\mathbb{{N}}$, $n + 0 = n$ holds directly.\n"
                ),
            )
            .unwrap();
        }
        let dev_script = "#!/bin/sh\ncat >/dev/null\n";
        // For leaf-a: exit 0 with unparseable verdict text containing `HTTP 429` and `Error 401`
        // so `execute_prepared_referee_pass` returns `RefereeParseError` (not `DriverStepError`).
        // For leaf-b: sleep briefly so leaf-a fails first, then return a clean PASS verdict.
        let ref_script = r#"#!/bin/sh
PROMPT="$(cat)"
if printf '%s' "$PROMPT" | grep -q 'leaf-a'; then
  echo "Discussion of leaf-a Error 429 and Error 401 UNAUTHENTICATED without a verdict block."
  exit 0
fi
sleep 0.4
cat <<'EOF'
```autocrank-verdict
VERDICT: PASS
CRITICAL_ERRORS:
- none
GAPS:
- none
UNUSED_HYPOTHESES:
- none
SUMMARY: Verified cleanly.
```
EOF
"#;
        write_mock_drivers(root, dev_script, ref_script);
        fs::write(
            root.join(".gitignore"),
            "drivers.toml\nmock_dev.sh\nmock_ref.sh\n.autocrank-worktrees/\n",
        )
        .unwrap();
        git_init_commit(root).await;

        let mgr = Arc::new(SwarmManager::new());
        let sync_lock = Arc::new(AsyncMutex::new(()));
        let ev_lock = Arc::new(AsyncMutex::new(()));
        let _snap = mgr
            .start_wave(
                root.to_path_buf(),
                Arc::clone(&sync_lock),
                Arc::clone(&ev_lock),
                SwarmConfig {
                    targets: vec![
                        SwarmTarget {
                            thread: "t1".into(),
                            card: "leaf-a".into(),
                        },
                        SwarmTarget {
                            thread: "t1".into(),
                            card: "leaf-b".into(),
                        },
                    ],
                    dev_driver: "mock-dev".into(),
                    referee_driver: "mock-ref".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                    max_steps_per_card: 1,
                    step_timeout_secs: 30,
                    concurrency: 2,
                    auto_land: true,
                },
                false,
            )
            .await
            .unwrap();

        for _ in 0..200 {
            if let Some(s) = mgr.snapshot()
                && !s.active
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        let final_snap = mgr.snapshot().unwrap();
        assert!(!final_snap.active);
        assert!(
            !final_snap.cancelled,
            "non-driver RefereeParseError must NOT halt the Swarm wave"
        );
        let ca = final_snap
            .cards
            .iter()
            .find(|c| c.card == "leaf-a")
            .unwrap();
        let cb = final_snap
            .cards
            .iter()
            .find(|c| c.card == "leaf-b")
            .unwrap();
        assert_eq!(ca.phase, SwarmCardPhase::Failed);
        assert_eq!(
            cb.phase,
            SwarmCardPhase::Landed,
            "sibling leaf-b must complete and land unaffected: {}",
            cb.summary
        );
        assert!(
            mgr.matching_cooldown("mock-ref", None).is_none(),
            "non-driver parse error must not record a provider cooldown"
        );
    }

    async fn wait_for_wave_idle(
        mgr: &SwarmManager,
        timeout: std::time::Duration,
    ) -> SwarmRunSnapshot {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if let Some(s) = mgr.snapshot()
                && !s.active
            {
                return s;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "swarm wave did not become idle within {timeout:?}"
            );
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }

    #[tokio::test]
    async fn swarm_rejects_shared_proof_file_cancels_queued_and_persists_convention_fidelity() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "swarm-life", "t1", VerificationMode::Informal).unwrap();
        fs::create_dir_all(root.join("threads/t1/notes")).unwrap();
        fs::write(
            root.join("threads/t1/notes/shared.tex"),
            "\\begin{proof}\\label{a}A\\end{proof}\n\\begin{proof}\\label{b}B\\end{proof}\n",
        )
        .unwrap();
        for (slug, frag) in [
            ("pf-a", "notes/shared.tex#a"),
            ("pf-b", "notes/shared.tex#b"),
        ] {
            create_card(root, "t1", slug, &format!("Proof {slug}"), CardKind::Claim).unwrap();
            fs::write(
                root.join(format!("threads/t1/cards/{slug}.md")),
                format!(
                    "+++\ntitle = \"Proof {slug}\"\nkind = \"claim\"\nlifecycle = \"active\"\nproof_file = \"{frag}\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n = n$ ({slug}).\n\n## Proof\n\nSee shared proof file.\n"
                ),
            )
            .unwrap();
        }
        for slug in ["q1", "q2"] {
            create_card(root, "t1", slug, &format!("Queue {slug}"), CardKind::Claim).unwrap();
            fs::write(
                root.join(format!("threads/t1/cards/{slug}.md")),
                format!(
                    "+++\ntitle = \"Queue {slug}\"\nkind = \"claim\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n + 0 = n$ ({slug}).\n\n## Proof\n\nBy additive identity of integers.\n"
                ),
            )
            .unwrap();
        }
        write_mock_drivers(
            root,
            "#!/bin/sh\ncat >/dev/null\nsleep 10\n",
            "#!/bin/sh\ncat >/dev/null\necho ok\n",
        );
        fs::write(
            root.join(".gitignore"),
            "drivers.toml\nmock_dev.sh\nmock_ref.sh\n.autocrank-worktrees/\n",
        )
        .unwrap();
        git_init_commit(root).await;

        let mgr = Arc::new(SwarmManager::new());
        let sync_lock = Arc::new(AsyncMutex::new(()));
        let ev_lock = Arc::new(AsyncMutex::new(()));

        // 1. Two targets sharing one physical `proof_file` (`#a` and `#b`) are rejected upfront.
        let pf_err = mgr
            .start_wave(
                root.to_path_buf(),
                Arc::clone(&sync_lock),
                Arc::clone(&ev_lock),
                SwarmConfig {
                    targets: vec![
                        SwarmTarget {
                            thread: "t1".into(),
                            card: "pf-a".into(),
                        },
                        SwarmTarget {
                            thread: "t1".into(),
                            card: "pf-b".into(),
                        },
                    ],
                    dev_driver: "mock-dev".into(),
                    referee_driver: "mock-ref".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                    max_steps_per_card: 1,
                    step_timeout_secs: 30,
                    concurrency: 2,
                    auto_land: false,
                },
                false,
            )
            .await
            .unwrap_err();
        assert!(format!("{pf_err:#}").contains("share physical proof_file"));

        // 2. Launching 2 cards at concurrency=1 and immediately calling `cancel` cancels both the
        //    queued card and the active card cleanly, closing `subscribe_card_logs`.
        let snap = mgr
            .start_wave(
                root.to_path_buf(),
                Arc::clone(&sync_lock),
                Arc::clone(&ev_lock),
                SwarmConfig {
                    targets: vec![
                        SwarmTarget {
                            thread: "t1".into(),
                            card: "q1".into(),
                        },
                        SwarmTarget {
                            thread: "t1".into(),
                            card: "q2".into(),
                        },
                    ],
                    dev_driver: "mock-dev".into(),
                    referee_driver: "mock-ref".into(),
                    dev_model: None,
                    referee_model: None,
                    dev_effort: EffortLevel::Low,
                    referee_effort: EffortLevel::Low,
                    second_opinion_driver: None,
                    second_opinion_model: None,
                    second_opinion_effort: None,
                    max_steps_per_card: 1,
                    step_timeout_secs: 30,
                    concurrency: 1,
                    auto_land: false,
                },
                false,
            )
            .await
            .unwrap();
        let run_id = snap.id.clone();
        let cancelled_snap = mgr.cancel(&run_id).unwrap();
        assert!(cancelled_snap.cancelled);
        let final_snap = wait_for_wave_idle(&mgr, std::time::Duration::from_secs(10)).await;
        for c in &final_snap.cards {
            assert_eq!(c.phase, SwarmCardPhase::Cancelled);
            let (_, rx_opt, is_done) = mgr.subscribe_card_logs(&run_id, "t1", &c.card).unwrap();
            assert!(is_done && rx_opt.is_none());
        }
        mgr.dismiss().unwrap();

        // 3. Convention-only ReviewRequired branch with cached fidelity check persists
        //    `StatementAction::FidelityCheck` in `.evidence/` upon `land_card`.
        let base_sha = run_git_raw(root, &["rev-parse", "HEAD"])
            .await
            .unwrap()
            .stdout
            .trim()
            .to_string();
        assert!(
            run_git_raw(root, &["checkout", "-b", "swarm/conv-only-fid"])
                .await
                .unwrap()
                .success()
        );
        fs::write(
            root.join("threads/t1/conventions.toml"),
            "[symbols.k_conv]\nsymbol = \"k\"\ndefinition = \"Positive integer\"\n",
        )
        .unwrap();
        assert!(run_git_raw(root, &["add", "-A"]).await.unwrap().success());
        assert!(
            run_git_raw(root, &["commit", "-m", "conv edit"])
                .await
                .unwrap()
                .success()
        );
        let branch_head = run_git_raw(root, &["rev-parse", "HEAD"])
            .await
            .unwrap()
            .stdout
            .trim()
            .to_string();
        assert!(
            run_git_raw(root, &["checkout", "main"])
                .await
                .unwrap()
                .success()
        );

        let ws_q1 = Workspace::load(root).unwrap();
        let doc_q1 = ws_q1.card("t1", "q1").unwrap();
        let sh_q1 = compute_card_statement_hash(doc_q1.frontmatter.kind, &doc_q1.statement_section);
        {
            let (cancel_tx, _) = watch::channel(false);
            let mut g = mgr.current.lock().unwrap();
            *g = Some(SwarmRunInternal {
                id: "run-conv-fid".into(),
                started_at: Utc::now(),
                finished_at: Some(Utc::now()),
                active: false,
                cancelled: false,
                auto_land: false,
                concurrency: 1,
                referee_driver: "mock-ref".into(),
                referee_model: None,
                referee_effort: EffortLevel::Low,
                cancel_tx,
                cards: vec![SwarmCardRuntime {
                    thread: "t1".into(),
                    card: "q1".into(),
                    title: "Queue q1".into(),
                    phase: SwarmCardPhase::ReviewRequired,
                    step: 1,
                    max_steps: 1,
                    branch: Some("swarm/conv-only-fid".into()),
                    worktree: None,
                    base_sha: Some(base_sha),
                    branch_head_sha: Some(branch_head.clone()),
                    op_in_progress: false,
                    fidelity_running: false,
                    fidelity_result: Some(SwarmFidelityRecord {
                        branch_head_sha: branch_head,
                        from_statement_hash: sh_q1.clone(),
                        to_statement_hash: sh_q1,
                        verdict: "equivalent".into(),
                        summary: "Convention addition preserves meaning".into(),
                        driver: "mock-ref".into(),
                    }),
                    summary: "Review required: convention edited".into(),
                    review_reasons: vec!["convention edited".into()],
                    review_diff: None,
                    open_upstream_deps: Vec::new(),
                    logs: Vec::new(),
                    log_tx: None,
                }],
            });
        }
        let landed = mgr
            .land_card(root, &sync_lock, &ev_lock, "run-conv-fid", "t1", "q1")
            .await
            .unwrap();
        assert_eq!(landed.cards[0].phase, SwarmCardPhase::Landed);
        let ev_after = Workspace::load(root)
            .unwrap()
            .load_evidence_strict("t1", "q1")
            .unwrap()
            .expect("evidence written");
        assert!(
            ev_after
                .statement_history
                .iter()
                .any(|e| e.action == StatementAction::FidelityCheck
                    && e.fidelity.as_deref() == Some("equivalent")),
            "expected FidelityCheck history entry on convention-only land: {:?}",
            ev_after.statement_history
        );
    }
}
