use super::{
    FIDELITY_SYSTEM_PROMPT, MAX_CHECK_DIFF_BYTES, QUOTE_RETRY_MAX_SECS,
    QUOTE_RETRY_MIN_REMAINING_SECS, extract_last_fenced_verdict_block, git_show_file_bytes,
    is_cancelled, is_empty_finding_field, is_inside_git_work_tree, merge_retry_invocation,
    parse_single_verdict_token, parse_verdict_field_header, render_unified_diff,
    resolve_git_commit_oid, truncate_head_and_tail,
};
use crate::drivers::{
    DriverConfig, DriverInvocation, DriverRole, InvokeOptions, invoke_driver_with_options_streaming,
};
use crate::library::{parse_source_ref, resolve_excerpt_context_ref};
use crate::merkle::{compute_card_statement_hash, parse_card_ref};
use crate::model::*;
use crate::workspace::{Workspace, demote_h2_outside_fences, parse_claim_file};
use anyhow::{Result, anyhow, bail};
use chrono::Utc;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch};

// ---------------------------------------------------------------------------
// Opt-in Blind Statement-Fidelity Check (`PromptRole::Fidelity`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FidelityVerdict {
    Equivalent,
    Stronger,
    Weakened,
    Different,
    Abstain,
}

impl FidelityVerdict {
    pub fn parse(raw: &str) -> Option<Self> {
        let token = parse_single_verdict_token(raw)?;
        match token.as_str() {
            "EQUIVALENT" => Some(Self::Equivalent),
            "STRONGER" => Some(Self::Stronger),
            "WEAKENED" => Some(Self::Weakened),
            "DIFFERENT" => Some(Self::Different),
            "ABSTAIN" | "UNVERIFIABLE" | "ABSTAINED" => Some(Self::Abstain),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Equivalent => "equivalent",
            Self::Stronger => "stronger",
            Self::Weakened => "weakened",
            Self::Different => "different",
            Self::Abstain => "abstain",
        }
    }

    pub fn as_upper(self) -> &'static str {
        match self {
            Self::Equivalent => "EQUIVALENT",
            Self::Stronger => "STRONGER",
            Self::Weakened => "WEAKENED",
            Self::Different => "DIFFERENT",
            Self::Abstain => "ABSTAIN",
        }
    }
}

impl std::fmt::Display for FidelityVerdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_upper())
    }
}

#[derive(Debug, Clone)]
pub enum FidelityTarget {
    /// Walk recent git history for the latest statement/convention/definition change; if none,
    /// fall back to `audited_excerpt` when present.
    Auto,
    /// Compare against an explicit git revision (validated against `validate_git_ref`).
    GitRef(String),
    /// Compare against the card's `audited_excerpt` verbatim body (normalized via `demote_h2_outside_fences`).
    Excerpt,
    /// Compare two committed git revisions directly (used for held Swarm `ReviewRequired` branches
    /// so uncommitted worktree edits are never audited).
    GitPair {
        base_oid: String,
        head_oid: String,
        label: String,
    },
}

#[derive(Debug, Clone)]
pub struct FidelityBaseline {
    pub thread: String,
    pub card: String,
    pub title: String,
    pub label: String,
    pub before_kind: CardKind,
    pub before_statement: String,
    pub from_statement_hash: String,
    pub after_kind: CardKind,
    pub after_statement: String,
    pub to_statement_hash: String,
    /// Target (`to`) commit SHA at snapshot time (matches `Lock`/`AcceptedRevision` `git_sha` convention).
    pub to_git_sha: Option<String>,
    pub convention_diffs: Vec<String>,
    pub dep_def_diffs: Vec<String>,
    pub linked_conventions: Vec<(String, String, String, Option<String>)>,
    pub linked_def_deps: Vec<(String, String, String)>,
    pub context_excerpts: Vec<(String, String, String)>,
}

#[derive(Debug, Clone)]
pub struct PreparedFidelityPass {
    pub baseline: FidelityBaseline,
    pub prompt: String,
}

#[derive(Debug, Clone)]
pub struct ParsedFidelityOutput {
    pub verdict: FidelityVerdict,
    pub summary: String,
    pub notes: String,
}

pub struct FidelityExecOptions<'a> {
    pub ws_root: &'a Path,
    pub ledger_root: &'a Path,
    pub driver_name: &'a str,
    pub driver: &'a DriverConfig,
    pub model: Option<String>,
    pub effort: EffortLevel,
    pub step_timeout: Option<Duration>,
    pub log_tx: Option<&'a broadcast::Sender<String>>,
    pub cancel_rx: Option<watch::Receiver<bool>>,
    pub evidence_lock: Option<&'a tokio::sync::Mutex<()>>,
    /// Persist `StatementAction::FidelityCheck` into `.evidence/<t>/<c>.json` (`true` for CLI and
    /// Workbench; `false` for held Swarm branches before Land).
    pub persist_evidence: bool,
}

#[derive(Debug)]
pub struct FidelityRunOutcome {
    pub verdict: FidelityVerdict,
    pub summary: String,
    pub notes: String,
    pub baseline: FidelityBaseline,
    pub invocation: DriverInvocation,
}

#[derive(Debug)]
pub enum FidelityExecResult {
    Completed(Box<FidelityRunOutcome>),
    Cancelled,
}

fn load_effective_conventions_at_oid(
    root: &Path,
    oid: &str,
    thread: &str,
) -> BTreeMap<String, Convention> {
    let mut map = BTreeMap::new();
    if let Some(bytes) = git_show_file_bytes(root, oid, "conventions.toml")
        && let Ok(raw) = String::from_utf8(bytes)
        && let Ok(cf) = toml::from_str::<ConventionsFile>(&raw)
    {
        for (k, v) in cf.symbols {
            map.insert(k, v);
        }
    }
    let thread_rel = format!("threads/{thread}/conventions.toml");
    if let Some(bytes) = git_show_file_bytes(root, oid, &thread_rel)
        && let Ok(raw) = String::from_utf8(bytes)
        && let Ok(cf) = toml::from_str::<ConventionsFile>(&raw)
    {
        for (k, v) in cf.symbols {
            map.insert(k, v);
        }
    }
    map
}

fn compute_convention_diffs(
    old_ids: &[String],
    cur_ids: &[String],
    old_convs: &BTreeMap<String, Convention>,
    cur_convs: &BTreeMap<String, Convention>,
) -> Vec<String> {
    let old_set: BTreeSet<&str> = old_ids.iter().map(String::as_str).collect();
    let cur_set: BTreeSet<&str> = cur_ids.iter().map(String::as_str).collect();
    let mut union: BTreeSet<&str> = BTreeSet::new();
    union.extend(old_set.iter().copied());
    union.extend(cur_set.iter().copied());

    let mut diffs = Vec::new();
    for id in union {
        let in_old = old_set.contains(id);
        let in_cur = cur_set.contains(id);
        match (in_old, in_cur) {
            (false, true) => {
                let desc = cur_convs
                    .get(id)
                    .map(|c| format!("{} := {}", c.symbol, c.definition))
                    .unwrap_or_else(|| "(undefined)".into());
                diffs.push(format!("convention `{id}` added to card: {desc}"));
            }
            (true, false) => {
                let desc = old_convs
                    .get(id)
                    .map(|c| format!("{} := {}", c.symbol, c.definition))
                    .unwrap_or_else(|| "(undefined)".into());
                diffs.push(format!("convention `{id}` removed from card: {desc}"));
            }
            (true, true) => match (old_convs.get(id), cur_convs.get(id)) {
                (Some(a), Some(b))
                    if a.symbol != b.symbol
                        || a.definition != b.definition
                        || a.source_notation != b.source_notation =>
                {
                    let a_sn = a
                        .source_notation
                        .as_deref()
                        .map(|s| format!(" [src: {s}]"))
                        .unwrap_or_default();
                    let b_sn = b
                        .source_notation
                        .as_deref()
                        .map(|s| format!(" [src: {s}]"))
                        .unwrap_or_default();
                    diffs.push(format!(
                        "convention `{id}` changed: BEFORE `{}` := {}{} -> AFTER `{}` := {}{}",
                        a.symbol, a.definition, a_sn, b.symbol, b.definition, b_sn
                    ));
                }
                (None, Some(b)) => {
                    diffs.push(format!(
                        "convention `{id}` newly defined: `{}` := {}",
                        b.symbol, b.definition
                    ));
                }
                (Some(a), None) => {
                    diffs.push(format!(
                        "convention `{id}` removed from conventions.toml (was `{}` := {})",
                        a.symbol, a.definition
                    ));
                }
                _ => {}
            },
            (false, false) => {}
        }
    }
    diffs
}

fn collect_linked_def_deps_workspace(
    ws: &Workspace,
    thread: &str,
    deps: &[String],
) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    for raw_dep in deps {
        let (dt, dc) = parse_card_ref(thread, raw_dep);
        if !seen.insert((dt.to_string(), dc.to_string())) {
            continue;
        }
        if let Some(dep_doc) = ws.card(dt, dc)
            && dep_doc.frontmatter.kind == CardKind::Definition
        {
            out.push((
                format!("{dt}/{dc}"),
                dep_doc.frontmatter.title.clone(),
                dep_doc.statement_section.trim().to_string(),
            ));
        }
    }
    out
}

fn compute_def_dep_diffs_vs_oid(
    root: &Path,
    base_oid: &str,
    head_oid: Option<&str>,
    ws: &Workspace,
    thread: &str,
    old_deps: &[String],
    cur_deps: &[String],
) -> Vec<String> {
    let old_set: BTreeSet<(String, String)> = old_deps
        .iter()
        .map(|d| {
            let (dt, dc) = parse_card_ref(thread, d);
            (dt.to_string(), dc.to_string())
        })
        .collect();
    let cur_set: BTreeSet<(String, String)> = cur_deps
        .iter()
        .map(|d| {
            let (dt, dc) = parse_card_ref(thread, d);
            (dt.to_string(), dc.to_string())
        })
        .collect();
    let all_keys: BTreeSet<(String, String)> = old_set.union(&cur_set).cloned().collect();
    let mut diffs = Vec::new();
    for (dt, dc) in all_keys {
        let key = (dt.clone(), dc.clone());
        let in_old = old_set.contains(&key);
        let in_cur = cur_set.contains(&key);
        let rel = format!("threads/{dt}/cards/{dc}.md");
        let old_doc = git_show_file_bytes(root, base_oid, &rel)
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|s| parse_claim_file(&s).ok());
        let cur_doc = match head_oid {
            Some(h) => git_show_file_bytes(root, h, &rel)
                .and_then(|b| String::from_utf8(b).ok())
                .and_then(|s| parse_claim_file(&s).ok()),
            None => ws.card(&dt, &dc).cloned(),
        };
        let is_def = old_doc
            .as_ref()
            .is_some_and(|d| d.frontmatter.kind == CardKind::Definition)
            || cur_doc
                .as_ref()
                .is_some_and(|d| d.frontmatter.kind == CardKind::Definition);
        if !is_def {
            continue;
        }
        match (in_old, in_cur) {
            (false, true) => {
                if let Some(b) = cur_doc {
                    let preview = truncate_finding_text(b.statement_section.trim(), 220);
                    diffs.push(format!(
                        "linked Definition `{dt}/{dc}` ({}) added to card: {preview}",
                        b.frontmatter.title
                    ));
                }
            }
            (true, false) => {
                if let Some(a) = old_doc {
                    let preview = truncate_finding_text(a.statement_section.trim(), 220);
                    diffs.push(format!(
                        "linked Definition `{dt}/{dc}` ({}) removed from card: {preview}",
                        a.frontmatter.title
                    ));
                }
            }
            (true, true) => match (old_doc, cur_doc) {
                (Some(a), Some(b)) => {
                    let ah = compute_card_statement_hash(a.frontmatter.kind, &a.statement_section);
                    let bh = compute_card_statement_hash(b.frontmatter.kind, &b.statement_section);
                    if ah != bh {
                        let ud = render_unified_diff(
                            &format!("{dt}/{dc}"),
                            a.statement_section.trim(),
                            b.statement_section.trim(),
                            2_048,
                        );
                        diffs.push(format!(
                            "linked Definition `{dt}/{dc}` ({}) changed:\n{ud}",
                            b.frontmatter.title
                        ));
                    }
                }
                (None, Some(b)) => {
                    diffs.push(format!(
                        "linked Definition `{dt}/{dc}` ({}) added since baseline",
                        b.frontmatter.title
                    ));
                }
                (Some(a), None) => {
                    diffs.push(format!(
                        "linked Definition `{dt}/{dc}` ({}) removed since baseline",
                        a.frontmatter.title
                    ));
                }
                (None, None) => {}
            },
            (false, false) => {}
        }
    }
    diffs
}

fn collect_context_excerpts_from_git_oid(
    root: &Path,
    oid: &str,
    ws: &Workspace,
    seed_refs: &[String],
    skip_self: Option<(&str, &str)>,
) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut visited: BTreeSet<(String, String)> = BTreeSet::new();
    let mut queue: std::collections::VecDeque<(String, String)> = std::collections::VecDeque::new();
    for raw in seed_refs {
        let (sid, ex_opt) = parse_source_ref(raw);
        if let Some(ex) = ex_opt {
            if skip_self.is_some_and(|(ss, se)| ss == sid && se == ex) {
                continue;
            }
            if visited.insert((sid.to_string(), ex.to_string())) {
                queue.push_back((sid.to_string(), ex.to_string()));
            }
        }
    }
    while let Some((sid, ex)) = queue.pop_front() {
        let rel = format!("library/excerpts/{sid}/{ex}.md");
        let doc_owned = git_show_file_bytes(root, oid, &rel)
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|raw| crate::library::parse_excerpt_doc(&raw).ok())
            .or_else(|| {
                ws.library
                    .excerpts
                    .get(&sid)
                    .and_then(|m| m.get(&ex))
                    .cloned()
            });
        let Some(doc) = doc_owned else {
            continue;
        };
        let verbatim = doc.verbatim_body.trim();
        if !verbatim.is_empty() {
            out.push((
                format!("{sid}#{ex}"),
                doc.frontmatter.title.clone(),
                verbatim.to_string(),
            ));
        }
        for raw_ctx in &doc.frontmatter.context {
            let (csid, cex) = resolve_excerpt_context_ref(&sid, raw_ctx);
            if skip_self.is_some_and(|(ss, se)| ss == csid && se == cex) {
                continue;
            }
            if visited.insert((csid.to_string(), cex.to_string())) {
                queue.push_back((csid.to_string(), cex.to_string()));
            }
        }
    }
    out
}

fn collect_context_excerpts_for_fidelity(
    ws: &Workspace,
    seed_refs: &[String],
    skip_self: Option<(&str, &str)>,
) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let seeds: Vec<(String, String)> = seed_refs
        .iter()
        .filter_map(|raw| {
            let (sid, ex_opt) = parse_source_ref(raw);
            ex_opt.map(|ex_slug| (sid.to_string(), ex_slug.to_string()))
        })
        .collect();
    for v in ws.library.walk_excerpt_bfs(seeds, skip_self) {
        if out.len() >= 12 {
            break;
        }
        let Some(ex_doc) = ws
            .library
            .excerpts
            .get(&v.source_id)
            .and_then(|m| m.get(&v.excerpt_slug))
        else {
            continue;
        };
        let verbatim = ex_doc.verbatim_body.trim();
        if !verbatim.is_empty() {
            out.push((
                format!("{}#{}", v.source_id, v.excerpt_slug),
                ex_doc.frontmatter.title.clone(),
                verbatim.to_string(),
            ));
        }
    }
    out
}

fn git_log_oids_for_paths(root: &Path, rel_paths: &[String], limit: usize) -> Vec<String> {
    if !is_inside_git_work_tree(root) || rel_paths.is_empty() || limit == 0 {
        return Vec::new();
    }
    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(root)
        .args(["log", "-n", &limit.to_string(), "--format=%H", "--"]);
    for rel in rel_paths {
        let clean = rel.trim_start_matches("./");
        cmd.arg(format!("./{clean}"));
    }
    let Ok(out) = cmd.output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::trim)
        .filter(|s| s.len() >= 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .map(String::from)
        .collect()
}

fn build_git_ref_baseline(
    ws: &Workspace,
    thread: &str,
    card: &str,
    cur_doc: &ClaimDoc,
    oid: &str,
    to_git_sha: Option<String>,
) -> Result<FidelityBaseline> {
    let card_rel = format!("threads/{thread}/cards/{card}.md");
    let old_bytes = git_show_file_bytes(&ws.root, oid, &card_rel).ok_or_else(|| {
        anyhow!(
            "card `{thread}/{card}` does not exist at git revision `{}`",
            &oid[..7.min(oid.len())]
        )
    })?;
    let old_raw = String::from_utf8(old_bytes)
        .map_err(|_| anyhow!("card `{thread}/{card}` at `{oid}` is not valid UTF-8"))?;
    let old_doc = parse_claim_file(&old_raw)?;

    let before_stmt = old_doc.statement_section.trim().to_string();
    let after_stmt = cur_doc.statement_section.trim().to_string();
    let from_sh = compute_card_statement_hash(old_doc.frontmatter.kind, &old_doc.statement_section);
    let to_sh = compute_card_statement_hash(cur_doc.frontmatter.kind, &cur_doc.statement_section);

    let old_convs = load_effective_conventions_at_oid(&ws.root, oid, thread);
    let mut cur_convs = ws.conventions.symbols.clone();
    for (k, v) in &ws.threads[thread].conventions.symbols {
        cur_convs.insert(k.clone(), v.clone());
    }
    let convention_diffs = compute_convention_diffs(
        &old_doc.frontmatter.conventions,
        &cur_doc.frontmatter.conventions,
        &old_convs,
        &cur_convs,
    );
    let dep_def_diffs = compute_def_dep_diffs_vs_oid(
        &ws.root,
        oid,
        None,
        ws,
        thread,
        &old_doc.frontmatter.deps,
        &cur_doc.frontmatter.deps,
    );

    let mut conv_ids: BTreeSet<String> = cur_doc.frontmatter.conventions.iter().cloned().collect();
    conv_ids.extend(old_doc.frontmatter.conventions.iter().cloned());
    let linked_conventions: Vec<(String, String, String, Option<String>)> = conv_ids
        .into_iter()
        .filter_map(|id| {
            cur_convs.get(&id).or_else(|| old_convs.get(&id)).map(|c| {
                (
                    id,
                    c.symbol.clone(),
                    c.definition.clone(),
                    c.source_notation.clone(),
                )
            })
        })
        .collect();

    let mut linked_def_deps = Vec::new();
    let mut seen_def_deps: BTreeSet<(String, String)> = BTreeSet::new();
    for raw_dep in cur_doc
        .frontmatter
        .deps
        .iter()
        .chain(old_doc.frontmatter.deps.iter())
    {
        let (dt, dc) = parse_card_ref(thread, raw_dep);
        if !seen_def_deps.insert((dt.to_string(), dc.to_string())) {
            continue;
        }
        let dep_owned = ws.card(dt, dc).cloned().or_else(|| {
            let rel = format!("threads/{dt}/cards/{dc}.md");
            git_show_file_bytes(&ws.root, oid, &rel)
                .and_then(|b| String::from_utf8(b).ok())
                .and_then(|raw| parse_claim_file(&raw).ok())
        });
        if let Some(dep_doc) = dep_owned
            && dep_doc.frontmatter.kind == CardKind::Definition
        {
            linked_def_deps.push((
                format!("{dt}/{dc}"),
                dep_doc.frontmatter.title,
                dep_doc.statement_section.trim().to_string(),
            ));
        }
    }
    let skip_self = cur_doc
        .frontmatter
        .audited_excerpt
        .as_deref()
        .and_then(|ae| {
            let (s, e) = parse_source_ref(ae);
            e.map(|ex| (s, ex))
        });
    let context_excerpts =
        collect_context_excerpts_for_fidelity(ws, &cur_doc.frontmatter.sources, skip_self);

    Ok(FidelityBaseline {
        thread: thread.to_string(),
        card: card.to_string(),
        title: cur_doc.frontmatter.title.clone(),
        label: format!("git:{}", &oid[..7.min(oid.len())]),
        before_kind: old_doc.frontmatter.kind,
        before_statement: before_stmt,
        from_statement_hash: from_sh,
        after_kind: cur_doc.frontmatter.kind,
        after_statement: after_stmt,
        to_statement_hash: to_sh,
        to_git_sha,
        convention_diffs,
        dep_def_diffs,
        linked_conventions,
        linked_def_deps,
        context_excerpts,
    })
}

fn build_excerpt_baseline(
    ws: &Workspace,
    thread: &str,
    card: &str,
    cur_doc: &ClaimDoc,
    to_git_sha: Option<String>,
) -> Result<FidelityBaseline> {
    let ae_raw = cur_doc.frontmatter.audited_excerpt.as_deref().ok_or_else(|| {
        anyhow!(
            "card `{thread}/{card}` has no `audited_excerpt` in frontmatter; pass `--against <git-ref>` instead"
        )
    })?;
    let (sid, ex_opt) = parse_source_ref(ae_raw);
    let Some(ex_slug) = ex_opt else {
        bail!(
            "invalid `audited_excerpt` `{ae_raw}` on `{thread}/{card}` (expected `<source>#<excerpt>`)"
        );
    };
    if !ws.library.index.sources.contains_key(sid) {
        bail!(
            "dangling `audited_excerpt` `{sid}#{ex_slug}`: source `{sid}` is not registered in library/index.toml"
        );
    }
    let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex_slug)) else {
        bail!("dangling `audited_excerpt` `{sid}#{ex_slug}`: excerpt file not found");
    };
    let verbatim = ex_doc.verbatim_body.trim();
    if verbatim.is_empty()
        || verbatim
            .to_ascii_lowercase()
            .contains("transcribe the exact theorem statement")
    {
        bail!(
            "audited excerpt `{sid}#{ex_slug}` is empty or still contains the untranscribed starter stub"
        );
    }

    // Normalize verbatim excerpt through the same `demote_h2_outside_fences` transform used by
    // `create_card_from_excerpt` so freshly seeded cards match with zero spurious `## -> ###` diff.
    let before_stmt = demote_h2_outside_fences(verbatim).trim().to_string();
    let after_stmt = cur_doc.statement_section.trim().to_string();
    let from_sh = compute_card_statement_hash(cur_doc.frontmatter.kind, &before_stmt);
    let to_sh = compute_card_statement_hash(cur_doc.frontmatter.kind, &cur_doc.statement_section);

    // Collect conventions from card + excerpt + transitive excerpt context (cycle-safe)
    let mut conv_ids: BTreeSet<String> = cur_doc.frontmatter.conventions.iter().cloned().collect();
    conv_ids.extend(ex_doc.frontmatter.conventions.iter().cloned());
    let mut ctx_refs: Vec<String> = Vec::new();
    for c in &ex_doc.frontmatter.context {
        let (csid, cex) = resolve_excerpt_context_ref(sid, c);
        ctx_refs.push(format!("{csid}#{cex}"));
    }
    ctx_refs.extend(cur_doc.frontmatter.sources.iter().cloned());
    let context_excerpts =
        collect_context_excerpts_for_fidelity(ws, &ctx_refs, Some((sid, ex_slug)));
    for (cref, _, _) in &context_excerpts {
        let (csid, cex_opt) = parse_source_ref(cref);
        if let Some(cex) = cex_opt
            && let Some(cdoc) = ws.library.excerpts.get(csid).and_then(|m| m.get(cex))
        {
            conv_ids.extend(cdoc.frontmatter.conventions.iter().cloned());
        }
    }

    let cur_convs = &ws.threads[thread].conventions.symbols;
    let shared_convs = &ws.conventions.symbols;
    let mut convention_diffs = Vec::new();
    let mut linked_conventions = Vec::new();
    for id in conv_ids {
        // Flag if the thread shadows a root convention used by the excerpt
        if let (Some(sh), Some(th)) = (shared_convs.get(&id), cur_convs.get(&id))
            && (sh.symbol != th.symbol
                || sh.definition != th.definition
                || sh.source_notation != th.source_notation)
        {
            convention_diffs.push(format!(
                "convention `{id}` is shadowed in `threads/{thread}/conventions.toml`: shared `{}` := {} vs thread `{}` := {}",
                sh.symbol, sh.definition, th.symbol, th.definition
            ));
        }
        if let Some(c) = cur_convs.get(&id).or_else(|| shared_convs.get(&id)) {
            linked_conventions.push((
                id,
                c.symbol.clone(),
                c.definition.clone(),
                c.source_notation.clone(),
            ));
        }
    }
    let linked_def_deps = collect_linked_def_deps_workspace(ws, thread, &cur_doc.frontmatter.deps);

    Ok(FidelityBaseline {
        thread: thread.to_string(),
        card: card.to_string(),
        title: cur_doc.frontmatter.title.clone(),
        label: format!("excerpt:{sid}#{ex_slug}"),
        before_kind: cur_doc.frontmatter.kind,
        before_statement: before_stmt,
        from_statement_hash: from_sh,
        after_kind: cur_doc.frontmatter.kind,
        after_statement: after_stmt,
        to_statement_hash: to_sh,
        to_git_sha,
        convention_diffs,
        dep_def_diffs: Vec::new(),
        linked_conventions,
        linked_def_deps,
        context_excerpts,
    })
}

pub(super) fn build_git_pair_baseline(
    ws: &Workspace,
    thread: &str,
    card: &str,
    base_ref: &str,
    head_ref: &str,
    label: &str,
) -> Result<FidelityBaseline> {
    let base_oid = resolve_git_commit_oid(&ws.root, base_ref)?;
    let head_oid = resolve_git_commit_oid(&ws.root, head_ref)?;
    let card_rel = format!("threads/{thread}/cards/{card}.md");
    let old_bytes = git_show_file_bytes(&ws.root, &base_oid, &card_rel).ok_or_else(|| {
        anyhow!(
            "card `{thread}/{card}` does not exist at base commit `{}`",
            &base_oid[..7.min(base_oid.len())]
        )
    })?;
    let new_bytes = git_show_file_bytes(&ws.root, &head_oid, &card_rel).ok_or_else(|| {
        anyhow!(
            "card `{thread}/{card}` does not exist at branch commit `{}`",
            &head_oid[..7.min(head_oid.len())]
        )
    })?;
    let old_doc = parse_claim_file(&String::from_utf8(old_bytes)?)?;
    let new_doc = parse_claim_file(&String::from_utf8(new_bytes)?)?;

    let before_stmt = old_doc.statement_section.trim().to_string();
    let after_stmt = new_doc.statement_section.trim().to_string();
    let from_sh = compute_card_statement_hash(old_doc.frontmatter.kind, &old_doc.statement_section);
    let to_sh = compute_card_statement_hash(new_doc.frontmatter.kind, &new_doc.statement_section);

    let old_convs = load_effective_conventions_at_oid(&ws.root, &base_oid, thread);
    let new_convs = load_effective_conventions_at_oid(&ws.root, &head_oid, thread);
    let convention_diffs = compute_convention_diffs(
        &old_doc.frontmatter.conventions,
        &new_doc.frontmatter.conventions,
        &old_convs,
        &new_convs,
    );
    let dep_def_diffs = compute_def_dep_diffs_vs_oid(
        &ws.root,
        &base_oid,
        Some(&head_oid),
        ws,
        thread,
        &old_doc.frontmatter.deps,
        &new_doc.frontmatter.deps,
    );

    let mut conv_ids: BTreeSet<String> = new_doc.frontmatter.conventions.iter().cloned().collect();
    conv_ids.extend(old_doc.frontmatter.conventions.iter().cloned());
    let linked_conventions: Vec<(String, String, String, Option<String>)> = conv_ids
        .into_iter()
        .filter_map(|id| {
            new_convs.get(&id).or_else(|| old_convs.get(&id)).map(|c| {
                (
                    id,
                    c.symbol.clone(),
                    c.definition.clone(),
                    c.source_notation.clone(),
                )
            })
        })
        .collect();

    // Load linked Definition dep statements from committed `head_oid` (falling back to `base_oid`
    // for unlinked definitions removed from the card)
    let mut linked_def_deps = Vec::new();
    let mut seen_deps: BTreeSet<(String, String)> = BTreeSet::new();
    for raw_dep in new_doc
        .frontmatter
        .deps
        .iter()
        .chain(old_doc.frontmatter.deps.iter())
    {
        let (dt, dc) = parse_card_ref(thread, raw_dep);
        if !seen_deps.insert((dt.to_string(), dc.to_string())) {
            continue;
        }
        let rel = format!("threads/{dt}/cards/{dc}.md");
        let dep_bytes = git_show_file_bytes(&ws.root, &head_oid, &rel)
            .or_else(|| git_show_file_bytes(&ws.root, &base_oid, &rel));
        if let Some(bytes) = dep_bytes
            && let Ok(raw) = String::from_utf8(bytes)
            && let Ok(dep_doc) = parse_claim_file(&raw)
            && dep_doc.frontmatter.kind == CardKind::Definition
        {
            linked_def_deps.push((
                format!("{dt}/{dc}"),
                dep_doc.frontmatter.title,
                dep_doc.statement_section.trim().to_string(),
            ));
        }
    }

    let skip_self = new_doc
        .frontmatter
        .audited_excerpt
        .as_deref()
        .and_then(|ae| {
            let (s, e) = parse_source_ref(ae);
            e.map(|ex| (s, ex))
        });
    let context_excerpts = collect_context_excerpts_from_git_oid(
        &ws.root,
        &head_oid,
        ws,
        &new_doc.frontmatter.sources,
        skip_self,
    );

    Ok(FidelityBaseline {
        thread: thread.to_string(),
        card: card.to_string(),
        title: new_doc.frontmatter.title,
        label: label.to_string(),
        before_kind: old_doc.frontmatter.kind,
        before_statement: before_stmt,
        from_statement_hash: from_sh,
        after_kind: new_doc.frontmatter.kind,
        after_statement: after_stmt,
        to_statement_hash: to_sh,
        to_git_sha: Some(head_oid),
        convention_diffs,
        dep_def_diffs,
        linked_conventions,
        linked_def_deps,
        context_excerpts,
    })
}

fn baseline_has_any_change(b: &FidelityBaseline) -> bool {
    b.from_statement_hash != b.to_statement_hash
        || b.before_kind != b.after_kind
        || !b.convention_diffs.is_empty()
        || !b.dep_def_diffs.is_empty()
}

pub fn resolve_fidelity_baseline(
    ws: &Workspace,
    thread: &str,
    card: &str,
    target: &FidelityTarget,
    max_git_depth: usize,
) -> Result<FidelityBaseline> {
    if let FidelityTarget::GitPair {
        base_oid,
        head_oid,
        label,
    } = target
    {
        return build_git_pair_baseline(ws, thread, card, base_oid, head_oid, label);
    }

    let td = ws
        .threads
        .get(thread)
        .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
    let cur_doc = td
        .claims
        .get(card)
        .ok_or_else(|| anyhow!("unknown card `{thread}/{card}`"))?;
    let head_oid = resolve_git_commit_oid(&ws.root, "HEAD").ok();
    let clean_to_git_sha = crate::workspace::git_head_if_card_cone_clean(ws, thread, card);

    match target {
        FidelityTarget::GitRef(r) => {
            let oid = resolve_git_commit_oid(&ws.root, r)?;
            build_git_ref_baseline(ws, thread, card, cur_doc, &oid, clean_to_git_sha)
        }
        FidelityTarget::Excerpt => {
            build_excerpt_baseline(ws, thread, card, cur_doc, clean_to_git_sha)
        }
        FidelityTarget::Auto => {
            if is_inside_git_work_tree(&ws.root) {
                let mut seen_oids: BTreeSet<String> = BTreeSet::new();
                // 1. Check dirty working tree vs HEAD first (working tree differs from HEAD,
                //    so `to_git_sha` is strictly `None`).
                if let Some(ref h_oid) = head_oid
                    && seen_oids.insert(h_oid.clone())
                    && let Ok(b) = build_git_ref_baseline(ws, thread, card, cur_doc, h_oid, None)
                    && baseline_has_any_change(&b)
                {
                    return Ok(b);
                }

                // 2. Walk recent commits touching the card file
                let card_rel = format!("threads/{thread}/cards/{card}.md");
                for oid in git_log_oids_for_paths(&ws.root, &[card_rel], max_git_depth) {
                    if !seen_oids.insert(oid.clone()) {
                        continue;
                    }
                    if let Ok(b) = build_git_ref_baseline(
                        ws,
                        thread,
                        card,
                        cur_doc,
                        &oid,
                        clean_to_git_sha.clone(),
                    ) && baseline_has_any_change(&b)
                    {
                        return Ok(b);
                    }
                }

                // 3. Walk recent commits touching conventions or linked Definition deps
                let mut aux_paths = vec![
                    "conventions.toml".to_string(),
                    format!("threads/{thread}/conventions.toml"),
                ];
                for raw_dep in &cur_doc.frontmatter.deps {
                    let (dt, dc) = parse_card_ref(thread, raw_dep);
                    if ws
                        .card(dt, dc)
                        .is_some_and(|d| d.frontmatter.kind == CardKind::Definition)
                    {
                        aux_paths.push(format!("threads/{dt}/cards/{dc}.md"));
                    }
                }
                for oid in git_log_oids_for_paths(&ws.root, &aux_paths, max_git_depth.min(20)) {
                    if !seen_oids.insert(oid.clone()) {
                        continue;
                    }
                    if let Ok(b) = build_git_ref_baseline(
                        ws,
                        thread,
                        card,
                        cur_doc,
                        &oid,
                        clean_to_git_sha.clone(),
                    ) && baseline_has_any_change(&b)
                    {
                        return Ok(b);
                    }
                }
            }

            // 4. Fall back to `audited_excerpt` when present
            if cur_doc.frontmatter.audited_excerpt.is_some() {
                return build_excerpt_baseline(ws, thread, card, cur_doc, clean_to_git_sha);
            }

            bail!(
                "no prior statement, convention, or linked definition revision found in git history for `{thread}/{card}` and card has no `audited_excerpt`; pass `--against <git-ref>`"
            )
        }
        FidelityTarget::GitPair { .. } => unreachable!(),
    }
}

fn push_fidelity_anchored(out: &mut String, tag: &str, text: &str) {
    let mut lines = text.lines().peekable();
    if lines.peek().is_none() {
        out.push_str(&format!("[{tag}:1] (empty)\n"));
        return;
    }
    for (idx, line) in lines.enumerate() {
        out.push_str(&format!("[{tag}:{}] {line}\n", idx + 1));
    }
}

/// Compose an isolated blind statement-fidelity prompt packet (strictly omitting `## Proof`,
/// `proof_file`, `## Notes`, `routes.toml`, and `.evidence/`).
pub fn compose_fidelity_prompt(
    ws: &Workspace,
    thread: &str,
    card: &str,
    target: &FidelityTarget,
    max_git_depth: usize,
) -> Result<(String, FidelityBaseline)> {
    let b = resolve_fidelity_baseline(ws, thread, card, target, max_git_depth)?;
    let mut out = String::new();
    out.push_str(&format!(
        "# Statement Fidelity Audit — `{}/{}` ({})\n",
        b.thread, b.card, b.title
    ));
    out.push_str(&format!("- Baseline: `{}`\n", b.label));
    if b.before_kind != b.after_kind {
        out.push_str(&format!(
            "- Card kind changed: `{}` -> `{}`\n",
            b.before_kind.label(),
            b.after_kind.label()
        ));
    } else {
        out.push_str(&format!("- Card kind: `{}`\n", b.after_kind.label()));
    }
    out.push_str(&format!(
        "- Statement hashes: `{}` -> `{}`\n\n",
        &b.from_statement_hash[..8.min(b.from_statement_hash.len())],
        &b.to_statement_hash[..8.min(b.to_statement_hash.len())]
    ));

    if !b.linked_conventions.is_empty() {
        out.push_str("## Linked conventions & source notation\n");
        for (id, sym, def, sn) in &b.linked_conventions {
            match sn.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(s) => {
                    out.push_str(&format!("- `{id}` ({sym}): {def} [source notation: {s}]\n"))
                }
                None => out.push_str(&format!("- `{id}` ({sym}): {def}\n")),
            }
        }
        out.push('\n');
    }

    if !b.convention_diffs.is_empty() {
        out.push_str("## Convention changes since baseline\n");
        for d in &b.convention_diffs {
            out.push_str(&format!("- {d}\n"));
        }
        out.push('\n');
    }

    if !b.dep_def_diffs.is_empty() {
        out.push_str("## Linked Definition dependency changes since baseline\n");
        for d in &b.dep_def_diffs {
            out.push_str(&format!("- {d}\n"));
        }
        out.push('\n');
    }

    if !b.linked_def_deps.is_empty() {
        out.push_str("## Linked Definition dependencies (statement only)\n");
        for (qid, title, stmt) in &b.linked_def_deps {
            out.push_str(&format!("### `{qid}` — {title}\n{stmt}\n\n"));
        }
    }

    if !b.context_excerpts.is_empty() {
        out.push_str("## Prerequisite source context excerpts\n");
        for (ex_ref, title, verbatim) in &b.context_excerpts {
            out.push_str(&format!("### `{ex_ref}` — {title}\n{verbatim}\n\n"));
        }
    }

    out.push_str("## BEFORE statement\n```markdown\n");
    push_fidelity_anchored(&mut out, "BEFORE", &b.before_statement);
    out.push_str("```\n\n## AFTER statement\n```markdown\n");
    push_fidelity_anchored(&mut out, "AFTER", &b.after_statement);
    out.push_str("```\n\n");

    let diff = render_unified_diff(
        &format!("{}/{}", b.thread, b.card),
        &b.before_statement,
        &b.after_statement,
        MAX_CHECK_DIFF_BYTES,
    );
    if !diff.trim().is_empty() {
        out.push_str("## Unified diff (BEFORE -> AFTER)\n```diff\n");
        out.push_str(&diff);
        if !diff.ends_with('\n') {
            out.push('\n');
        }
        out.push_str("```\n\n");
    } else {
        out.push_str("## Unified diff (BEFORE -> AFTER)\n(statement text identical; inspect convention and Definition dependency changes above)\n\n");
    }

    out.push_str(
        "## Instructions (Blind Statement-Fidelity Check)\n\
         Compare ONLY the mathematical meaning of **BEFORE** vs **AFTER** under the linked conventions, definitions, and source context above. Do NOT attempt to prove or verify the theorem itself.\n\
         Classify logical strength strictly:\n\
         - `EQUIVALENT`: **BEFORE <=> AFTER** under the stated conventions and definitions (purely cosmetic rewording, notation refactoring matching `source_notation`, or manifestly equivalent restatement; NO hidden assumption, domain, or edge-case change). Set `CHANGES: none`.\n\
         - `STRONGER`: **AFTER => BEFORE** strictly (weaker/fewer hypotheses OR stronger conclusion; every proof of AFTER implies BEFORE).\n\
         - `WEAKENED`: **BEFORE => AFTER** strictly (extra or narrower hypotheses, restricted quantifiers/domains/edge cases, OR weaker/dropped conclusion). **WARNING: adding a hypothesis makes the theorem WEAKENED, NOT STRONGER.**\n\
         - `DIFFERENT`: incomparable claims (neither implication holds) or underlying object/definition semantics shifted.\n\
         - `ABSTAIN`: cannot determine equivalence from this self-contained packet alone (must provide a concrete `ABSTAIN_REASON:`).\n\n\
         When `VERDICT` is `STRONGER`, `WEAKENED`, or `DIFFERENT`, list every concrete semantic delta in `CHANGES:` citing `[BEFORE:L]` and `[AFTER:M]` quotes (or the specific changed convention/Definition).\n\
         End your response with this exact fenced block:\n\
         ```autocrank-fidelity\n\
         VERDICT: EQUIVALENT | STRONGER | WEAKENED | DIFFERENT | ABSTAIN\n\
         CHANGES: none | <[BEFORE:L] \"quote\" vs [AFTER:M] \"quote\" — concrete logical delta>\n\
         ABSTAIN_REASON: none | <required when VERDICT is ABSTAIN>\n\
         SUMMARY: <concise 1-2 sentence technical verdict>\n\
         ```\n",
    );

    Ok((out, b))
}

pub fn prepare_fidelity_pass(
    ws: &Workspace,
    thread: &str,
    card: &str,
    target: &FidelityTarget,
    max_git_depth: usize,
) -> Result<PreparedFidelityPass> {
    let (prompt, baseline) = compose_fidelity_prompt(ws, thread, card, target, max_git_depth)?;
    Ok(PreparedFidelityPass { baseline, prompt })
}

/// Deterministically parse a fenced `autocrank-fidelity` block (or plain `VERDICT:` lines) and
/// enforce consistency between `VERDICT`, `CHANGES`, and `ABSTAIN_REASON`.
pub fn parse_fidelity_output(text: &str) -> Result<ParsedFidelityOutput> {
    let block = extract_last_fenced_verdict_block(text, "autocrank-fidelity");

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Field {
        None,
        Changes,
        AbstainReason,
        Summary,
    }

    let mut verdict: Option<FidelityVerdict> = None;
    let mut change_lines: Vec<String> = Vec::new();
    let mut abstain_lines: Vec<String> = Vec::new();
    let mut summary_lines: Vec<String> = Vec::new();
    let mut active = Field::None;

    for line in block.lines() {
        let trimmed = line.trim();
        let mut matched_header = false;
        if let Some((key, rest)) = parse_verdict_field_header(line) {
            match key.as_str() {
                "VERDICT" if !(active == Field::Summary && verdict.is_some()) => {
                    let parsed_v = FidelityVerdict::parse(rest).ok_or_else(|| {
                        anyhow!("invalid or hedged fidelity `VERDICT:` value `{rest}`")
                    })?;
                    if let Some(prev) = verdict
                        && prev != parsed_v
                    {
                        bail!("contradictory fidelity `VERDICT:` lines ({prev} vs {parsed_v})");
                    }
                    verdict = Some(parsed_v);
                    active = Field::None;
                    matched_header = true;
                }
                "CHANGES" => {
                    active = Field::Changes;
                    if !rest.is_empty() {
                        change_lines.push(rest.to_string());
                    }
                    matched_header = true;
                }
                "ABSTAIN_REASON" => {
                    active = Field::AbstainReason;
                    if !rest.is_empty() {
                        abstain_lines.push(rest.to_string());
                    }
                    matched_header = true;
                }
                "SUMMARY" => {
                    active = Field::Summary;
                    if !rest.is_empty() {
                        summary_lines.push(rest.to_string());
                    }
                    matched_header = true;
                }
                _ => {}
            }
        }
        if !matched_header && !trimmed.is_empty() && !trimmed.starts_with("```") {
            match active {
                Field::Changes => change_lines.push(trimmed.to_string()),
                Field::AbstainReason => abstain_lines.push(trimmed.to_string()),
                Field::Summary => summary_lines.push(trimmed.to_string()),
                Field::None => {}
            }
        }
    }

    let verdict = verdict.ok_or_else(|| {
        anyhow!(
            "missing parseable `VERDICT: EQUIVALENT | STRONGER | WEAKENED | DIFFERENT | ABSTAIN`"
        )
    })?;

    let changes: Vec<String> = if is_empty_finding_field(&change_lines) {
        Vec::new()
    } else {
        change_lines
            .into_iter()
            .filter(|l| !is_empty_finding_field(std::slice::from_ref(l)))
            .collect()
    };
    let abstain_reason = if is_empty_finding_field(&abstain_lines) {
        None
    } else {
        Some(
            abstain_lines
                .into_iter()
                .filter(|l| !is_empty_finding_field(std::slice::from_ref(l)))
                .collect::<Vec<_>>()
                .join(" "),
        )
    };

    if verdict == FidelityVerdict::Abstain && abstain_reason.is_none() {
        bail!("`VERDICT: ABSTAIN` requires a concrete non-empty `ABSTAIN_REASON:`");
    }
    if verdict == FidelityVerdict::Equivalent && !changes.is_empty() {
        bail!(
            "`VERDICT: EQUIVALENT` contradicts non-empty `CHANGES:` (set `CHANGES: none` if purely cosmetic, or use `STRONGER`/`WEAKENED`/`DIFFERENT` if semantic)"
        );
    }
    if matches!(
        verdict,
        FidelityVerdict::Stronger | FidelityVerdict::Weakened | FidelityVerdict::Different
    ) && changes.is_empty()
    {
        bail!(
            "`VERDICT: {verdict}` requires at least one concrete semantic delta in `CHANGES:` citing `[BEFORE:L]` / `[AFTER:M]`"
        );
    }

    let summary = if !summary_lines.is_empty() {
        summary_lines.join(" ")
    } else if let Some(ref ar) = abstain_reason {
        ar.clone()
    } else if !changes.is_empty() {
        changes[0].clone()
    } else {
        format!("Statement fidelity: {verdict}")
    };

    let mut notes = String::new();
    notes.push_str(&format!("Verdict: {verdict}\n"));
    if let Some(ref ar) = abstain_reason {
        notes.push_str(&format!("Abstain reason: {ar}\n"));
    }
    if !changes.is_empty() {
        notes.push_str("Changes:\n");
        for c in &changes {
            notes.push_str(&format!("- {c}\n"));
        }
    }
    notes.push_str(&format!("Summary: {summary}"));

    Ok(ParsedFidelityOutput {
        verdict,
        summary,
        notes,
    })
}

/// Run an opt-in blind statement-fidelity check using `DriverRole::Referee` + `FIDELITY_SYSTEM_PROMPT`,
/// performing at most one lightweight formatting/consistency repair retry at `EffortLevel::Low`,
/// logging to `.ledger/runs/`, and optionally appending `StatementAction::FidelityCheck` to `.evidence/`.
pub async fn execute_fidelity_pass(
    prepared: &PreparedFidelityPass,
    opts: &FidelityExecOptions<'_>,
) -> Result<FidelityExecResult> {
    let invoke_opts = InvokeOptions {
        role: DriverRole::Referee,
        model: opts.model.clone(),
        effort: Some(opts.effort),
        no_session_persistence: true,
        cook_worker: true,
        system_prompt: Some(FIDELITY_SYSTEM_PROMPT.to_string()),
    };

    let started = Instant::now();
    let call1_fut = invoke_driver_with_options_streaming(
        opts.driver,
        &prepared.prompt,
        opts.ws_root,
        &invoke_opts,
        opts.log_tx,
        opts.cancel_rx.clone(),
    );
    let mut inv = match opts.step_timeout {
        Some(dur) => match tokio::time::timeout(dur, call1_fut).await {
            Ok(Ok(v)) => v,
            Ok(Err(_)) if is_cancelled(opts.cancel_rx.as_ref()) => {
                return Ok(FidelityExecResult::Cancelled);
            }
            Ok(Err(e)) => return Err(e),
            Err(_) => bail!("fidelity check step timed out"),
        },
        None => match call1_fut.await {
            Ok(v) => v,
            Err(_) if is_cancelled(opts.cancel_rx.as_ref()) => {
                return Ok(FidelityExecResult::Cancelled);
            }
            Err(e) => return Err(e),
        },
    };

    let log_fidelity_ledger = |outcome: &str, invocation: &DriverInvocation| {
        let ledger_entry = crate::ledger::build_ledger_entry(
            crate::ledger::LedgerEntryInput {
                task_type: "fidelity_check",
                role: "fidelity",
                thread: &prepared.baseline.thread,
                card: Some(&prepared.baseline.card),
                claim_hash_before: Some(&prepared.baseline.from_statement_hash),
                claim_hash_after: Some(&prepared.baseline.to_statement_hash),
                driver: opts.driver_name,
                effort: Some(opts.effort.as_str()),
                raw_outcome: outcome,
            },
            invocation,
        );
        crate::ledger::record_run_ledger_best_effort(opts.ledger_root, &ledger_entry);
    };

    let parsed = match parse_fidelity_output(&inv.text) {
        Ok(p) => p,
        Err(parse_err) => {
            if is_cancelled(opts.cancel_rx.as_ref()) {
                log_fidelity_ledger("cancelled", &inv);
                return Ok(FidelityExecResult::Cancelled);
            }
            let retry_timeout = match opts.step_timeout {
                Some(total) => {
                    let rem = total.saturating_sub(started.elapsed());
                    if rem < Duration::from_secs(QUOTE_RETRY_MIN_REMAINING_SECS) {
                        log_fidelity_ledger("parse_error", &inv);
                        bail!(
                            "fidelity output parse error (insufficient timeout for retry): {parse_err}"
                        );
                    }
                    rem.min(Duration::from_secs(QUOTE_RETRY_MAX_SECS))
                }
                None => Duration::from_secs(QUOTE_RETRY_MAX_SECS),
            };
            let prior = truncate_head_and_tail(&inv.text, 2000, 6000);
            let repair_prompt = format!(
                "Your previous statement-fidelity response failed validation: {parse_err}\n\
                 Re-emit ONLY the exact fenced `autocrank-fidelity` block below. Remember:\n\
                 - `EQUIVALENT` requires `CHANGES: none`.\n\
                 - `STRONGER` (AFTER => BEFORE), `WEAKENED` (BEFORE => AFTER; adding hypotheses = WEAKENED), and `DIFFERENT` require concrete `[BEFORE:L]` / `[AFTER:M]` quotes in `CHANGES:`.\n\
                 - `ABSTAIN` requires a concrete `ABSTAIN_REASON:`.\n\
                 ```autocrank-fidelity\n\
                 VERDICT: EQUIVALENT | STRONGER | WEAKENED | DIFFERENT | ABSTAIN\n\
                 CHANGES: none | <[BEFORE:L] \"quote\" vs [AFTER:M] \"quote\" — delta>\n\
                 ABSTAIN_REASON: none | <required if ABSTAIN>\n\
                 SUMMARY: <concise technical verdict>\n\
                 ```\n\nPrevious response:\n{prior}\n"
            );
            let mut retry_opts = invoke_opts.clone();
            retry_opts.effort = Some(EffortLevel::Low);
            let call2_fut = invoke_driver_with_options_streaming(
                opts.driver,
                &repair_prompt,
                opts.ws_root,
                &retry_opts,
                opts.log_tx,
                opts.cancel_rx.clone(),
            );
            match tokio::time::timeout(retry_timeout, call2_fut).await {
                Ok(Ok(inv2)) => {
                    let txt2 = inv2.text.clone();
                    merge_retry_invocation(&mut inv, inv2);
                    match parse_fidelity_output(&txt2) {
                        Ok(p2) => p2,
                        Err(e2) => {
                            log_fidelity_ledger("parse_error", &inv);
                            let preview: String = txt2.trim().chars().take(240).collect();
                            bail!(
                                "blind fidelity output failed validation after formatting retry ({e2}); token usage logged and `.evidence/` unchanged: {preview}"
                            );
                        }
                    }
                }
                Ok(Err(_)) if is_cancelled(opts.cancel_rx.as_ref()) => {
                    log_fidelity_ledger("cancelled", &inv);
                    return Ok(FidelityExecResult::Cancelled);
                }
                Ok(Err(e)) => {
                    log_fidelity_ledger("retry_error", &inv);
                    return Err(e);
                }
                Err(_) => {
                    log_fidelity_ledger("retry_timeout", &inv);
                    bail!("fidelity formatting retry timed out");
                }
            }
        }
    };

    log_fidelity_ledger(parsed.verdict.as_upper(), &inv);

    if opts.persist_evidence {
        let _guard = match opts.evidence_lock {
            Some(m) => Some(m.lock().await),
            None => None,
        };
        let summary_clean: String = parsed
            .summary
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(240)
            .collect();
        let drv_tag = match inv.model.as_deref().filter(|m| !m.trim().is_empty()) {
            Some(m) => format!("{}/{}", opts.driver_name, m.trim()),
            None => opts.driver_name.to_string(),
        };
        let ws_now = Workspace::load(opts.ws_root)?;
        ws_now.update_evidence_strict(
            &prepared.baseline.thread,
            &prepared.baseline.card,
            |ev| {
                ev.append_statement_history(StatementHistoryEntry {
                    from_statement_hash: Some(prepared.baseline.from_statement_hash.clone()),
                    to_statement_hash: prepared.baseline.to_statement_hash.clone(),
                    recorded_at: Utc::now(),
                    action: StatementAction::FidelityCheck,
                    reason: Some(format!(
                        "[against {} via {drv_tag}] {summary_clean}",
                        prepared.baseline.label
                    )),
                    fidelity: Some(parsed.verdict.as_str().to_string()),
                    git_sha: prepared.baseline.to_git_sha.clone(),
                });
                Ok(())
            },
        )?;
    }

    Ok(FidelityExecResult::Completed(Box::new(
        FidelityRunOutcome {
            verdict: parsed.verdict,
            summary: parsed.summary,
            notes: parsed.notes,
            baseline: prepared.baseline.clone(),
            invocation: inv,
        },
    )))
}
