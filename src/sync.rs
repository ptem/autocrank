mod conflicts;
mod evidence;
mod stage;
mod status;
#[cfg(test)]
mod tests;

use conflicts::{ResumeConflictScan, collect_resume_conflicts};
pub use conflicts::{abort_sync, read_conflict_versions, resolve_sync_conflict};
use evidence::detect_card_ev_renames;
pub(crate) use evidence::resolve_deferred_evidence;
use stage::{
    ensure_no_local_staged_blocked_during_merge, stage_unstaged_allowlisted_repairs,
    unmerged_paths_with_stages, unmerged_stage_oids,
};
pub(crate) use stage::{ensure_no_staged_blocked, generate_math_commit_message, scan_working_tree};
pub(crate) use status::{
    QuickSyncRefState, count_behind_remote_ref_async, quick_sync_check_refs, redact_url_credentials,
};
use status::{detect_default_branch, head_sha, ref_exists};
pub use status::{format_relative_age, get_sync_status, probe_upstream};

use crate::git::run_git_raw;
use crate::library::hydrate_remote_sources;
use crate::manuscript::{ManuscriptSlotReceiptsFile, ManuscriptVerifyReceipt};
use crate::merge::{
    MergeOutcome, StructuredFileKind, classify_structured_path_in_repo, merge_structured_toml_3way,
    scan_workspace_conflict_markers,
};
use crate::merkle::{WorkspaceEvaluation, evaluate_workspace, sha256_file};
use crate::model::{EpistemicState, EvidenceFile, ExcerptVerifyReceipt};
use crate::workspace::{Workspace, atomic_write_bytes, safe_join};
use anyhow::{Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

const MAX_AUTO_STAGE_BYTES: u64 = 5 * 1024 * 1024;
const GIT_NET_TIMEOUT_SECS: u64 = 30;
const GIT_PROBE_TIMEOUT_SECS: u64 = 10;
const SYNC_STATE_FILE: &str = "autocrank-sync-state.json";

#[derive(Debug, Clone, Default)]
pub struct SyncOptions {
    /// Allow syncing despite locally broken statement locks (annotated in the commit message).
    pub allow_broken_lock: bool,
    /// When on a non-default feature branch, also merge updates from `origin/<default_branch>`.
    pub pull_default_into_branch: bool,
    /// Skip pushing to remote (fetch + merge + hydrate only).
    pub pull_only: bool,
    /// Skip remote source hydration after sync.
    pub skip_source_fetch: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SyncConflict {
    pub path: String,
    pub reason: String,
    pub has_ours: bool,
    pub has_theirs: bool,
}

fn default_managed_by_sync() -> bool {
    true
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncState {
    pub branch: String,
    pub default_branch: String,
    pub pre_sync_head: Option<String>,
    pub created_auto_commit: bool,
    /// Exact commit SHA of the synthetic auto-commit created by this sync run so `abort_sync`
    /// only rewinds to `pre_sync_head` when `HEAD` has not moved past that auto-commit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_commit_sha: Option<String>,
    pub target_ref: String,
    pub allow_broken_lock: bool,
    pub conflicts: Vec<SyncConflict>,
    /// SHA-256 (or `"<missing>"`) of conflicted files at pause time so stage-0 semantic TOML,
    /// evidence, and binary conflicts stay paused until resolved or edited on disk.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub paused_hashes: BTreeMap<String, String>,
    /// Structured `.evidence/` paths already resolved explicitly via `resolve_sync_conflict` or
    /// verified manual edit on disk so resume does not overwrite or loop on them.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub resolved_evidence: BTreeSet<String>,
    /// True when `autocrank sync` itself initiated the active `MERGE_HEAD`.
    #[serde(default = "default_managed_by_sync")]
    pub managed_by_sync: bool,
    /// Remaining remote refs queued for this sync run after the currently paused `target_ref`
    /// (for example `origin/<default_branch>` after resolving a conflict with `origin/<branch>`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub remaining_targets: Vec<String>,
    /// Preserves `--pull-default` / feature-branch default-branch merging across conflict resume.
    #[serde(default)]
    pub pull_default_into_branch: bool,
    /// Preserves `--pull-only` across conflict resume so finishing a pull does not push.
    #[serde(default)]
    pub pull_only: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SyncChangelog {
    pub added_cards: Vec<String>,
    pub removed_cards: Vec<String>,
    pub state_changes: Vec<String>,
    pub newly_stale: Vec<String>,
    pub added_conventions: Vec<String>,
    pub added_sources: Vec<String>,
    pub hydrated_sources: Vec<String>,
    pub hydrate_warnings: Vec<String>,
    pub missing_local_pdfs: Vec<String>,
}

impl SyncChangelog {
    pub fn is_empty(&self) -> bool {
        self.added_cards.is_empty()
            && self.removed_cards.is_empty()
            && self.state_changes.is_empty()
            && self.newly_stale.is_empty()
            && self.added_conventions.is_empty()
            && self.added_sources.is_empty()
            && self.hydrated_sources.is_empty()
            && self.hydrate_warnings.is_empty()
            && self.missing_local_pdfs.is_empty()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommitBrief {
    pub short_sha: String,
    pub author: String,
    pub relative_time: String,
    pub subject: String,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpstreamProbe {
    pub ok: bool,
    pub transport: String,
    pub summary: String,
    pub detail: Option<String>,
    pub hint: Option<String>,
    pub checked_unix: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncNavIndicator {
    Clean,
    Behind(usize),
    Conflict,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SyncStatus {
    #[serde(default)]
    pub git_missing: bool,
    pub is_git_repo: bool,
    pub branch: Option<String>,
    pub default_branch: Option<String>,
    pub has_origin: bool,
    pub origin_url: Option<String>,
    pub origin_display: Option<String>,
    pub origin_transport: Option<String>,
    pub git_user_name: Option<String>,
    pub git_user_email: Option<String>,
    pub has_remote_branch: bool,
    pub ahead_count: usize,
    pub behind_count: usize,
    pub default_behind_count: usize,
    pub unpushed_commits: Vec<CommitBrief>,
    pub incoming_commits: Vec<CommitBrief>,
    pub default_incoming_commits: Vec<CommitBrief>,
    pub latest_remote_commit: Option<CommitBrief>,
    pub overlap_paths: Vec<String>,
    pub last_fetch_unix: Option<i64>,
    pub in_merge_conflict: bool,
    pub paused_pull_only: bool,
    pub conflicts: Vec<SyncConflict>,
    pub dirty_paths: Vec<String>,
    pub skipped_paths: Vec<(String, String)>,
}

#[derive(Debug, Clone)]
pub enum SyncOutcome {
    Synced {
        branch: String,
        committed_message: Option<String>,
        pushed: bool,
        auto_resolved: Vec<String>,
        skipped_files: Vec<(String, String)>,
        warnings: Vec<String>,
        changelog: Box<SyncChangelog>,
    },
    Conflicts {
        branch: String,
        auto_resolved: Vec<String>,
        conflicts: Vec<SyncConflict>,
        skipped_files: Vec<(String, String)>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictSide {
    Mine,
    Theirs,
}

async fn run_git_ok(root: &Path, args: &[&str], timeout_secs: Option<u64>) -> Result<String> {
    let out = run_git_raw(root, args, timeout_secs).await?;
    if !out.success() {
        let msg = if out.stderr.trim().is_empty() {
            out.stdout.trim()
        } else {
            out.stderr.trim()
        };
        let clean = redact_url_credentials(msg);
        bail!("git {} failed: {clean}", args.join(" "));
    }
    Ok(out.stdout)
}

async fn git_show_opt(root: &Path, spec: &str) -> Option<String> {
    let out = run_git_raw(root, &["show", spec], None).await.ok()?;
    if out.success() {
        Some(out.stdout)
    } else {
        None
    }
}

fn is_git_dir_path(rel_path: &str) -> bool {
    Path::new(rel_path).components().any(|c| match c {
        Component::Normal(seg) => seg.to_str().is_some_and(|s| s.eq_ignore_ascii_case(".git")),
        _ => false,
    })
}

fn format_conflict_bytes_for_display(bytes: Vec<u8>) -> String {
    let len = bytes.len();
    if bytes.contains(&0) {
        return format!("(binary file, {len} bytes — choose Keep mine or Keep theirs)");
    }
    match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(_) => format!("(binary file, {len} bytes — choose Keep mine or Keep theirs)"),
    }
}

fn disk_state_fingerprint(path: &Path) -> String {
    sha256_file(path).unwrap_or_else(|| "<missing>".to_string())
}

fn is_evidence_structured_kind(kind: StructuredFileKind) -> bool {
    match kind {
        StructuredFileKind::CardEvidenceJson
        | StructuredFileKind::ManuscriptReceiptJson
        | StructuredFileKind::ManuscriptSlotReceiptJson
        | StructuredFileKind::ExcerptReceiptJson
        | StructuredFileKind::SpoolPinsJson => true,
        StructuredFileKind::ConventionsToml
        | StructuredFileKind::SourcesToml
        | StructuredFileKind::RoutesToml
        | StructuredFileKind::ThreadToml
        | StructuredFileKind::SpoolsToml => false,
    }
}

fn is_valid_structured_json(kind: StructuredFileKind, text: &str) -> bool {
    match kind {
        StructuredFileKind::CardEvidenceJson => serde_json::from_str::<EvidenceFile>(text).is_ok(),
        StructuredFileKind::ManuscriptReceiptJson => {
            serde_json::from_str::<ManuscriptVerifyReceipt>(text).is_ok()
        }
        StructuredFileKind::ManuscriptSlotReceiptJson => {
            serde_json::from_str::<ManuscriptSlotReceiptsFile>(text).is_ok()
        }
        StructuredFileKind::ExcerptReceiptJson => {
            serde_json::from_str::<ExcerptVerifyReceipt>(text).is_ok()
        }
        StructuredFileKind::SpoolPinsJson => {
            serde_json::from_str::<crate::model::SpoolPinsFile>(text).is_ok()
        }
        StructuredFileKind::ConventionsToml
        | StructuredFileKind::SourcesToml
        | StructuredFileKind::RoutesToml
        | StructuredFileKind::ThreadToml
        | StructuredFileKind::SpoolsToml => false,
    }
}

fn sync_state_path(root: &Path) -> Option<PathBuf> {
    crate::git::resolve_git_dirs(root).map(|d| d.git_dir.join(SYNC_STATE_FILE))
}

pub fn load_sync_state(root: &Path) -> Option<SyncState> {
    let raw = fs::read_to_string(sync_state_path(root)?).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_sync_state(root: &Path, st: &SyncState) -> Result<()> {
    let p = sync_state_path(root)
        .ok_or_else(|| anyhow!("could not resolve Git directory for sync state"))?;
    let body = serde_json::to_string_pretty(st)? + "\n";
    atomic_write_bytes(&p, body.as_bytes())?;
    Ok(())
}

fn clear_sync_state(root: &Path) {
    if let Some(p) = sync_state_path(root) {
        let _ = fs::remove_file(p);
    }
}

#[derive(Debug, Clone)]
struct EvalSnapshot {
    cards: BTreeMap<String, (String, EpistemicState, String)>, // "t/c" -> (hash, state, label)
    conventions: BTreeSet<String>,
    sources: BTreeSet<String>,
}

fn snapshot_workspace(ws: &Workspace, eval: &WorkspaceEvaluation) -> EvalSnapshot {
    let mut cards = BTreeMap::new();
    let mut conventions = BTreeSet::new();
    for k in ws.conventions.symbols.keys() {
        conventions.insert(format!("shared/{k}"));
    }
    for (ts, td) in &ws.threads {
        for k in td.conventions.symbols.keys() {
            conventions.insert(format!("{ts}/{k}"));
        }
        if let Some(te) = eval.threads.get(ts) {
            for (cid, st) in &te.states {
                cards.insert(
                    format!("{ts}/{cid}"),
                    (st.merkle_hash.clone(), st.state, st.label.clone()),
                );
            }
        }
    }
    let sources = ws.library.index.sources.keys().cloned().collect();
    EvalSnapshot {
        cards,
        conventions,
        sources,
    }
}

fn diff_snapshots(before: &EvalSnapshot, after: &EvalSnapshot) -> SyncChangelog {
    let mut cl = SyncChangelog::default();
    for (k, (_, _, lbl)) in &after.cards {
        if !before.cards.contains_key(k) {
            cl.added_cards.push(format!("{k} ({lbl})"));
        }
    }
    for k in before.cards.keys() {
        if !after.cards.contains_key(k) {
            cl.removed_cards.push(k.clone());
        }
    }
    for (k, (ah, astate, albl)) in &after.cards {
        if let Some((bh, bstate, blbl)) = before.cards.get(k) {
            if *astate == EpistemicState::Stale && *bstate != EpistemicState::Stale {
                cl.newly_stale.push(format!("{k} ({blbl} -> {albl})"));
            } else if blbl != albl || bh != ah {
                cl.state_changes.push(format!("{k}: {blbl} -> {albl}"));
            }
        }
    }
    for k in &after.conventions {
        if !before.conventions.contains(k) {
            cl.added_conventions.push(k.clone());
        }
    }
    for s in &after.sources {
        if !before.sources.contains(s) {
            cl.added_sources.push(s.clone());
        }
    }
    cl
}

fn collect_broken_locks(eval: &WorkspaceEvaluation) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (ts, te) in &eval.threads {
        for (cid, st) in &te.states {
            if st.statement_lock_broken {
                out.insert(format!("{ts}/{cid}"));
            }
        }
    }
    out
}

pub(crate) type LeanSigSnapshot = BTreeMap<String, (bool, Option<String>)>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct BrokenLockFingerprint {
    pub statement_hash: String,
    pub interface_hash: Option<String>,
    pub lean_signatures: LeanSigSnapshot,
}

pub(crate) type RemoteBrokenLocks = BTreeMap<String, BTreeSet<BrokenLockFingerprint>>;

/// Evaluate structural errors (parse errors, conflict markers, cycles, dangling refs, broken locks),
/// separating broken-statement-lock cards so sync can enforce the `--allow-broken-lock` rule cleanly
/// without allowing unrelated remote broken locks to deadlock other threads or waive brand-new edits.
pub(crate) fn check_structural_gate(
    root: &Path,
    remote_broken_locks: &RemoteBrokenLocks,
    allow_broken_lock: bool,
) -> (Vec<String>, Vec<String>) {
    let mut hard_errors = Vec::new();
    for cf in scan_workspace_conflict_markers(root) {
        hard_errors.push(format!("{cf}: unresolved Git conflict markers (`<<<<<<<`)"));
    }
    let ws = match Workspace::load(root) {
        Ok(w) => w,
        Err(e) => {
            hard_errors.push(format!("workspace parse failed: {e:#}"));
            return (hard_errors, Vec::new());
        }
    };
    let eval = evaluate_workspace(&ws);
    let (mut gate_errs, local_broken) =
        check_structural_gate_loaded(root, &ws, &eval, remote_broken_locks, allow_broken_lock);
    hard_errors.append(&mut gate_errs);
    (hard_errors, local_broken)
}

fn check_structural_gate_loaded(
    root: &Path,
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    remote_broken_locks: &RemoteBrokenLocks,
    allow_broken_lock: bool,
) -> (Vec<String>, Vec<String>) {
    let mut hard_errors = Vec::new();
    for d in &eval.diagnostics {
        if d.contains("statement lock broken:") {
            // Handled below via per-card lock inspection so remote pre-existing broken locks
            // do not virally block unrelated collaborators or waive brand-new edits.
            continue;
        }
        hard_errors.push(d.clone());
    }
    let (thread_cfg_errors, _) = crate::workspace_ops::validate_thread_configs(ws, None);
    hard_errors.extend(thread_cfg_errors);
    hard_errors.extend(crate::manuscript::validate_workspace_manuscripts(root));
    for (ts, td) in &ws.threads {
        if td.config.status != crate::model::ThreadStatus::Settled {
            continue;
        }
        let Some(te) = eval.threads.get(ts) else {
            continue;
        };
        for (cid, doc) in &td.claims {
            if doc.frontmatter.lifecycle != crate::model::Lifecycle::Active
                || doc.frontmatter.kind == crate::model::CardKind::DeadEnd
            {
                continue;
            }
            let Some(st) = te.states.get(cid) else {
                continue;
            };
            if st.state == EpistemicState::Falsified || st.has_failed_check {
                hard_errors.push(format!(
                    "settled thread `{ts}` contains falsified/failing card `{ts}/{cid}` (reopen thread or fix failure)"
                ));
            } else if st.has_suspect_taint() {
                hard_errors.push(format!(
                    "settled thread `{ts}` contains card `{ts}/{cid}` with suspect source taint"
                ));
            }
        }
    }
    let mut local_broken_locks = Vec::new();
    for (ts, te) in &eval.threads {
        for (cid, st) in &te.states {
            if st.state == EpistemicState::Cycle {
                hard_errors.push(format!("{ts}/{cid}: dependency cycle"));
            }
            if st.statement_lock_broken {
                let key = format!("{ts}/{cid}");
                let matches_remote = remote_broken_locks.get(&key).is_some_and(|fps| {
                    let Some(doc) = ws.threads.get(ts).and_then(|td| td.claims.get(cid)) else {
                        return false;
                    };
                    let local_sh = crate::merkle::compute_card_statement_hash(
                        doc.frontmatter.kind,
                        &doc.statement_section,
                    );
                    let ev = ws.threads.get(ts).and_then(|td| td.evidence.get(cid));
                    let local_ih = ev
                        .and_then(|e| e.locked_interface_hash.as_ref())
                        .map(|_| crate::merkle::compute_card_interface_hash(ws, ts, cid));
                    let local_lean = ev
                        .map(|e| crate::merkle::lean_sig_lock_status(doc, e).1)
                        .unwrap_or_default();
                    fps.contains(&BrokenLockFingerprint {
                        statement_hash: local_sh,
                        interface_hash: local_ih,
                        lean_signatures: local_lean,
                    })
                });
                if !matches_remote {
                    local_broken_locks.push(key);
                }
            }
        }
    }
    local_broken_locks.sort();
    if !allow_broken_lock && !local_broken_locks.is_empty() {
        for k in &local_broken_locks {
            hard_errors.push(format!(
                "{k}: statement lock broken (revert statement edit, unlock with `autocrank lock-statement --unlock`, or pass `--allow-broken-lock`)"
            ));
        }
    }
    (hard_errors, local_broken_locks)
}

fn parse_optional_toml_blob<T: serde::de::DeserializeOwned + Default>(
    reader: &mut crate::git::GitBatchReader,
    git_ref: &str,
    rel_path: &str,
    parse_errors: &mut Vec<String>,
) -> T {
    let Some(raw) = reader.read_repo_blob_utf8(git_ref, rel_path) else {
        return T::default();
    };
    match toml::from_str(&raw) {
        Ok(val) => val,
        Err(err) => {
            parse_errors.push(format!("{rel_path}: {err}"));
            T::default()
        }
    }
}

/// Load the minimal in-memory `Workspace` slice at `git_ref` needed to compute canonical
/// `compute_card_interface_hash` for remote cards carrying `locked_interface_hash` (zero checkout).
fn load_remote_interface_workspace(
    reader: &mut crate::git::GitBatchReader,
    git_ref: &str,
    seeds: &[(String, String)],
) -> Workspace {
    let mut parse_errors = Vec::new();
    let conventions =
        parse_optional_toml_blob(reader, git_ref, "conventions.toml", &mut parse_errors);
    let spools_cfg: crate::model::SpoolsConfig =
        parse_optional_toml_blob(reader, git_ref, "spools.toml", &mut parse_errors);
    let mut spool_pins = BTreeMap::new();
    let mut corrupt_pins = BTreeSet::new();
    for mount in spools_cfg.spools.keys() {
        let rel = format!(".evidence/_spools/{mount}.json");
        if let Some(raw) = reader.read_repo_blob(git_ref, &rel) {
            match serde_json::from_slice::<crate::model::SpoolPinsFile>(raw) {
                Ok(pf) => {
                    spool_pins.insert(mount.clone(), pf);
                }
                Err(_) => {
                    corrupt_pins.insert(mount.clone());
                }
            }
        }
    }
    let mut ws = Workspace {
        root: PathBuf::new(),
        root_alias: None,
        config: crate::model::ProjectConfig::default(),
        conventions,
        threads: BTreeMap::new(),
        library: crate::library::LibraryData::default(),
        spools: crate::model::SpoolWorkspaceState {
            config: spools_cfg,
            pins: spool_pins,
            corrupt_pins,
            invalid_mounts: BTreeMap::new(),
            config_error: None,
        },
        parse_errors,
    };
    ws.library.index =
        parse_optional_toml_blob(reader, git_ref, "library/index.toml", &mut ws.parse_errors);

    let mut card_queue: std::collections::VecDeque<(String, String)> =
        seeds.iter().cloned().collect();
    let mut seen_cards: BTreeSet<(String, String)> = seeds.iter().cloned().collect();
    let mut excerpt_queue: std::collections::VecDeque<(String, String)> =
        std::collections::VecDeque::new();
    let mut seen_excerpts: BTreeSet<(String, String)> = BTreeSet::new();

    while let Some((thread, card)) = card_queue.pop_front() {
        if !ws.threads.contains_key(&thread) {
            let mut thread_parse_errors = Vec::new();
            let conventions = parse_optional_toml_blob(
                reader,
                git_ref,
                &format!("threads/{thread}/conventions.toml"),
                &mut thread_parse_errors,
            );
            let sources = parse_optional_toml_blob(
                reader,
                git_ref,
                &format!("threads/{thread}/sources.toml"),
                &mut thread_parse_errors,
            );
            ws.threads.insert(
                thread.clone(),
                crate::workspace::ThreadData {
                    slug: thread.clone(),
                    ws_root: PathBuf::new(),
                    dir: PathBuf::new(),
                    config: crate::model::ThreadConfig {
                        title: thread.clone(),
                        question: String::new(),
                        mode: crate::model::VerificationMode::Hybrid,
                        status: crate::model::ThreadStatus::Active,
                        exports: Vec::new(),
                        imports: Vec::new(),
                        tools: Vec::new(),
                        runners: BTreeMap::new(),
                        pdf_compiler: None,
                        extra: BTreeMap::new(),
                    },
                    conventions,
                    sources,
                    routes: crate::model::RoutesFile::default(),
                    claims: BTreeMap::new(),
                    evidence: BTreeMap::new(),
                    invalid_evidence: BTreeMap::new(),
                    notes: Vec::new(),
                    parse_errors: thread_parse_errors,
                },
            );
        }
        let card_path = format!("threads/{thread}/cards/{card}.md");
        let Some(card_raw) = reader.read_repo_blob_utf8(git_ref, &card_path) else {
            continue;
        };
        let Ok(doc) = crate::workspace::parse_claim_file(&card_raw) else {
            continue;
        };
        for raw_dep in &doc.frontmatter.deps {
            let (dt, dc) = crate::merkle::parse_card_ref(&thread, raw_dep);
            let dk = (dt.to_string(), dc.to_string());
            if seen_cards.insert(dk.clone()) {
                card_queue.push_back(dk);
            }
        }
        if matches!(
            doc.frontmatter.kind,
            crate::model::CardKind::Definition | crate::model::CardKind::Example
        ) {
            for raw_src in &doc.frontmatter.sources {
                let (sid, ex_opt) = crate::library::parse_source_ref(raw_src);
                if let Some(ex_slug) = ex_opt {
                    let ek = (sid.to_string(), ex_slug.to_string());
                    if seen_excerpts.insert(ek.clone()) {
                        excerpt_queue.push_back(ek);
                    }
                }
            }
        }
        if let Some(td) = ws.threads.get_mut(&thread) {
            td.claims.insert(card, doc);
        }
    }

    while let Some((sid, ex_slug)) = excerpt_queue.pop_front() {
        let ex_path = format!("library/excerpts/{sid}/{ex_slug}.md");
        let Some(ex_raw) = reader.read_repo_blob_utf8(git_ref, &ex_path) else {
            continue;
        };
        let Ok(ex_doc) = crate::library::parse_excerpt_doc(&ex_raw) else {
            continue;
        };
        for raw_ctx in &ex_doc.frontmatter.context {
            let (csid, cex) = crate::library::resolve_excerpt_context_ref(&sid, raw_ctx);
            let ek = (csid.to_string(), cex.to_string());
            if seen_excerpts.insert(ek.clone()) {
                excerpt_queue.push_back(ek);
            }
        }
        ws.library
            .excerpts
            .entry(sid)
            .or_default()
            .insert(ex_slug, ex_doc);
    }

    ws
}

/// Determine which cards on a remote ref ALREADY had a broken statement or interface lock by
/// comparing each card's hashes against its lock receipts in that ref (zero checkout needed).
async fn broken_locks_in_ref(root: &Path, git_ref: &str) -> RemoteBrokenLocks {
    let mut broken = RemoteBrokenLocks::new();
    // Filter server-side to `.evidence/` receipts containing either lock field (1 git call),
    // then stream all needed blobs through a single `git cat-file --batch` reader.
    let list = match run_git_ok(
        root,
        &[
            "grep",
            "-l",
            "-F",
            "-e",
            "locked_statement_hash",
            "-e",
            "locked_interface_hash",
            "-e",
            "locked_lean_signatures",
            git_ref,
            "--",
            ".evidence",
        ],
        None,
    )
    .await
    {
        Ok(out) => out,
        Err(_) => return broken,
    };
    let mut targets: Vec<(String, String, String)> = Vec::new();
    for line in list.lines() {
        let p = line
            .strip_prefix(git_ref)
            .and_then(|s| s.strip_prefix(':'))
            .unwrap_or(line);
        let Some(rest) = p.strip_prefix(".evidence/") else {
            continue;
        };
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() != 2
            || parts[0].starts_with('_')
            || !Path::new(parts[1])
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        targets.push((
            p.to_string(),
            parts[0].to_string(),
            parts[1].trim_end_matches(".json").to_string(),
        ));
    }
    if targets.is_empty() {
        return broken;
    }

    let root_buf = root.to_path_buf();
    let ref_str = git_ref.to_string();
    let computed = tokio::task::spawn_blocking(move || {
        let mut out = RemoteBrokenLocks::new();
        let mut reader = crate::git::GitBatchReader::new(&root_buf);
        struct RemoteIfaceLockCheck {
            thread: String,
            card: String,
            cur_sh: String,
            want_ih_opt: Option<String>,
            cur_lean: LeanSigSnapshot,
        }
        let mut iface_checks: Vec<RemoteIfaceLockCheck> = Vec::new();
        for (ev_path, thread, card) in targets {
            let Some(ev_raw) = reader.read_repo_blob_utf8(&ref_str, &ev_path) else {
                continue;
            };
            let Ok(ev) = serde_json::from_str::<EvidenceFile>(&ev_raw) else {
                continue;
            };
            if ev.locked_statement_hash.is_none()
                && ev.locked_interface_hash.is_none()
                && ev.locked_lean_signatures.is_empty()
            {
                continue;
            }
            let card_path = format!("threads/{thread}/cards/{card}.md");
            let Some(card_raw) = reader.read_repo_blob_utf8(&ref_str, &card_path) else {
                continue;
            };
            let Ok(doc) = crate::workspace::parse_claim_file(&card_raw) else {
                continue;
            };
            let cur_sh = crate::merkle::compute_card_statement_hash(
                doc.frontmatter.kind,
                &doc.statement_section,
            );
            let stmt_broken = ev
                .locked_statement_hash
                .as_ref()
                .is_some_and(|locked_hash| cur_sh != *locked_hash);
            let (lean_broken, cur_lean) = crate::merkle::lean_sig_lock_status(&doc, &ev);
            if ev.locked_interface_hash.is_some() {
                iface_checks.push(RemoteIfaceLockCheck {
                    thread,
                    card,
                    cur_sh,
                    want_ih_opt: if stmt_broken || lean_broken {
                        None
                    } else {
                        ev.locked_interface_hash
                    },
                    cur_lean,
                });
            } else if stmt_broken || lean_broken {
                out.entry(format!("{thread}/{card}"))
                    .or_default()
                    .insert(BrokenLockFingerprint {
                        statement_hash: cur_sh,
                        interface_hash: None,
                        lean_signatures: cur_lean,
                    });
            }
        }
        if !iface_checks.is_empty() {
            let seeds: Vec<(String, String)> = iface_checks
                .iter()
                .map(|c| (c.thread.clone(), c.card.clone()))
                .collect();
            let remote_ws = load_remote_interface_workspace(&mut reader, &ref_str, &seeds);
            for c in iface_checks {
                let cur_ih =
                    crate::merkle::compute_card_interface_hash(&remote_ws, &c.thread, &c.card);
                let is_broken = c
                    .want_ih_opt
                    .as_deref()
                    .is_none_or(|want_ih| cur_ih != want_ih);
                if is_broken {
                    out.entry(format!("{}/{}", c.thread, c.card))
                        .or_default()
                        .insert(BrokenLockFingerprint {
                            statement_hash: c.cur_sh,
                            interface_hash: Some(cur_ih),
                            lean_signatures: c.cur_lean,
                        });
                }
            }
        }
        out
    })
    .await;
    if let Ok(set) = computed {
        broken = set;
    }
    broken
}

/// Merge `target_ref` into `HEAD` cleanly, running structured TOML mergers on ALL registries touched
/// by both sides (catching clean Git merges that produce duplicate TOML keys) and post-merge
/// hash-aware `.evidence/` + `_manuscripts/` receipt mergers after cards/scripts are resolved.
async fn merge_target_ref(
    root: &Path,
    target_ref: &str,
    auto_resolved: &mut Vec<String>,
) -> Result<(bool, Vec<SyncConflict>)> {
    let ahead_theirs: usize = run_git_ok(
        root,
        &["rev-list", "--count", &format!("HEAD..{target_ref}")],
        None,
    )
    .await?
    .trim()
    .parse()
    .unwrap_or(0);
    if ahead_theirs == 0 {
        return Ok((false, Vec::new()));
    }

    let ahead_ours: usize = run_git_ok(
        root,
        &["rev-list", "--count", &format!("{target_ref}..HEAD")],
        None,
    )
    .await?
    .trim()
    .parse()
    .unwrap_or(0);
    if ahead_ours == 0 {
        // Pure fast-forward!
        run_git_ok(root, &["merge", "--ff-only", target_ref], None).await?;
        return Ok((false, Vec::new()));
    }

    // Verify related histories and refuse ambiguous criss-cross merge bases (multiple LCAs).
    let mb_out = run_git_raw(root, &["merge-base", "--all", "HEAD", target_ref], None).await?;
    let mb_bases: Vec<&str> = mb_out
        .stdout
        .lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if !mb_out.success() || mb_bases.is_empty() {
        bail!(
            "local repository and `{target_ref}` have unrelated Git histories (if GitHub created an initial README on a brand-new repo, pull/merge that initial commit once before using `autocrank sync`)"
        );
    }
    if mb_bases.len() > 1 {
        bail!(
            "criss-cross merge history with `{target_ref}` ({} merge bases); finish this merge manually with Git",
            mb_bases.len()
        );
    }
    let merge_base = mb_bases[0].to_string();

    // Collect every path modified on BOTH sides since merge-base so structured mergers also catch
    // clean Git merges that create invalid duplicate TOML keys!
    let ours_changed: BTreeSet<String> = run_git_ok(
        root,
        &["diff", "--name-only", &format!("{merge_base}..HEAD")],
        None,
    )
    .await?
    .lines()
    .map(str::to_string)
    .collect();
    let theirs_changed: BTreeSet<String> = run_git_ok(
        root,
        &[
            "diff",
            "--name-only",
            &format!("{merge_base}..{target_ref}"),
        ],
        None,
    )
    .await?
    .lines()
    .map(str::to_string)
    .collect();
    let both_changed: BTreeSet<String> = ours_changed
        .intersection(&theirs_changed)
        .cloned()
        .collect();

    // Run 3-way merge without committing yet so we can apply semantic mergers first.
    let merge_out =
        run_git_raw(root, &["merge", "--no-commit", "--no-ff", target_ref], None).await?;
    if !crate::git::is_git_merge_in_progress(root) {
        let detail = if merge_out.stderr.trim().is_empty() {
            merge_out.stdout.trim()
        } else {
            merge_out.stderr.trim()
        };
        bail!("git merge --no-commit --no-ff {target_ref} failed before starting merge: {detail}");
    }

    let unmerged_initial = unmerged_paths_with_stages(root).await?;
    let mut structured_candidates: BTreeSet<String> = both_changed.clone();
    for p in unmerged_initial.keys() {
        structured_candidates.insert(p.clone());
    }
    // Also enqueue `.evidence/<old>.json` whenever one side renamed `<old>.md -> <new>.md`
    // and the other side newly created or modified `<old>.json` (which never hits `both_changed`).
    let card_renames = detect_card_ev_renames(root, Some(&merge_base), "MERGE_HEAD").await;
    for old_ev in card_renames.keys() {
        if ours_changed.contains(old_ev) || theirs_changed.contains(old_ev) {
            structured_candidates.insert(old_ev.clone());
        }
    }

    let mut remaining_conflicts: Vec<SyncConflict> = Vec::new();
    let mut deferred_evidence: Vec<(String, StructuredFileKind)> = Vec::new();

    // Phase 1: Resolve structured TOML registries (`conventions.toml`, `library/index.toml`, `routes.toml`, `sources.toml`).
    for path in &structured_candidates {
        let Some(kind) = classify_structured_path_in_repo(root, path) else {
            continue;
        };
        match kind {
            StructuredFileKind::ConventionsToml
            | StructuredFileKind::SourcesToml
            | StructuredFileKind::RoutesToml
            | StructuredFileKind::ThreadToml
            | StructuredFileKind::SpoolsToml => {
                resolve_structured_toml_path(
                    root,
                    &merge_base,
                    "MERGE_HEAD",
                    path,
                    kind,
                    auto_resolved,
                    &mut remaining_conflicts,
                )
                .await?;
            }
            StructuredFileKind::CardEvidenceJson
            | StructuredFileKind::ManuscriptReceiptJson
            | StructuredFileKind::ManuscriptSlotReceiptJson
            | StructuredFileKind::ExcerptReceiptJson
            | StructuredFileKind::SpoolPinsJson => {
                deferred_evidence.push((path.clone(), kind));
            }
        }
    }

    // Phase 2: Collect any non-evidence unmerged conflicts (cards, notes, scripts, project.toml, etc.).
    let unmerged_after_toml = unmerged_paths_with_stages(root).await?;
    for (path, (_, has_ours, has_theirs)) in &unmerged_after_toml {
        if classify_structured_path_in_repo(root, path).is_some_and(is_evidence_structured_kind) {
            continue;
        }
        if !remaining_conflicts.iter().any(|c| c.path == *path) {
            remaining_conflicts.push(SyncConflict {
                path: path.clone(),
                reason: "concurrent edits to the same lines".into(),
                has_ours: *has_ours,
                has_theirs: *has_theirs,
            });
        }
    }

    // If any card/script/TOML conflict remains, pause BEFORE mutating/staging `.evidence/` so
    // evidence merges run with the true post-resolution Merkle hashes once cards are reconciled!
    if !remaining_conflicts.is_empty() {
        return Ok((true, remaining_conflicts));
    }

    // Phase 3: Now every card, convention, source, and script on disk is cleanly resolved!
    // Evaluate post-merge Merkle hashes and resolve `.evidence/` + `_manuscripts/` receipts.
    let empty_resolved = BTreeSet::new();
    resolve_deferred_evidence(
        root,
        Some(&merge_base),
        "MERGE_HEAD",
        &deferred_evidence,
        &empty_resolved,
        auto_resolved,
        &mut remaining_conflicts,
    )
    .await?;

    Ok((true, remaining_conflicts))
}

pub(crate) async fn resolve_structured_toml_path(
    root: &Path,
    merge_base: &str,
    target_ref: &str,
    path: &str,
    kind: StructuredFileKind,
    auto_resolved: &mut Vec<String>,
    remaining_conflicts: &mut Vec<SyncConflict>,
) -> Result<()> {
    if !kind.is_toml() {
        return Ok(());
    }
    let stage_oids = unmerged_stage_oids(root).await?;
    let (base_txt, ours_txt, theirs_txt) = if let Some((s1, s2, s3)) = stage_oids.get(path) {
        (
            match s1.as_deref() {
                Some(oid) => git_show_opt(root, oid).await,
                None => None,
            },
            match s2.as_deref() {
                Some(oid) => git_show_opt(root, oid).await,
                None => None,
            },
            match s3.as_deref() {
                Some(oid) => git_show_opt(root, oid).await,
                None => None,
            },
        )
    } else {
        (
            git_show_opt(root, &format!("{merge_base}:{path}")).await,
            git_show_opt(root, &format!("HEAD:{path}")).await,
            git_show_opt(root, &format!("{target_ref}:{path}")).await,
        )
    };
    let outcome = match merge_structured_toml_3way(
        kind,
        base_txt.as_deref(),
        ours_txt.as_deref(),
        theirs_txt.as_deref(),
    ) {
        Ok(o) => o,
        Err(e) => MergeOutcome::Conflict {
            reasons: vec![format!("structured TOML merge failed: {e}")],
        },
    };
    let full = safe_join(root, path)?;
    match outcome {
        MergeOutcome::Clean(merged) => {
            atomic_write_bytes(&full, merged.as_bytes())?;
            run_git_ok(root, &["add", "--", path], None).await?;
            auto_resolved.push(path.to_string());
        }
        MergeOutcome::Deleted => {
            let _ = fs::remove_file(&full);
            run_git_ok(root, &["rm", "-f", "--ignore-unmatch", "--", path], None).await?;
            auto_resolved.push(format!("{path} (deleted)"));
        }
        MergeOutcome::Conflict { reasons } => {
            let has_ours = ours_txt.is_some();
            let has_theirs = theirs_txt.is_some();
            remaining_conflicts.push(SyncConflict {
                path: path.to_string(),
                reason: reasons.join("; "),
                has_ours,
                has_theirs,
            });
        }
    }
    Ok(())
}

async fn hydrate_new_sources_readonly(root: &Path, changelog: &mut SyncChangelog) {
    let rep = hydrate_remote_sources(root).await;
    for (slug, origin) in rep.hydrated {
        changelog
            .hydrated_sources
            .push(format!("{slug} ({origin})"));
    }
    changelog.hydrate_warnings.extend(rep.warnings);
    for (slug, citation, sha) in rep.missing_local_pdfs {
        let sha_short = sha.as_deref().map_or("unknown", |h| &h[..12.min(h.len())]);
        changelog
            .missing_local_pdfs
            .push(format!("{slug} (sha256 {sha_short}) — {citation}"));
    }
    if root.join("spools.toml").is_file() {
        match crate::workspace_ops::spool_fetch_readonly(root, None, &[], false).await {
            Ok(srep) => {
                for mount in srep.hydrated_remote {
                    changelog.hydrated_sources.push(format!("@{mount} (spool)"));
                }
                changelog.hydrate_warnings.extend(srep.warnings);
                for (mount, sha) in srep.missing {
                    let short = &sha[..12.min(sha.len())];
                    changelog.hydrate_warnings.push(format!(
                        "spool `@{mount}` (sha256 {short}) is not hydrated locally; run `autocrank spool fetch --from <dir>`"
                    ));
                }
            }
            Err(e) => {
                changelog
                    .hydrate_warnings
                    .push(format!("spool hydration skipped: {e}"));
            }
        }
    }
}

async fn verify_git_prereqs(root: &Path, require_origin: bool) -> Result<(String, String, bool)> {
    let in_git = run_git_raw(root, &["rev-parse", "--is-inside-work-tree"], None).await?;
    if !in_git.success() || in_git.stdout.trim() != "true" {
        bail!("not a Git repository (run `git init -b main` and add an `origin` remote first)");
    }
    if let Some(dirs) = crate::git::resolve_git_dirs(root)
        && let Some(op) = crate::git::detect_in_progress_git_op(&dirs.git_dir)
        && op != "merge"
    {
        bail!(
            "cannot sync while a Git `{op}` is in progress — finish or abort the `{op}` before syncing"
        );
    }
    let remote = run_git_raw(root, &["remote", "get-url", "origin"], None).await?;
    let has_origin = remote.success() && !remote.stdout.trim().is_empty();
    if require_origin && !has_origin {
        bail!("no `origin` remote configured (run `git remote add origin <repo-url>` first)");
    }
    let name = run_git_raw(root, &["config", "user.name"], None).await?;
    let email = run_git_raw(root, &["config", "user.email"], None).await?;
    if !name.success()
        || name.stdout.trim().is_empty()
        || !email.success()
        || email.stdout.trim().is_empty()
    {
        bail!(
            "Git author identity is not configured. Run:\n  git config --global user.name \"Your Name\"\n  git config --global user.email \"you@example.com\""
        );
    }
    let branch_out = run_git_raw(root, &["symbolic-ref", "--short", "HEAD"], None).await?;
    if !branch_out.success() || branch_out.stdout.trim().is_empty() {
        bail!("HEAD is detached — switch to a branch (e.g. `git checkout main`) before syncing");
    }
    let branch = branch_out.stdout.trim().to_string();
    let default_branch = detect_default_branch(root, &branch).await;
    Ok((branch, default_branch, has_origin))
}

fn format_merge_commit_message(
    target_label: &str,
    branch: &str,
    override_cards: &[String],
) -> String {
    if override_cards.is_empty() {
        format!("sync: merge {target_label} into {branch}")
    } else {
        format!(
            "sync: merge {target_label} into {branch}\n\nOverride: --allow-broken-lock acknowledged for: {}",
            override_cards.join(", ")
        )
    }
}

async fn build_merge_targets(
    root: &Path,
    branch: &str,
    default_branch: &str,
    pull_default_into_branch: bool,
) -> Vec<String> {
    let mut merge_targets = Vec::new();
    if ref_exists(root, &format!("refs/remotes/origin/{branch}")).await {
        merge_targets.push(format!("origin/{branch}"));
    }
    if branch != default_branch
        && pull_default_into_branch
        && ref_exists(root, &format!("refs/remotes/origin/{default_branch}")).await
    {
        merge_targets.push(format!("origin/{default_branch}"));
    }
    merge_targets
}

fn extend_remote_broken(dst: &mut RemoteBrokenLocks, src: RemoteBrokenLocks) {
    for (k, fps) in src {
        dst.entry(k).or_default().extend(fps);
    }
}

async fn collect_remote_broken_locks(
    root: &Path,
    default_branch: &str,
    merge_targets: &[String],
) -> RemoteBrokenLocks {
    let mut broken = RemoteBrokenLocks::new();
    for target in merge_targets {
        extend_remote_broken(&mut broken, broken_locks_in_ref(root, target).await);
    }
    if merge_targets.is_empty() {
        let default_remote_ref = format!("refs/remotes/origin/{default_branch}");
        if ref_exists(root, &default_remote_ref).await {
            extend_remote_broken(
                &mut broken,
                broken_locks_in_ref(root, &format!("origin/{default_branch}")).await,
            );
        }
    }
    broken
}

struct MergePushContext<'a> {
    root: &'a Path,
    branch: &'a str,
    default_branch: &'a str,
    opts: &'a SyncOptions,
    pull_default_into_branch: bool,
    allow_broken_lock: bool,
    pre_sync_head: Option<String>,
    created_auto_commit: bool,
    auto_commit_sha: Option<String>,
    skipped_files: Vec<(String, String)>,
    evidence_lock: Option<&'a tokio::sync::Mutex<()>>,
}

enum MergePushResult {
    Done {
        pushed: bool,
        last_merge_msg: Option<String>,
    },
    Paused(SyncOutcome),
}

fn pause_merge_with_conflicts(
    ctx: &MergePushContext<'_>,
    target_ref: &str,
    remaining_targets: Vec<String>,
    auto_resolved: &[String],
    conflicts: Vec<SyncConflict>,
    hash_conflict_paths: bool,
) -> Result<MergePushResult> {
    let mut paused_hashes = BTreeMap::new();
    if hash_conflict_paths {
        for c in &conflicts {
            paused_hashes.insert(
                c.path.clone(),
                disk_state_fingerprint(&ctx.root.join(&c.path)),
            );
        }
    }
    save_sync_state(
        ctx.root,
        &SyncState {
            branch: ctx.branch.to_string(),
            default_branch: ctx.default_branch.to_string(),
            pre_sync_head: ctx.pre_sync_head.clone(),
            created_auto_commit: ctx.created_auto_commit,
            auto_commit_sha: ctx.auto_commit_sha.clone(),
            target_ref: target_ref.to_string(),
            allow_broken_lock: ctx.allow_broken_lock,
            conflicts: conflicts.clone(),
            paused_hashes,
            resolved_evidence: BTreeSet::new(),
            managed_by_sync: true,
            remaining_targets,
            pull_default_into_branch: ctx.pull_default_into_branch,
            pull_only: ctx.opts.pull_only,
        },
    )?;
    Ok(MergePushResult::Paused(SyncOutcome::Conflicts {
        branch: ctx.branch.to_string(),
        auto_resolved: auto_resolved.to_vec(),
        conflicts,
        skipped_files: ctx.skipped_files.clone(),
    }))
}

async fn merge_targets_and_push(
    ctx: &MergePushContext<'_>,
    initial_targets: Vec<String>,
    remote_broken: &mut RemoteBrokenLocks,
    auto_resolved: &mut Vec<String>,
) -> Result<MergePushResult> {
    let mut pushed = false;
    let mut last_merge_msg = None;

    for attempt in 0..2 {
        let merge_targets = if attempt == 0 {
            initial_targets.clone()
        } else {
            run_git_ok(
                ctx.root,
                &["fetch", "origin", "--prune"],
                Some(GIT_NET_TIMEOUT_SECS),
            )
            .await?;
            let refreshed = build_merge_targets(
                ctx.root,
                ctx.branch,
                ctx.default_branch,
                ctx.pull_default_into_branch,
            )
            .await;
            extend_remote_broken(
                remote_broken,
                collect_remote_broken_locks(ctx.root, ctx.default_branch, &refreshed).await,
            );
            refreshed
        };

        let ev_guard_merge = match ctx.evidence_lock {
            Some(m) => Some(m.lock().await),
            None => None,
        };
        let domain_locks_merge = crate::fsutil::acquire_all_domain_locks_async(ctx.root).await?;
        for (idx, target_ref) in merge_targets.iter().enumerate() {
            let remaining_targets = merge_targets[idx + 1..].to_vec();
            let (created_merge_head, conflicts) =
                merge_target_ref(ctx.root, target_ref, auto_resolved).await?;
            if !conflicts.is_empty() {
                return pause_merge_with_conflicts(
                    ctx,
                    target_ref,
                    remaining_targets,
                    auto_resolved,
                    conflicts,
                    true,
                );
            }
            if created_merge_head && crate::git::is_git_merge_in_progress(ctx.root) {
                // Full post-merge structural check BEFORE finalizing the merge commit!
                let (post_errs, post_override_cards) =
                    check_structural_gate(ctx.root, remote_broken, ctx.allow_broken_lock);
                if !post_errs.is_empty() {
                    // Leave MERGE_HEAD paused cleanly with actionable state so the user can fix or --abort.
                    let synth_conflicts: Vec<SyncConflict> = post_errs
                        .iter()
                        .map(|e| SyncConflict {
                            path: "(post-merge check)".into(),
                            reason: e.clone(),
                            has_ours: false,
                            has_theirs: false,
                        })
                        .collect();
                    return pause_merge_with_conflicts(
                        ctx,
                        target_ref,
                        remaining_targets,
                        auto_resolved,
                        synth_conflicts,
                        false,
                    );
                }
                let merge_msg =
                    format_merge_commit_message(target_ref, ctx.branch, &post_override_cards);
                run_git_ok(ctx.root, &["commit", "-m", &merge_msg], None).await?;
                last_merge_msg = Some(merge_msg);
            }
        }
        drop(domain_locks_merge);
        drop(ev_guard_merge);

        if ctx.opts.pull_only {
            break;
        }

        let push_out = run_git_raw(
            ctx.root,
            &["push", "-u", "origin", ctx.branch],
            Some(GIT_NET_TIMEOUT_SECS),
        )
        .await?;
        if push_out.success() {
            pushed = true;
            break;
        }
        let err_lower = push_out.stderr.to_ascii_lowercase();
        let is_race = err_lower.contains("non-fast-forward")
            || err_lower.contains("fetch first")
            || err_lower.contains("rejected");
        if attempt == 0 && is_race {
            continue;
        }
        bail!(
            "git push origin {} failed: {}",
            ctx.branch,
            redact_url_credentials(push_out.stderr.trim())
        );
    }

    Ok(MergePushResult::Done {
        pushed,
        last_merge_msg,
    })
}

async fn pause_resume_with_conflicts(
    root: &Path,
    saved: &Option<SyncState>,
    branch: String,
    auto_resolved: Vec<String>,
    conflicts: Vec<SyncConflict>,
    resolved_evidence: BTreeSet<String>,
    create_if_missing: Option<(&SyncOptions, bool)>,
) -> Result<SyncOutcome> {
    if let Some((opts, has_origin)) = create_if_missing {
        let mut paused_hashes = saved
            .as_ref()
            .map(|s| s.paused_hashes.clone())
            .unwrap_or_default();
        for c in &conflicts {
            paused_hashes.insert(c.path.clone(), disk_state_fingerprint(&root.join(&c.path)));
        }
        let next_state = if let Some(mut st) = saved.clone() {
            st.conflicts = conflicts.clone();
            st.paused_hashes = paused_hashes;
            st.resolved_evidence = resolved_evidence;
            st
        } else {
            let default_branch = detect_default_branch(root, &branch).await;
            SyncState {
                branch: branch.clone(),
                default_branch,
                pre_sync_head: None,
                created_auto_commit: false,
                auto_commit_sha: None,
                target_ref: "MERGE_HEAD".into(),
                allow_broken_lock: opts.allow_broken_lock,
                conflicts: conflicts.clone(),
                paused_hashes,
                resolved_evidence,
                managed_by_sync: false,
                remaining_targets: Vec::new(),
                pull_default_into_branch: opts.pull_default_into_branch,
                pull_only: opts.pull_only || !has_origin,
            }
        };
        save_sync_state(root, &next_state)?;
    } else if let Some(mut st) = saved.clone() {
        st.conflicts = conflicts.clone();
        st.resolved_evidence = resolved_evidence;
        for c in &conflicts {
            st.paused_hashes
                .entry(c.path.clone())
                .or_insert_with(|| disk_state_fingerprint(&root.join(&c.path)));
        }
        let _ = save_sync_state(root, &st);
    }
    Ok(SyncOutcome::Conflicts {
        branch,
        auto_resolved,
        conflicts,
        skipped_files: Vec::new(),
    })
}

async fn resume_sync_merge(
    root: &Path,
    branch: String,
    has_origin: bool,
    opts: &SyncOptions,
    evidence_lock: Option<&tokio::sync::Mutex<()>>,
) -> Result<SyncOutcome> {
    let mut auto_resolved: Vec<String> = Vec::new();
    let warnings: Vec<String> = Vec::new();
    let ev_guard = match evidence_lock {
        Some(m) => Some(m.lock().await),
        None => None,
    };
    let domain_locks_resume = crate::fsutil::acquire_all_domain_locks_async(root).await?;
    let saved = load_sync_state(root);
    let unmerged = unmerged_paths_with_stages(root).await?;
    let ResumeConflictScan {
        still_conflicted,
        ready_to_stage,
        mut deferred_evidence,
        resolved_evidence,
    } = collect_resume_conflicts(root, saved.as_ref(), &unmerged);

    if !still_conflicted.is_empty() {
        return pause_resume_with_conflicts(
            root,
            &saved,
            branch,
            auto_resolved,
            still_conflicted,
            resolved_evidence,
            None,
        )
        .await;
    }
    for p in &ready_to_stage {
        let full = root.join(p);
        if full.exists() {
            run_git_ok(root, &["add", "--", p], None).await?;
        } else {
            run_git_ok(root, &["rm", "-f", "--ignore-unmatch", "--", p], None).await?;
        }
    }

    // Include any `.evidence/` or receipt files modified on BOTH sides (even if Git's
    // textual 3-way merge succeeded without conflict markers before pausing on a card
    // conflict) unless the user already resolved them explicitly.
    let mb_out = run_git_raw(root, &["merge-base", "--all", "HEAD", "MERGE_HEAD"], None).await?;
    let mb: Option<String> = if mb_out.success() {
        let bases: Vec<&str> = mb_out
            .stdout
            .lines()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if bases.len() > 1 {
            bail!(
                "criss-cross merge history with MERGE_HEAD ({} merge bases); finish this merge manually with Git",
                bases.len()
            );
        }
        bases.first().map(|s| (*s).to_string())
    } else if mb_out.code == 1 && mb_out.stderr.trim().is_empty() {
        // Exit 1 with empty stderr indicates unrelated histories (no common ancestor).
        None
    } else {
        bail!(
            "git merge-base --all HEAD MERGE_HEAD failed during sync resume: {}",
            mb_out.stderr.trim()
        );
    };
    if let Some(ref mb_sha) = mb
        && let (Ok(ours_diff), Ok(theirs_diff)) = (
            run_git_ok(
                root,
                &["diff", "--name-only", &format!("{mb_sha}..HEAD")],
                None,
            )
            .await,
            run_git_ok(
                root,
                &["diff", "--name-only", &format!("{mb_sha}..MERGE_HEAD")],
                None,
            )
            .await,
        )
    {
        let ours_set: BTreeSet<&str> = ours_diff.lines().collect();
        let theirs_set: BTreeSet<&str> = theirs_diff.lines().collect();
        let card_renames = detect_card_ev_renames(root, mb.as_deref(), "MERGE_HEAD").await;
        for p in ours_set.union(&theirs_set) {
            let is_both = ours_set.contains(p) && theirs_set.contains(p);
            let ren_resolved = card_renames.get(*p).is_some_and(|cands| {
                let targets: BTreeSet<&str> = cands.iter().map(|c| c.new_ev.as_str()).collect();
                targets.len() == 1
                    && targets
                        .iter()
                        .next()
                        .is_some_and(|ne| resolved_evidence.contains(*ne))
            });
            if (!is_both && !card_renames.contains_key(*p))
                || resolved_evidence.contains(*p)
                || ren_resolved
            {
                continue;
            }
            if let Some(kind) = classify_structured_path_in_repo(root, p)
                && is_evidence_structured_kind(kind)
                && !deferred_evidence.iter().any(|(existing, _)| existing == p)
            {
                deferred_evidence.push(((*p).to_string(), kind));
            }
        }
    }

    // Now resolve any deferred `.evidence/` files using the freshly reconciled card hashes
    // and the immutable `MERGE_HEAD` commit (never a potentially stale `saved.target_ref`).
    if !deferred_evidence.is_empty() {
        let mut ev_conflicts = Vec::new();
        resolve_deferred_evidence(
            root,
            mb.as_deref(),
            "MERGE_HEAD",
            &deferred_evidence,
            &resolved_evidence,
            &mut auto_resolved,
            &mut ev_conflicts,
        )
        .await?;
        if !ev_conflicts.is_empty() {
            return pause_resume_with_conflicts(
                root,
                &saved,
                branch,
                auto_resolved,
                ev_conflicts,
                resolved_evidence,
                Some((opts, has_origin)),
            )
            .await;
        }
    }

    // Stage any allowlisted working-tree repairs made while paused (e.g. fixing a
    // `(post-merge check)` structural failure) and refuse locally pre-staged secrets.
    stage_unstaged_allowlisted_repairs(root).await?;
    let wt_resume = scan_working_tree(root).await?;
    ensure_no_local_staged_blocked_during_merge(root, &wt_resume).await?;

    let default_branch = match saved
        .as_ref()
        .map(|s| s.default_branch.clone())
        .filter(|s| !s.is_empty())
    {
        Some(db) => db,
        None => detect_default_branch(root, &branch).await,
    };
    let remaining_targets = if has_origin {
        saved
            .as_ref()
            .map(|s| s.remaining_targets.clone())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let mut remote_broken = broken_locks_in_ref(root, "MERGE_HEAD").await;
    if !remaining_targets.is_empty() {
        extend_remote_broken(
            &mut remote_broken,
            collect_remote_broken_locks(root, &default_branch, &remaining_targets).await,
        );
    }
    let allow_override =
        opts.allow_broken_lock || saved.as_ref().is_some_and(|s| s.allow_broken_lock);
    let (hard_errs, override_cards) = check_structural_gate(root, &remote_broken, allow_override);
    if !hard_errs.is_empty() {
        bail!(
            "resolved files still have structural errors:\n  - {}",
            hard_errs.join("\n  - ")
        );
    }

    let target_label = saved
        .as_ref()
        .map(|s| s.target_ref.clone())
        .unwrap_or_else(|| {
            if has_origin {
                "remote".into()
            } else {
                "incoming".into()
            }
        });
    let merge_msg = format_merge_commit_message(&target_label, &branch, &override_cards);
    run_git_ok(root, &["commit", "-m", &merge_msg], None).await?;
    clear_sync_state(root);
    drop(domain_locks_resume);
    drop(ev_guard);

    let effective_pull_default =
        opts.pull_default_into_branch || saved.as_ref().is_some_and(|s| s.pull_default_into_branch);
    let effective_pull_only =
        !has_origin || opts.pull_only || saved.as_ref().is_some_and(|s| s.pull_only);

    let effective_opts = SyncOptions {
        allow_broken_lock: opts.allow_broken_lock,
        pull_default_into_branch: opts.pull_default_into_branch,
        pull_only: effective_pull_only,
        skip_source_fetch: opts.skip_source_fetch,
    };
    let ctx = MergePushContext {
        root,
        branch: &branch,
        default_branch: &default_branch,
        opts: &effective_opts,
        pull_default_into_branch: effective_pull_default,
        allow_broken_lock: allow_override,
        pre_sync_head: head_sha(root).await,
        created_auto_commit: false,
        auto_commit_sha: None,
        skipped_files: Vec::new(),
        evidence_lock,
    };
    let (pushed, last_merge_msg) = match merge_targets_and_push(
        &ctx,
        remaining_targets,
        &mut remote_broken,
        &mut auto_resolved,
    )
    .await?
    {
        MergePushResult::Paused(outcome) => return Ok(outcome),
        MergePushResult::Done {
            pushed,
            last_merge_msg,
        } => (pushed, last_merge_msg),
    };
    clear_sync_state(root);

    let mut changelog = SyncChangelog::default();
    if !opts.skip_source_fetch {
        hydrate_new_sources_readonly(root, &mut changelog).await;
    }
    Ok(SyncOutcome::Synced {
        branch,
        committed_message: last_merge_msg.or(Some(merge_msg)),
        pushed,
        auto_resolved,
        skipped_files: Vec::new(),
        warnings,
        changelog: Box::new(changelog),
    })
}

async fn run_fresh_sync(
    root: &Path,
    branch: String,
    opts: &SyncOptions,
    evidence_lock: Option<&tokio::sync::Mutex<()>>,
) -> Result<SyncOutcome> {
    let mut auto_resolved: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    // 2a. Fetch FIRST before creating any auto-commit so offline/auth errors leave local state untouched!
    let fetch_out = run_git_raw(
        root,
        &["fetch", "origin", "--prune"],
        Some(GIT_NET_TIMEOUT_SECS),
    )
    .await?;
    if !fetch_out.success() {
        let err = redact_url_credentials(fetch_out.stderr.trim());
        bail!(
            "could not reach `origin` ({err}). Local edits were left untouched on disk — check your network or run `gh auth login` / load your SSH key, then retry `autocrank sync`"
        );
    }
    let default_branch = detect_default_branch(root, &branch).await;

    // 2b. Compute ordered merge targets and union remote broken locks across ALL targets so
    // pre-existing remote locks (on either `origin/<branch>` or `origin/<default_branch>`) never
    // virally block unrelated threads.
    let initial_targets = build_merge_targets(
        root,
        &branch,
        &default_branch,
        opts.pull_default_into_branch,
    )
    .await;
    let mut remote_broken =
        collect_remote_broken_locks(root, &default_branch, &initial_targets).await;

    // 2c. Preflight structural check on current working tree BEFORE auto-committing.
    let ev_guard_pre = match evidence_lock {
        Some(m) => Some(m.lock().await),
        None => None,
    };
    let domain_locks_pre = crate::fsutil::acquire_all_domain_locks_async(root).await?;
    let (local_broken_override_cards, snap_before, broken_locks_before) = {
        let mut hard_errs = Vec::new();
        for cf in scan_workspace_conflict_markers(root) {
            hard_errs.push(format!("{cf}: unresolved Git conflict markers (`<<<<<<<`)"));
        }
        let ws_before = Workspace::load(root)?;
        let eval_before = evaluate_workspace(&ws_before);
        let (mut gate_errs, overrides) = check_structural_gate_loaded(
            root,
            &ws_before,
            &eval_before,
            &remote_broken,
            opts.allow_broken_lock,
        );
        hard_errs.append(&mut gate_errs);
        if !hard_errs.is_empty() {
            bail!(
                "cannot sync due to structural workspace error(s):\n  - {}",
                hard_errs.join("\n  - ")
            );
        }
        let snap = snapshot_workspace(&ws_before, &eval_before);
        let broken = collect_broken_locks(&eval_before);
        (overrides, snap, broken)
    };

    // 2d. Auto-stage & auto-commit allowlisted local workspace changes.
    let pre_sync_head = head_sha(root).await;
    let wt = scan_working_tree(root).await?;
    ensure_no_staged_blocked(&wt)?;
    if !wt.skipped_tracked.is_empty() {
        let details: Vec<String> = wt
            .skipped_tracked
            .iter()
            .map(|(p, r)| format!("`{p}` ({r})"))
            .collect();
        bail!(
            "cannot sync with uncommitted edits to tracked excluded file(s): {}. Commit, stash, or revert them manually before running `autocrank sync`.",
            details.join(", ")
        );
    }
    let skipped_files = wt.skipped.clone();
    let mut committed_message = None;
    let mut created_auto_commit = false;
    let mut auto_commit_sha = None;

    if !wt.stage_add.is_empty() || !wt.stage_rm.is_empty() {
        if !wt.stage_add.is_empty() {
            let mut args = vec!["add", "--"];
            args.extend(wt.stage_add.iter().map(String::as_str));
            run_git_ok(root, &args, None).await?;
        }
        if !wt.stage_rm.is_empty() {
            let mut args = vec!["rm", "-f", "--ignore-unmatch", "--"];
            args.extend(wt.stage_rm.iter().map(String::as_str));
            run_git_ok(root, &args, None).await?;
        }
        let msg = generate_math_commit_message(&wt, &local_broken_override_cards);
        // Only commit if something is actually staged (handles chmod/mtime no-ops).
        let diff_staged = run_git_raw(root, &["diff", "--cached", "--quiet"], None).await?;
        if !diff_staged.success() {
            run_git_ok(root, &["commit", "-m", &msg], None).await?;
            committed_message = Some(msg);
            created_auto_commit = true;
            auto_commit_sha = head_sha(root).await;
        }
    }

    if head_sha(root).await.is_none() {
        bail!("repository has no commits yet and no workspace changes to commit");
    }
    drop(domain_locks_pre);
    drop(ev_guard_pre);

    // 2e. Merge remote updates + push (retry once on push race).
    let ctx = MergePushContext {
        root,
        branch: &branch,
        default_branch: &default_branch,
        opts,
        pull_default_into_branch: opts.pull_default_into_branch,
        allow_broken_lock: opts.allow_broken_lock,
        pre_sync_head,
        created_auto_commit,
        auto_commit_sha,
        skipped_files: skipped_files.clone(),
        evidence_lock,
    };
    let pushed = match merge_targets_and_push(
        &ctx,
        initial_targets,
        &mut remote_broken,
        &mut auto_resolved,
    )
    .await
    {
        Ok(MergePushResult::Paused(outcome)) => return Ok(outcome),
        Ok(MergePushResult::Done { pushed, .. }) => pushed,
        Err(e) => {
            // Unwind any synthetic auto-commit if merge failed before creating MERGE_HEAD.
            if ctx.created_auto_commit
                && !crate::git::is_git_merge_in_progress(root)
                && let Some(ref pre_head) = ctx.pre_sync_head
                && ctx.auto_commit_sha.is_some()
                && head_sha(root).await == ctx.auto_commit_sha
                && let Err(reset_err) =
                    run_git_ok(root, &["reset", "--mixed", pre_head], None).await
            {
                return Err(e.context(format!(
                    "also failed to unwind synthetic auto-commit: {reset_err:#}"
                )));
            }
            return Err(e);
        }
    };

    clear_sync_state(root);

    // 2f. Read-only source hydration (never mutates library/index.toml) + math changelog.
    // Short-circuit clean no-op syncs without reloading the workspace a second time.
    let post_sync_head = head_sha(root).await;
    let is_clean_noop =
        !created_auto_commit && auto_resolved.is_empty() && post_sync_head == ctx.pre_sync_head;
    let mut changelog = if is_clean_noop {
        for bl in &broken_locks_before {
            if remote_broken.contains_key(bl) {
                warnings.push(format!(
                    "pre-existing remote broken statement lock on `{bl}` (not blocking your sync)"
                ));
            }
        }
        SyncChangelog::default()
    } else {
        let ws_after = Workspace::load(root)?;
        let eval_after = evaluate_workspace(&ws_after);
        for bl in collect_broken_locks(&eval_after) {
            if remote_broken.contains_key(&bl) {
                warnings.push(format!(
                    "pre-existing remote broken statement lock on `{bl}` (not blocking your sync)"
                ));
            }
        }
        let snap_after = snapshot_workspace(&ws_after, &eval_after);
        diff_snapshots(&snap_before, &snap_after)
    };
    if !opts.skip_source_fetch {
        hydrate_new_sources_readonly(root, &mut changelog).await;
    }

    Ok(SyncOutcome::Synced {
        branch,
        committed_message,
        pushed,
        auto_resolved,
        skipped_files,
        warnings,
        changelog: Box::new(changelog),
    })
}

/// Execute `autocrank sync`: safe fetch-first, allowlist auto-commit, structured 3-way TOML/evidence
/// merging, structural gate with scoped `--allow-broken-lock`, push (with 1 race retry), read-only
/// source hydration, and a mathematician's changelog.
pub async fn run_sync(root: &Path, opts: &SyncOptions) -> Result<SyncOutcome> {
    run_sync_with_lock(root, opts, None).await
}

/// Like `run_sync`, acquiring `evidence_lock` strictly around local working-tree, merge, and
/// `.evidence/` mutation phases (never across network `git fetch`, `git push`, or source downloads).
pub async fn run_sync_with_lock(
    root: &Path,
    opts: &SyncOptions,
    evidence_lock: Option<&tokio::sync::Mutex<()>>,
) -> Result<SyncOutcome> {
    if crate::drivers::is_cook_worker_env() {
        bail!(
            "refusing to run `autocrank sync` inside an automated cook worker (`{}=1`): workers must not commit, merge, or push remote sync state",
            crate::drivers::COOK_WORKER_ENV
        );
    }
    let in_merge = crate::git::is_git_merge_in_progress(root);
    let (branch, _, has_origin) = verify_git_prereqs(root, !in_merge).await?;
    if in_merge {
        resume_sync_merge(root, branch, has_origin, opts, evidence_lock).await
    } else {
        run_fresh_sync(root, branch, opts, evidence_lock).await
    }
}
