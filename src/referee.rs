use crate::drivers::{
    DriverConfig, DriverInvocation, DriverRole, InvokeOptions, infer_model_family,
    invoke_driver_with_options_streaming,
};
use crate::library::{parse_source_ref, resolve_excerpt_context_ref};
use crate::merkle::{
    CardKey, compute_next_frontier, current_check_file_hashes, evaluate_workspace, parse_card_ref,
};
use crate::model::*;
use crate::prechecks::{PrecheckReport, run_referee_prechecks};
use crate::workspace::{ThreadData, Workspace, normalize_repo_rel_path, safe_join};
use anyhow::{Result, anyhow, bail};
use chrono::Utc;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch};

const MAX_INLINED_CHECK_BYTES: usize = 20_480;
const MAX_CHECK_DIFF_BYTES: usize = 8_192;
const MAX_INLINED_PROOF_FILE_BYTES: usize = 32_768;
const MAX_QUOTE_RETRY_CORPUS_BYTES: usize = 24_000;
const QUOTE_RETRY_MAX_SECS: u64 = 90;
const QUOTE_RETRY_MIN_REMAINING_SECS: u64 = 15;

pub const REFEREE_SYSTEM_PROMPT: &str = "You are a blind, adversarial mathematical referee auditing a single self-contained claim packet. Do NOT attempt to invoke tools, read files, or inspect external context—everything you need is inlined in the user prompt with section line anchors ([S:N], [P:N], [PF:N], [DEP:N], [CONV:N], [EX:N], [CHK:N], [DIFF:N]). Report only concrete mathematical errors, logical gaps, unverified or mismatched excerpts, and deficient or circular check scripts, grounding every CRITICAL_ERRORS and GAPS item in an exact [SECTION:LINE] anchor and verbatim quoted snippet from the packet, and end with the exact fenced `autocrank-verdict` block.";

const AUDIT_SECTION_ORDER: &[&str] = &["S", "P", "PF", "DEP", "CONV", "EX", "CHK", "DIFF"];

/// Monotonic line-anchored index of every auditable line in a blind referee prompt packet.
/// Keys are uppercase section tags (`S`, `P`, `PF`, `DEP`, `CONV`, `EX`, `CHK`, `DIFF`), and
/// `sections[tag][i]` stores the unprefixed text of line `i + 1` (anchor `[<TAG>:<i+1>]`).
#[derive(Debug, Clone, Default)]
pub struct AuditCorpus {
    sections: BTreeMap<&'static str, Vec<String>>,
}

impl AuditCorpus {
    pub fn is_empty(&self) -> bool {
        self.sections.values().all(Vec::is_empty)
    }

    #[cfg(test)]
    pub fn section_lines(&self, tag: &str) -> Option<&[String]> {
        self.sections.get(tag).map(Vec::as_slice)
    }

    fn push_line(&mut self, tag: &'static str, line: &str) -> String {
        let vec = self.sections.entry(tag).or_default();
        vec.push(line.to_string());
        format!("[{tag}:{}] {line}", vec.len())
    }

    fn push_multiline(&mut self, tag: &'static str, text: &str) -> String {
        let mut out = String::new();
        for line in text.lines() {
            out.push_str(&self.push_line(tag, line));
            out.push('\n');
        }
        out
    }

    fn push_truncated_source(&mut self, tag: &'static str, raw: &str, max_bytes: usize) -> String {
        let total_bytes = raw.len();
        let (slice, truncated) = if total_bytes > max_bytes {
            let mut cut = max_bytes;
            while cut > 0 && !raw.is_char_boundary(cut) {
                cut -= 1;
            }
            (&raw[..cut], true)
        } else {
            (raw, false)
        };
        let mut out = self.push_multiline(tag, slice);
        if truncated {
            out.push_str(&format!(
                "... [truncated after {max_bytes} bytes of {total_bytes} total bytes]\n"
            ));
        }
        out
    }

    /// Compact anchored packet excerpt for stateless `quote_retry` calls so the model can look
    /// up exact `[SECTION:LINE]` numbers and copy verbatim snippets without re-reading files.
    fn render_reference_snippet(&self, max_bytes: usize) -> String {
        let mut out = String::new();
        for &tag in AUDIT_SECTION_ORDER {
            let Some(lines) = self.sections.get(tag) else {
                continue;
            };
            for (idx, line) in lines.iter().enumerate() {
                let row = format!("[{tag}:{}] {line}\n", idx + 1);
                if out.len() + row.len() > max_bytes {
                    out.push_str("... [remaining anchored lines truncated]\n");
                    return out;
                }
                out.push_str(&row);
            }
        }
        out
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptRole {
    Context,
    Scout,
    Falsify,
    Develop,
    Fix,
    Referee,
}

impl PromptRole {
    pub fn from_str(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "context" => Ok(Self::Context),
            "scout" => Ok(Self::Scout),
            "falsify" => Ok(Self::Falsify),
            "develop" => Ok(Self::Develop),
            "fix" | "fixer" => Ok(Self::Fix),
            "referee" => Ok(Self::Referee),
            _ => bail!(
                "unknown role `{s}` (expected context | scout | falsify | develop | fix | referee)"
            ),
        }
    }
}

fn fence_lang_for_path(path: &str) -> &'static str {
    match Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("py") | Some("sage") => "python",
        Some("lean") => "lean",
        Some("sh") | Some("bash") => "sh",
        Some("gp") => "gp",
        Some("tex") => "latex",
        Some("rs") => "rust",
        _ => "",
    }
}

fn format_numbered_source(raw: &str) -> String {
    let total_bytes = raw.len();
    let (slice, truncated) = if total_bytes > MAX_INLINED_CHECK_BYTES {
        let mut cut = MAX_INLINED_CHECK_BYTES;
        while cut > 0 && !raw.is_char_boundary(cut) {
            cut -= 1;
        }
        (&raw[..cut], true)
    } else {
        (raw, false)
    };
    let mut out = String::new();
    for (idx, line) in slice.lines().enumerate() {
        out.push_str(&format!("{:>4} | {line}\n", idx + 1));
    }
    if truncated {
        out.push_str(&format!(
            "... [truncated after {MAX_INLINED_CHECK_BYTES} bytes of {total_bytes} total bytes]\n"
        ));
    }
    out
}

fn sha256_bytes_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex::encode(h.finalize())
}

fn git_show_file_bytes(root: &Path, git_ref: &str, rel_path: &str) -> Option<Vec<u8>> {
    if !root.join(".git").exists() {
        return None;
    }
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["show", &format!("{git_ref}:{rel_path}")])
        .output()
        .ok()?;
    if out.status.success() {
        Some(out.stdout)
    } else {
        None
    }
}

#[derive(Clone, Copy)]
enum DiffOp<'a> {
    Eq(&'a str),
    Del(&'a str),
    Add(&'a str),
}

fn render_unified_diff(rel_path: &str, old_text: &str, new_text: &str, max_bytes: usize) -> String {
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    let n = old_lines.len();
    let m = new_lines.len();

    let ops: Vec<DiffOp<'_>> = if n.saturating_mul(m) <= 250_000 {
        let cols = m + 1;
        let mut dp = vec![0u32; (n + 1) * cols];
        for i in (0..n).rev() {
            for j in (0..m).rev() {
                dp[i * cols + j] = if old_lines[i] == new_lines[j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }
        let mut out = Vec::with_capacity(n + m);
        let (mut i, mut j) = (0usize, 0usize);
        while i < n && j < m {
            if old_lines[i] == new_lines[j] {
                out.push(DiffOp::Eq(old_lines[i]));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                out.push(DiffOp::Del(old_lines[i]));
                i += 1;
            } else {
                out.push(DiffOp::Add(new_lines[j]));
                j += 1;
            }
        }
        while i < n {
            out.push(DiffOp::Del(old_lines[i]));
            i += 1;
        }
        while j < m {
            out.push(DiffOp::Add(new_lines[j]));
            j += 1;
        }
        out
    } else {
        // Large-file fallback: trim common prefix and suffix.
        let mut pref = 0usize;
        while pref < n && pref < m && old_lines[pref] == new_lines[pref] {
            pref += 1;
        }
        let mut suff = 0usize;
        while suff + pref < n
            && suff + pref < m
            && old_lines[n - 1 - suff] == new_lines[m - 1 - suff]
        {
            suff += 1;
        }
        let mut out = Vec::new();
        for &l in &old_lines[..pref] {
            out.push(DiffOp::Eq(l));
        }
        for &l in &old_lines[pref..n - suff] {
            out.push(DiffOp::Del(l));
        }
        for &l in &new_lines[pref..m - suff] {
            out.push(DiffOp::Add(l));
        }
        for &l in &old_lines[n - suff..] {
            out.push(DiffOp::Eq(l));
        }
        out
    };

    // Group changes into unified hunks with 3 lines of context.
    let context = 3usize;
    let change_indices: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(idx, op)| (!matches!(op, DiffOp::Eq(_))).then_some(idx))
        .collect();
    if change_indices.is_empty() {
        return String::new();
    }

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for idx in change_indices {
        let start = idx.saturating_sub(context);
        let end = (idx + context + 1).min(ops.len());
        if let Some(last) = ranges.last_mut()
            && start <= last.1
        {
            last.1 = last.1.max(end);
        } else {
            ranges.push((start, end));
        }
    }

    // Track 1-based line numbers before each op index.
    let mut old_pos = Vec::with_capacity(ops.len() + 1);
    let mut new_pos = Vec::with_capacity(ops.len() + 1);
    let (mut o_ln, mut n_ln) = (1usize, 1usize);
    for op in &ops {
        old_pos.push(o_ln);
        new_pos.push(n_ln);
        match op {
            DiffOp::Eq(_) => {
                o_ln += 1;
                n_ln += 1;
            }
            DiffOp::Del(_) => o_ln += 1,
            DiffOp::Add(_) => n_ln += 1,
        }
    }
    old_pos.push(o_ln);
    new_pos.push(n_ln);

    let mut out = format!("--- a/{rel_path}\n+++ b/{rel_path}\n");
    for (start, end) in ranges {
        let o_start = old_pos[start];
        let o_len = old_pos[end] - o_start;
        let n_start = new_pos[start];
        let n_len = new_pos[end] - n_start;
        out.push_str(&format!("@@ -{o_start},{o_len} +{n_start},{n_len} @@\n"));
        for op in &ops[start..end] {
            match op {
                DiffOp::Eq(l) => {
                    out.push(' ');
                    out.push_str(l);
                    out.push('\n');
                }
                DiffOp::Del(l) => {
                    out.push('-');
                    out.push_str(l);
                    out.push('\n');
                }
                DiffOp::Add(l) => {
                    out.push('+');
                    out.push_str(l);
                    out.push('\n');
                }
            }
        }
    }

    if out.len() > max_bytes {
        let mut cut = max_bytes;
        while cut > 0 && !out.is_char_boundary(cut) {
            cut -= 1;
        }
        if let Some(nl) = out[..cut].rfind('\n') {
            cut = nl + 1;
        }
        out.truncate(cut);
        out.push_str(&format!("... [diff truncated after {max_bytes} bytes]\n"));
    }
    out
}

/// Build a neutral, verdict-free `CHECK_MODIFIED` section for blind referees decoupled from
/// `referee_current`: compares current bound check hashes against the latest non-precheck
/// referee audit on a different `(claim_hash, check_file_hashes)` revision.
fn render_check_modified_section(
    ws: &Workspace,
    thread: &ThreadData,
    claim_id: &str,
    st: &DerivedClaimState,
    explicit_before_sha: Option<&str>,
    mut corpus: Option<&mut AuditCorpus>,
) -> Option<String> {
    let claim = thread.claims.get(claim_id)?;
    let ev = thread.evidence.get(claim_id)?;
    let cur_hashes = current_check_file_hashes(thread, claim);
    let is_current_rev = |h: &RefereeHistoryEntry| {
        st.matches_receipt_hash(&h.claim_hash) && h.check_file_hashes == cur_hashes
    };
    let prior = ev
        .effective_referee_history()
        .into_iter()
        .rev()
        .find(|h| !h.is_precheck() && !is_current_rev(h))?;

    // Avoid false alarms on legacy receipts recorded before `check_file_hashes` existed
    // or when transitioning from 0 checks to 1+ checks.
    if prior.check_file_hashes.is_empty() {
        return None;
    }

    let mut modified: Vec<(&str, &str, &str)> = Vec::new();
    let mut removed: Vec<(&str, &str)> = Vec::new();
    for (id, prior_hash) in &prior.check_file_hashes {
        match cur_hashes.get(id) {
            Some(cur_hash) if cur_hash != prior_hash => {
                modified.push((id.as_str(), prior_hash.as_str(), cur_hash.as_str()));
            }
            None => removed.push((id.as_str(), prior_hash.as_str())),
            _ => {}
        }
    }
    if modified.is_empty() && removed.is_empty() {
        return None;
    }

    let mut out = String::new();
    out.push_str("## Check script changes since prior blind audit (CHECK_MODIFIED)\n\n");
    out.push_str("Bound check scripts changed since the previous blind audit. Inspect whether assertions, test coverage, Lean targets, or axioms were weakened or made tautological.\n\n");

    for (id, prior_hash) in &removed {
        let short = &prior_hash[..8.min(prior_hash.len())];
        let line = format!(
            "**Removed bound check `{id}`** (previous sha256 `{short}` is no longer declared on this card)."
        );
        if let Some(c) = corpus.as_deref_mut() {
            out.push_str(&format!("- {}\n", c.push_line("DIFF", &line)));
        } else {
            out.push_str(&format!("- {line}\n"));
        }
    }
    if !removed.is_empty() && !modified.is_empty() {
        out.push('\n');
    }

    let mut candidate_refs: Vec<&str> = Vec::new();
    for r in [explicit_before_sha, prior.git_sha.as_deref(), Some("HEAD")]
        .into_iter()
        .flatten()
    {
        if !r.is_empty() && !candidate_refs.contains(&r) {
            candidate_refs.push(r);
        }
    }

    for (id, prior_hash, cur_hash) in modified {
        let p_short = &prior_hash[..8.min(prior_hash.len())];
        let c_short = &cur_hash[..8.min(cur_hash.len())];
        let spec = claim.frontmatter.checks.iter().find(|c| c.id == id);
        let rel_path = spec.and_then(|s| normalize_repo_rel_path(&ws.root, &thread.dir, &s.path));
        let cur_bytes = spec
            .and_then(|s| safe_join(&thread.dir, &s.path).ok())
            .and_then(|p| fs::read(p).ok());

        let mut matched_old: Option<Vec<u8>> = None;
        if let Some(ref rel) = rel_path {
            for git_ref in &candidate_refs {
                if let Some(old_bytes) = git_show_file_bytes(&ws.root, git_ref, rel)
                    && sha256_bytes_hex(&old_bytes) == prior_hash
                {
                    matched_old = Some(old_bytes);
                    break;
                }
            }
        }

        let display_path = rel_path
            .as_deref()
            .or_else(|| spec.map(|s| s.path.as_str()))
            .unwrap_or("<unknown>");
        if let (Some(old_b), Some(cur_b)) = (matched_old, cur_bytes) {
            let old_txt = String::from_utf8_lossy(&old_b);
            let cur_txt = String::from_utf8_lossy(&cur_b);
            let diff = render_unified_diff(display_path, &old_txt, &cur_txt, MAX_CHECK_DIFF_BYTES);
            if !diff.is_empty() {
                let rendered_diff = if let Some(c) = corpus.as_deref_mut() {
                    c.push_multiline("DIFF", &diff)
                } else {
                    diff
                };
                out.push_str(&format!(
                    "### Modified check `{id}` (`{display_path}`, `{p_short}` -> `{c_short}`)\n```diff\n{rendered_diff}```\n\n"
                ));
                continue;
            }
        }
        let fallback = format!(
            "**Modified check `{id}`** (`{display_path}`): sha256 changed `{p_short}` -> `{c_short}` (prior revision unavailable at a hash-verified git commit; audit the full inlined check source carefully)."
        );
        if let Some(c) = corpus.as_deref_mut() {
            out.push_str(&format!("- {}\n\n", c.push_line("DIFF", &fallback)));
        } else {
            out.push_str(&format!("- {fallback}\n\n"));
        }
    }

    Some(out)
}

/// Compose a self-contained prompt packet for either HITL copy-paste or automated driver runs.
pub fn compose_prompt(
    ws: &Workspace,
    thread_slug: &str,
    claim_id: Option<&str>,
    role: PromptRole,
) -> Result<String> {
    Ok(compose_prompt_with_corpus(ws, thread_slug, claim_id, role, None)?.0)
}

/// Compose a blind referee prompt packet together with its monotonic line-anchored `AuditCorpus`.
pub fn compose_referee_packet(
    ws: &Workspace,
    thread_slug: &str,
    claim_id: &str,
    explicit_check_diff_base: Option<&str>,
) -> Result<(String, AuditCorpus)> {
    compose_prompt_with_corpus(
        ws,
        thread_slug,
        Some(claim_id),
        PromptRole::Referee,
        explicit_check_diff_base,
    )
}

fn push_anchored_bullet(
    out: &mut String,
    corpus: Option<&mut AuditCorpus>,
    tag: &'static str,
    text: &str,
    bullet_prefix: &str,
    cont_prefix: &str,
) {
    let mut lines = text.lines();
    let Some(first) = lines.next() else {
        return;
    };
    match corpus {
        Some(c) => {
            out.push_str(bullet_prefix);
            out.push_str(&c.push_line(tag, first));
            out.push('\n');
            for rest in lines {
                out.push_str(cont_prefix);
                out.push_str(&c.push_line(tag, rest));
                out.push('\n');
            }
        }
        None => {
            out.push_str(bullet_prefix);
            out.push_str(first);
            out.push('\n');
            for rest in lines {
                out.push_str(cont_prefix);
                out.push_str(rest);
                out.push('\n');
            }
        }
    }
}

fn compose_prompt_with_corpus(
    ws: &Workspace,
    thread_slug: &str,
    claim_id: Option<&str>,
    role: PromptRole,
    explicit_check_diff_base: Option<&str>,
) -> Result<(String, AuditCorpus)> {
    let mut corpus = AuditCorpus::default();
    let use_anchors = role == PromptRole::Referee;
    let thread = ws
        .threads
        .get(thread_slug)
        .ok_or_else(|| anyhow!("unknown thread `{thread_slug}`"))?;
    let ws_eval = evaluate_workspace(ws);
    let eval = &ws_eval.threads[thread_slug];

    if matches!(role, PromptRole::Fix | PromptRole::Context) && claim_id.is_none() {
        let lbl = if role == PromptRole::Context {
            "context"
        } else {
            "fix"
        };
        bail!("prompt role `{lbl}` requires a target `<claim>` id");
    }

    let mut out = String::new();
    if role == PromptRole::Context {
        let cid = claim_id.unwrap_or_default();
        out.push_str(&format!(
            "# autocrank card context: `{}/{}`\n\n",
            thread.slug, cid
        ));
    } else {
        out.push_str(&format!(
            "# autocrank task: {:?} on thread `{}`\n\n",
            role, thread.slug
        ));
    }
    out.push_str(&format!(
        "**Thread question:** {}\n",
        thread.config.question
    ));
    out.push_str(&format!(
        "**Verification mode:** {}\n\n",
        thread.config.mode
    ));

    let eff_convs = ws.effective_conventions(thread_slug);
    let linked_convs: Option<BTreeSet<&str>> =
        if matches!(role, PromptRole::Fix | PromptRole::Context)
            && let Some(cid) = claim_id
            && let Some(cl) = thread.claims.get(cid)
            && !cl.frontmatter.conventions.is_empty()
        {
            Some(
                cl.frontmatter
                    .conventions
                    .iter()
                    .map(String::as_str)
                    .collect(),
            )
        } else {
            None
        };
    if !eff_convs.is_empty() {
        let filtered: Vec<_> = eff_convs
            .iter()
            .filter(|(k, _)| {
                linked_convs
                    .as_ref()
                    .is_none_or(|set| set.contains(k.as_str()))
            })
            .collect();
        if !filtered.is_empty() {
            out.push_str("## Conventions (do not deviate silently)\n");
            for (k, (cv, is_shared, shadows)) in filtered {
                let scope = if *is_shared {
                    " [shared]"
                } else if *shadows {
                    " [overrides shared]"
                } else {
                    ""
                };
                let src = cv
                    .source_notation
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| format!(" [source notation: {}]", s.trim()))
                    .unwrap_or_default();
                let entry = format!("`{k}` ({}): {}{scope}{src}", cv.symbol, cv.definition);
                push_anchored_bullet(
                    &mut out,
                    use_anchors.then_some(&mut corpus),
                    "CONV",
                    &entry,
                    "- ",
                    "  ",
                );
            }
            out.push('\n');
        }
    }

    // Inject bottom-up frontier & route board for exploratory/proving roles, never for Referee
    // (keep the referee blind to search-history bias) and omit frontier bloat for scoped Fix/Context packets.
    if !matches!(
        role,
        PromptRole::Referee | PromptRole::Fix | PromptRole::Context
    ) {
        let frontier = compute_next_frontier(ws, &ws_eval, Some(thread_slug));
        if !frontier.is_empty() {
            out.push_str("## Next unblocked frontier (work bottom-up)\n");
            for item in frontier.iter().take(5) {
                let unblocks = if item.unblocks_count > 0 {
                    format!(" | unblocks {}", item.unblocks_count)
                } else {
                    String::new()
                };
                out.push_str(&format!(
                    "- `{}` [{}]{unblocks} — {} ({})\n",
                    item.card, item.label, item.title, item.suggested_action
                ));
            }
            out.push('\n');
        }
    }
    if role != PromptRole::Referee && !thread.routes.routes.is_empty() {
        let matching_routes: Vec<_> = thread
            .routes
            .routes
            .iter()
            .filter(|(_, r)| {
                if role != PromptRole::Context {
                    return true;
                }
                r.claims.is_empty() || claim_id.is_some_and(|cid| r.claims.iter().any(|c| c == cid))
            })
            .collect();
        if !matching_routes.is_empty() {
            out.push_str("## Thread routes & dead ends (do not repeat refuted paths)\n");
            for (rid, r) in matching_routes {
                out.push_str(&format!("- `{rid}` [{}] **{}**", r.status.label(), r.title));
                if !r.summary.trim().is_empty() {
                    out.push_str(&format!(" — {}", r.summary.trim()));
                }
                if !r.obstacle.trim().is_empty() {
                    out.push_str(&format!(
                        "\n  Obstacle/counterexample: {}",
                        r.obstacle.trim()
                    ));
                }
                if !r.revisit_when.trim().is_empty() {
                    out.push_str(&format!("\n  Revisit when: {}", r.revisit_when.trim()));
                }
                if !r.claims.is_empty() {
                    out.push_str(&format!("\n  Cards: {}", r.claims.join(", ")));
                }
                out.push('\n');
            }
            out.push('\n');
        }
    }

    if let Some(cid) = claim_id {
        let claim = thread
            .claims
            .get(cid)
            .ok_or_else(|| anyhow!("unknown card `{thread_slug}/{cid}`"))?;
        let st = &eval.states[cid];
        let lock_tag = if st.statement_lock_broken {
            " | STATEMENT LOCK BROKEN"
        } else if st.statement_locked {
            " | statement locked"
        } else {
            ""
        };
        if role == PromptRole::Referee {
            // Keep blind referees unaware of prior pass/gap derived status so second opinions
            // audit the mathematical packet strictly on its merits.
            out.push_str(&format!(
                "## Target card: `{}/{}` ({}, Merkle hash `{}`{lock_tag})\n\n",
                thread.slug,
                cid,
                claim.frontmatter.kind.label(),
                st.short_hash,
            ));
        } else {
            out.push_str(&format!(
                "## Target card: `{}/{}` ({}, Merkle hash `{}` | current derived state: {}{lock_tag})\n\n",
                thread.slug,
                cid,
                claim.frontmatter.kind.label(),
                st.short_hash,
                st.label
            ));
        }
        if !st.taints.is_empty() {
            out.push_str(&format!("**Active flags:** {}\n\n", st.taints.join("; ")));
        }
        if role == PromptRole::Referee {
            if let Some(diff_sec) = render_check_modified_section(
                ws,
                thread,
                cid,
                st,
                explicit_check_diff_base,
                Some(&mut corpus),
            ) {
                out.push_str(&diff_sec);
            }
        } else if st.check_modified_since_referee {
            out.push_str(
                "**Warning:** A bound check script was modified since the last blind referee pass.\n\n",
            );
        }
        if role == PromptRole::Referee {
            // Keep the referee strictly blind to unhashed `## Notes` so verdicts
            // grade only the Merkle-hashed mathematical statement and proof.
            let stmt_heading = match claim.frontmatter.kind {
                CardKind::Definition => "Definition",
                CardKind::Example => "Example",
                CardKind::Claim => "Statement",
            };
            let stmt_anchored = corpus.push_multiline("S", claim.statement_section.trim());
            let proof_anchored = corpus.push_multiline("P", claim.proof_section.trim());
            out.push_str("```markdown\n");
            out.push_str(&format!(
                "# {}\n\n## {stmt_heading}\n\n{stmt_anchored}\n## Proof\n\n{proof_anchored}",
                claim.frontmatter.title,
            ));
            out.push_str("```\n\n");
        } else {
            out.push_str("```markdown\n");
            out.push_str(claim.raw_text.trim());
            out.push_str("\n```\n\n");
        }

        if let Some(ref pf) = claim.frontmatter.proof_file
            && let Ok(p) = safe_join(&thread.dir, pf)
            && let Ok(tex) = fs::read_to_string(&p)
        {
            let trimmed = tex.trim();
            let body = if role == PromptRole::Context
                && trimmed.len() > MAX_INLINED_PROOF_FILE_BYTES
            {
                let mut end = MAX_INLINED_PROOF_FILE_BYTES;
                while end > 0 && !trimmed.is_char_boundary(end) {
                    end -= 1;
                }
                format!(
                    "{}\n% ... [truncated external proof_file after {MAX_INLINED_PROOF_FILE_BYTES} bytes of {} total]",
                    &trimmed[..end],
                    trimmed.len()
                )
            } else {
                trimmed.to_string()
            };
            if use_anchors {
                let pf_anchored = corpus.push_multiline("PF", &body);
                out.push_str(&format!(
                    "### External proof file (`{pf}`)\n```latex\n{pf_anchored}```\n\n",
                ));
            } else {
                out.push_str(&format!(
                    "### External proof file (`{pf}`)\n```latex\n{body}\n```\n\n",
                ));
            }
        }

        if !claim.frontmatter.deps.is_empty() {
            let mut project_deps = Vec::new();
            let mut cross_convs: BTreeSet<(String, String)> = BTreeSet::new();
            for raw_dep in &claim.frontmatter.deps {
                let (dt, dc_id) = parse_card_ref(thread_slug, raw_dep);
                let disp = CardKey::new(dt, dc_id).display_for(thread_slug);
                if let (Some(dc), Some(dst)) = (ws.card(dt, dc_id), ws_eval.card(dt, dc_id)) {
                    if dt != thread_slug {
                        for ck in &dc.frontmatter.conventions {
                            cross_convs.insert((dt.to_string(), ck.clone()));
                        }
                    }
                    project_deps.push(format!(
                        "`{disp}` ({} | {} | hash `{}`): {}",
                        dc.frontmatter.kind.label(),
                        dst.label,
                        dst.short_hash,
                        dc.statement_section.trim()
                    ));
                } else {
                    project_deps.push(format!("`{disp}` [MISSING]"));
                }
            }
            if !project_deps.is_empty() {
                out.push_str("### Upstream dependencies\n");
                for l in &project_deps {
                    push_anchored_bullet(
                        &mut out,
                        use_anchors.then_some(&mut corpus),
                        "DEP",
                        l,
                        "- ",
                        "  ",
                    );
                }
                out.push('\n');
            }

            if !cross_convs.is_empty() {
                let mut lines = Vec::new();
                for (other_t, ck) in &cross_convs {
                    if let Some((cv, is_shared)) = ws.resolve_convention(other_t, ck) {
                        if is_shared && eff_convs.get(ck).is_some_and(|(_, sh, _)| *sh) {
                            continue;
                        }
                        let src = cv
                            .source_notation
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .map(|s| format!(" [source notation: {}]", s.trim()))
                            .unwrap_or_default();
                        lines.push(format!(
                            "[from thread `{other_t}`] `{ck}` ({}): {}{src}",
                            cv.symbol, cv.definition
                        ));
                    }
                }
                if !lines.is_empty() {
                    out.push_str("### Cross-thread upstream conventions\n");
                    for l in &lines {
                        push_anchored_bullet(
                            &mut out,
                            use_anchors.then_some(&mut corpus),
                            "CONV",
                            l,
                            "- ",
                            "  ",
                        );
                    }
                    out.push('\n');
                }
            }
        }

        if role == PromptRole::Context {
            let mut used_by = Vec::new();
            for (ot_slug, ot_data) in &ws.threads {
                for (oc_id, oc_doc) in &ot_data.claims {
                    if ot_slug == thread_slug && oc_id == cid {
                        continue;
                    }
                    if oc_doc
                        .frontmatter
                        .deps
                        .iter()
                        .any(|raw| parse_card_ref(ot_slug, raw) == (thread_slug, cid))
                    {
                        let disp = CardKey::new(ot_slug, oc_id).display_for(thread_slug);
                        used_by.push(format!("`{disp}`"));
                    }
                }
            }
            if !used_by.is_empty() {
                out.push_str(&format!("**Used by:** {}\n\n", used_by.join(", ")));
            }
        }

        if !claim.frontmatter.sources.is_empty() {
            out.push_str("### Cited sources & excerpts\n");
            let mut excerpt_shared_convs: BTreeSet<String> = BTreeSet::new();
            let mut seen_excerpts: BTreeSet<(String, String)> = BTreeSet::new();
            if let Some(ref ae) = claim.frontmatter.audited_excerpt {
                let (ae_sid, ae_ex) = parse_source_ref(ae);
                if let Some(ae_slug) = ae_ex {
                    seen_excerpts.insert((ae_sid.to_string(), ae_slug.to_string()));
                }
            }
            for raw_ref in &claim.frontmatter.sources {
                let (sid, ex_opt) = parse_source_ref(raw_ref);
                if let Some(s) = thread.sources.sources.get(sid) {
                    let meta = format!(
                        "`{raw_ref}` [{}]: {} ({})",
                        s.provenance.label(),
                        s.citation,
                        s.ref_note
                    );
                    push_anchored_bullet(
                        &mut out,
                        use_anchors.then_some(&mut corpus),
                        "EX",
                        &meta,
                        "- ",
                        "  ",
                    );
                } else if let Some(ls) = ws.library.index.sources.get(sid) {
                    let meta = format!(
                        "`{raw_ref}` [{}]: {} ({})",
                        ls.provenance.label(),
                        ls.citation,
                        ls.ref_note
                    );
                    push_anchored_bullet(
                        &mut out,
                        use_anchors.then_some(&mut corpus),
                        "EX",
                        &meta,
                        "- ",
                        "  ",
                    );
                }
                if let Some(ex_slug) = ex_opt
                    && let Some(ex) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex_slug))
                {
                    let mut queue = std::collections::VecDeque::new();
                    if seen_excerpts.insert((sid.to_string(), ex_slug.to_string())) {
                        queue.push_back((sid.to_string(), ex_slug.to_string(), false));
                    }
                    while let Some((cur_sid, cur_slug, is_ctx)) = queue.pop_front() {
                        let Some(cur_ex) = ws
                            .library
                            .excerpts
                            .get(&cur_sid)
                            .and_then(|m| m.get(&cur_slug))
                        else {
                            let missing =
                                format!("Context excerpt `{cur_sid}#{cur_slug}` [MISSING]");
                            push_anchored_bullet(
                                &mut out,
                                use_anchors.then_some(&mut corpus),
                                "EX",
                                &missing,
                                "  > ",
                                "  > ",
                            );
                            continue;
                        };
                        for ck in &cur_ex.frontmatter.conventions {
                            excerpt_shared_convs.insert(ck.clone());
                        }
                        let status_tag = if ws.library.is_excerpt_receipt_stale(&cur_sid, &cur_slug)
                        {
                            "modified_after_verify"
                        } else {
                            cur_ex.frontmatter.status.label()
                        };
                        let suspect_tag = if cur_ex.frontmatter.suspect {
                            " [SUSPECT — DO NOT TRUST]"
                        } else {
                            ""
                        };
                        let role_tag = if is_ctx { "Context excerpt" } else { "Excerpt" };
                        // Blind referees see ONLY `verbatim_body` (unhashed `## Notes` stay hidden);
                        // dev/fix agents see full `body` including notation reminders in `## Notes`.
                        let excerpt_text = if role == PromptRole::Referee {
                            cur_ex.verbatim_body.trim()
                        } else {
                            cur_ex.body.trim()
                        };
                        let ex_hdr = format!(
                            "{role_tag} `{cur_sid}#{cur_slug}` ({}, status={status_tag}{suspect_tag}):",
                            cur_ex.frontmatter.title
                        );
                        if use_anchors {
                            out.push_str(&format!("  > {}\n", corpus.push_line("EX", &ex_hdr)));
                            for line in excerpt_text.lines() {
                                out.push_str(&format!("  > {}\n", corpus.push_line("EX", line)));
                            }
                        } else {
                            out.push_str(&format!(
                                "  > {ex_hdr}\n  > {}\n",
                                excerpt_text.replace('\n', "\n  > ")
                            ));
                        }
                        for raw_ctx in &cur_ex.frontmatter.context {
                            let (csid, cex) = resolve_excerpt_context_ref(&cur_sid, raw_ctx);
                            if seen_excerpts.insert((csid.to_string(), cex.to_string())) {
                                queue.push_back((csid.to_string(), cex.to_string(), true));
                            }
                        }
                    }
                    let _ = ex;
                }
            }
            out.push('\n');

            if !excerpt_shared_convs.is_empty() {
                let mut conv_lines = Vec::new();
                for ck in &excerpt_shared_convs {
                    if eff_convs.get(ck).is_some_and(|(_, sh, _)| *sh) {
                        continue;
                    }
                    if let Some(cv) = ws.conventions.symbols.get(ck) {
                        let src = cv
                            .source_notation
                            .as_deref()
                            .filter(|s| !s.trim().is_empty())
                            .map(|s| format!(" [source notation: {}]", s.trim()))
                            .unwrap_or_default();
                        conv_lines.push(format!("`{ck}` ({}): {}{src}", cv.symbol, cv.definition));
                    } else {
                        conv_lines.push(format!("`{ck}` [MISSING SHARED CONVENTION]"));
                    }
                }
                if !conv_lines.is_empty() {
                    out.push_str("### Shared conventions referenced by cited excerpts\n");
                    for l in &conv_lines {
                        push_anchored_bullet(
                            &mut out,
                            use_anchors.then_some(&mut corpus),
                            "CONV",
                            l,
                            "- ",
                            "  ",
                        );
                    }
                    out.push('\n');
                }
            }
        }

        let ev_opt = thread.evidence.get(cid);
        if !claim.frontmatter.checks.is_empty() {
            out.push_str("### Bound checks & receipts\n");
            for spec in &claim.frontmatter.checks {
                match ev_opt.and_then(|e| e.checks.get(&spec.id)) {
                    Some(rec) => {
                        let current = crate::merkle::is_check_receipt_current_for_state(
                            thread, spec, rec, st,
                        );
                        let fresh = if current { "current" } else { "STALE" };
                        let status_line = format!(
                            "`{}` (`{}`, {}, {}): passed={} (exit {})",
                            spec.id,
                            spec.path,
                            spec.kind.label(),
                            fresh,
                            rec.passed,
                            rec.exit_code
                        );
                        push_anchored_bullet(
                            &mut out,
                            use_anchors.then_some(&mut corpus),
                            "CHK",
                            &status_line,
                            "- ",
                            "  ",
                        );
                        if let Some(ref sig) = rec.lean_signature {
                            let sig_line = format!("Lean signature: `{sig}`");
                            push_anchored_bullet(
                                &mut out,
                                use_anchors.then_some(&mut corpus),
                                "CHK",
                                &sig_line,
                                "  ",
                                "  ",
                            );
                        }
                        if let Some(ref ax) = rec.lean_axioms {
                            let ax_line = format!("Lean axioms: {ax:?}");
                            push_anchored_bullet(
                                &mut out,
                                use_anchors.then_some(&mut corpus),
                                "CHK",
                                &ax_line,
                                "  ",
                                "  ",
                            );
                        }
                        if role == PromptRole::Context {
                            if !rec.stderr_tail.trim().is_empty() {
                                out.push_str(&format!(
                                    "  stderr tail:\n  ```text\n  {}\n  ```\n",
                                    rec.stderr_tail.trim().replace('\n', "\n  ")
                                ));
                            }
                            if !rec.passed && !rec.stdout_tail.trim().is_empty() {
                                out.push_str(&format!(
                                    "  stdout tail:\n  ```text\n  {}\n  ```\n",
                                    rec.stdout_tail.trim().replace('\n', "\n  ")
                                ));
                            }
                        }
                    }
                    None => {
                        let unrun_line = format!(
                            "`{}` (`{}`, {}, UNRUN): no receipt recorded yet",
                            spec.id,
                            spec.path,
                            spec.kind.label()
                        );
                        push_anchored_bullet(
                            &mut out,
                            use_anchors.then_some(&mut corpus),
                            "CHK",
                            &unrun_line,
                            "- ",
                            "  ",
                        );
                    }
                }
                if matches!(
                    role,
                    PromptRole::Referee | PromptRole::Fix | PromptRole::Context
                ) {
                    match safe_join(&thread.dir, &spec.path)
                        .and_then(|p| Ok(fs::read_to_string(p)?))
                    {
                        Ok(src_code) => {
                            let lang = fence_lang_for_path(&spec.path);
                            let rendered_src = if use_anchors {
                                corpus.push_truncated_source(
                                    "CHK",
                                    &src_code,
                                    MAX_INLINED_CHECK_BYTES,
                                )
                            } else {
                                format_numbered_source(&src_code)
                            };
                            out.push_str(&format!(
                                "\n#### Check script source: `{}` (`{}`)\n```{lang}\n{rendered_src}```\n",
                                spec.id, spec.path,
                            ));
                        }
                        Err(e) => {
                            let missing =
                                format!("[MISSING/UNREADABLE CHECK FILE `{}`: {e}]", spec.path);
                            push_anchored_bullet(
                                &mut out,
                                use_anchors.then_some(&mut corpus),
                                "CHK",
                                &missing,
                                "  > ",
                                "  > ",
                            );
                        }
                    }
                }
            }
            out.push('\n');
        }

        // Inject prior referee bug report(s) into Fix/Develop/Falsify/Context prompts so revisions address all findings.
        if let Some(ev) = ev_opt
            && matches!(
                role,
                PromptRole::Fix | PromptRole::Develop | PromptRole::Falsify | PromptRole::Context
            )
        {
            let non_pass: Vec<&RefereeRecord> = ev
                .all_referee_passes()
                .into_iter()
                .filter(|r| r.verdict != RefereeVerdict::Pass)
                .collect();
            for r in &non_pass {
                let fresh = if st.matches_receipt_hash(&r.claim_hash) {
                    "current hash"
                } else {
                    "prior hash"
                };
                out.push_str(&format!(
                    "### Prior referee bug report ({} by {}, {})\n{}\n\n",
                    r.verdict,
                    r.meta_summary(),
                    fresh,
                    r.notes.trim()
                ));
            }
            if role == PromptRole::Context
                && non_pass.is_empty()
                && let Some(r) = ev.referee.as_ref()
            {
                let fresh = if st.matches_receipt_hash(&r.claim_hash) {
                    "current hash"
                } else {
                    "prior hash"
                };
                out.push_str(&format!(
                    "### Latest blind referee verdict\n- {} by {} ({})\n\n",
                    r.verdict,
                    r.meta_summary(),
                    fresh
                ));
            }
        }

        if role == PromptRole::Referee {
            let pre = run_referee_prechecks(ws, thread, eval, cid);
            if !pre.blockers.is_empty() || !pre.warnings.is_empty() {
                out.push_str("### Deterministic pre-check notes\n");
                for b in &pre.blockers {
                    out.push_str(&format!("- [BLOCKER:{}] {}\n", b.code, b.message));
                }
                for w in &pre.warnings {
                    out.push_str(&format!("- [WARN:{}] {}\n", w.code, w.message));
                }
                out.push('\n');
            }
        }
    }

    match role {
        PromptRole::Context => {
            out.push_str(
                "## Context notes\n\
                 Self-contained card context exported from `autocrank` (statement/definition, proof, working notes, \
                 linked conventions, upstream premises, cited excerpts, bound checks, and logged dead ends).\n\
                 Follow the linked conventions above, preserve all stated hypotheses, and avoid repeating logged dead ends.\n",
            );
        }
        PromptRole::Scout => {
            out.push_str(
                "## Instructions (Scout)\n\
                 Map 3-5 distinct candidate approaches to the thread question (<=150 words each): \
                 core idea, key dependencies (mark recalled citations `[UNVERIFIED]`), and cheapest falsification test. \
                 Check `Thread routes & dead ends` above and skip already-refuted paths unless their revisit condition now holds. \
                 Do not write proofs yet.\n",
            );
        }
        PromptRole::Falsify => {
            out.push_str(
                "## Instructions (Falsification First)\n\
                 Your ONLY goal is to BREAK the target claim on small, boundary, or degenerate cases.\n\
                 Write a runnable falsification script under `checks/` (and register it with `kind = \"falsification\"` in frontmatter).\n\
                 If you find a counterexample, record the dead end in `threads/<thread>/routes.toml` (via `autocrank route add`).\n\
                 Do not edit `.evidence/`, do not run `autocrank referee run`/`record` or spawn referee subagents, and do not leave stray scratch scripts outside `checks/`.\n\
                 Exit non-zero if a counterexample is found.\n",
            );
        }
        PromptRole::Develop => {
            out.push_str(
                "## Instructions (Develop)\n\
                 Develop the proof of ONLY this claim (or its `proof_file` / Lean target if formal/hybrid).\n\
                 - Never edit `.evidence/` (state is derived by autocrank).\n\
                 - Never run `autocrank referee run`/`record` or spawn blind referee subagents during a development turn — a separate fresh referee audits once you finish.\n\
                 - Do NOT leave stray temporary scripts (e.g. `rewrite.py`) in the repository root or edit unrelated files.\n\
                 - Keep working remarks in `## Notes`; put rigorous mathematics in `## Statement` and `## Proof`.\n\
                 - Register every load-bearing external paper in `library/` (or `sources.toml`) with honest provenance and `#excerpt` pins. \
                 Leave newly transcribed excerpts in `draft`/`ocr_unverified` status and pause cleanly for the repository owner to verify them (never run `autocrank source verify-excerpt` or set `status = \"verified\"` yourself).\n\
                 - If a prior referee bug report is attached above: fix every genuine error or gap rigorously. \
                 If you believe a referee item misunderstood a valid step, do NOT blindly rewrite it—add an explicit justification right where the confusion arose so a fresh referee cannot misread it.\n\
                 - If this approach hits a decisive obstruction, log it as a `dead_end` in `routes.toml` instead of papering over the gap.\n",
            );
        }
        PromptRole::Fix => {
            let cid = claim_id.unwrap_or("<claim>");
            out.push_str(&format!(
                "## Instructions (Scoped Fixer — Pre-Packed Context)\n\
                 Everything you need to resolve the referee findings above (the full target card, referee report(s), \
                 linked conventions, upstream dependency statements, cited excerpts, and numbered check script sources) \
                 is ALREADY inlined above.\n\
                 - Do NOT waste turns re-reading `AGENTS.md`, `project.toml`, or running `autocrank context` / `autocrank status`.\n\
                 - Edit ONLY `threads/{t}/cards/{cid}.md`, its declared `proof_file` (if any), and its bound check script(s) under `threads/{t}/checks/`.\n\
                 - Do NOT create stray draft, scratch, or helper scripts (e.g. `rewrite.py`) under `notes/` or elsewhere in the repository.\n\
                 - Never edit `.evidence/`, never run `autocrank referee run`/`record` or spawn referee subagents, and never run `autocrank source verify-excerpt` or set `status = \"verified\"` in `library/excerpts/`. \
                 If fixing a gap requires an unverified or missing excerpt, add/update it as `draft` and state clearly that repository owner verification is required.\n\
                 - Fix every genuine mathematical error, gap, or weak/tautological check script. If a referee item misunderstood a valid step, add an explicit justification right where the confusion arose.\n\
                 - Before finishing, test your bound check script(s) directly (or via `autocrank run-check {t} {cid}`, which runs dry-run without touching `.evidence/` inside automated workers) and run `autocrank referee precheck {t} {cid}` to verify zero mechanical blockers, then exit.\n",
                t = thread.slug,
            ));
        }
        PromptRole::Referee => {
            out.push_str(
                "## Instructions (Adversarial Referee — Bug Report Only)\n\
                 Your job is to FIND ERRORS and GAPS, NOT to agree and NOT to rewrite or fix the proof.\n\
                 Audit systematically:\n\
                 1. **Step-by-step logical validity (`PROOF_AUDIT`):** flag every unjustified leap, handwave, sign/normalization slip, or circular step. Mark `PROOF_AUDIT: FAIL` if any logical defect, unjustified transition, or unexplained unused hypothesis is found.\n\
                 2. **Unused-hypothesis audit:** list every assumption stated in `## Statement`. If any assumption is never used in `## Proof`, judge whether it is genuinely redundant or signals a missing argument/gap.\n\
                 3. **External citation & definition expansion (`EXCERPT_COVERAGE`):** for every cited source or `#excerpt`, check that the cited theorem's local definitions and hypotheses (including any inlined context excerpts and `source_notation` mappings) match this thread's conventions and ambient objects. Mark `EXCERPT_COVERAGE: FAIL` if any load-bearing cited source lacks a pinned `#excerpt`, is flagged `[SUSPECT]`, or mismatches how the proof invokes it. Do NOT fail `EXCERPT_COVERAGE` solely because a pinned excerpt has `status=draft` or `status=ocr_unverified`—human PDF verification is tracked separately; audit the excerpt's stated hypotheses and application on its merits (use `N/A` only when no external sources are cited).\n\
                 4. **Bound checks & Lean signatures (`CHECK_AUDIT`):** inspect the actual inlined check script source code above (do not trust exit codes alone!). Actively hunt for **oracle circularity and degenerate testing**: flag scripts that compute both sides of an assertion from the proof's own derived formula instead of an independent ground-truth definition, construct inputs backward from expected outputs, test only trivial/abelian/diagonal/coboundary/small hardcoded instances, swallow exceptions or skip assertions on failure, or omit boundary/non-trivial cases. If Lean is present, verify that the Lean statement matches the prose statement without vacuous/unsatisfiable hypotheses, hardcoded bridges, or `sorry`/custom axioms, and flag any `UNRUN` or `STALE` checks. Mark `CHECK_AUDIT: FAIL` if any bound check is circular, tautological, degenerate, mismatched, `UNRUN`/`STALE`, or incomplete (use `N/A` only when no checks are bound).\n\n\
                 **Anchored-quote requirement (`GAP` / `FAIL`):** every auditable line above carries a monotonic section anchor (`[S:N]`, `[P:N]`, `[PF:N]`, `[DEP:N]`, `[CONV:N]`, `[EX:N]`, `[CHK:N]`, `[DIFF:N]`). Every item in `CRITICAL_ERRORS` and `GAPS` MUST cite its exact `[SECTION:LINE]` (or `[SECTION:A-B]`) anchor paired with a verbatim `\"quoted snippet\"` copied from that line (e.g., `[P:4] \"multiplying both sides by $n > 0$\"` or `[CHK:12] \"assert True\"`). Findings without verified anchored quotes are flagged as unanchored.\n\
                 Strict verdict rule: return `PASS` ONLY if `CRITICAL_ERRORS` and `GAPS` are both `none`, AND none of `PROOF_AUDIT`, `CHECK_AUDIT`, or `EXCERPT_COVERAGE` is `FAIL` or `ABSTAIN`. Return `ABSTAIN` (with a concrete `ABSTAIN_REASON:`) ONLY when you genuinely cannot verify the proof from this self-contained packet (e.g., an essential definition or computation is missing, or verification requires an external CAS/Lean computation not provided here) and you have found no concrete `CRITICAL_ERRORS` or `GAPS`.\n\
                 End your response with this exact fenced verdict block so autocrank can record it:\n\
                 ```autocrank-verdict\n\
                 VERDICT: PASS | GAP | FAIL | ABSTAIN\n\
                 PROOF_AUDIT: PASS | FAIL | ABSTAIN\n\
                 CHECK_AUDIT: PASS | FAIL | ABSTAIN | N/A\n\
                 EXCERPT_COVERAGE: PASS | FAIL | ABSTAIN | N/A\n\
                 CRITICAL_ERRORS: none | <[SECTION:LINE] \"verbatim quote\" — concrete logical error>\n\
                 GAPS: none | <[SECTION:LINE] \"verbatim quote\" — missing step or weak/circular check>\n\
                 ABSTAIN_REASON: none | <required when VERDICT is ABSTAIN: concrete reason verification is impossible from this packet>\n\
                 UNUSED_HYPOTHESES: none | <any hypothesis in Statement not used in Proof>\n\
                 SUMMARY: <concise technical findings>\n\
                 ```\n",
            );
        }
    }

    Ok((out, corpus))
}

/// Append explicit automated-worker guardrails to a `cook`/`swarm` dev/falsify/fix prompt so
/// interactive instructions in repository `AGENTS.md` (running `autocrank referee` or spawning
/// blind referee subagents) cannot trick the worker into touching `.evidence/` or doubling load.
pub fn append_cook_worker_instructions(prompt: &mut String, thread: &str, claim: &str) {
    prompt.push_str(&format!(
        "\n## Automated Worker Turn (`{}=1` — Overrides Interactive `AGENTS.md`)\n\
         You are executing inside an automated `autocrank cook` / Swarm worker turn.\n\
         - **Do NOT run `autocrank referee run` or `autocrank referee record`, and do NOT spawn blind referee subagents.** \
         The harness automatically runs bound checks, persists `.evidence/`, runs prechecks, and launches a fresh blind referee right after you exit.\n\
         - **Never modify `.evidence/`.** You may test bound checks directly or via `autocrank run-check {thread} {claim}` (dry-run mode in worker turns; does not write `.evidence/`) and run `autocrank referee precheck {thread} {claim}`.\n\
         - **Keep changes strictly in scope** (`threads/{thread}/cards/{claim}.md`, its `proof_file`, its bound checks under `threads/{thread}/checks/`, `threads/{thread}/routes.toml`, `conventions.toml`, or draft `library/excerpts/`). Do not leave temporary helper scripts (e.g. `rewrite.py`) in the repository.\n\
         - **Exit immediately** once your edits and checks pass.\n",
        crate::drivers::COOK_WORKER_ENV,
    ));
}

/// Parsed outcome of `invoke_referee_with_retry*` so callers can log token telemetry on malformed
/// outputs without turning parse failures into mathematical `GAP` verdicts in `.evidence/`.
#[derive(Debug)]
pub enum RefereeInvokeResult {
    Parsed {
        verdict: RefereeVerdict,
        notes: String,
        unanchored_quote: bool,
        invocation: DriverInvocation,
    },
    ParseFailed {
        raw_text: String,
        invocation: DriverInvocation,
    },
}

/// Run a blind referee driver call and parse the fenced verdict block, performing at most one
/// lightweight retry (either formatting-repair OR anchored-quote repair, never both).
#[cfg(test)]
pub async fn invoke_referee_with_retry(
    driver: &DriverConfig,
    prompt: &str,
    cwd: &Path,
    opts: &InvokeOptions,
) -> Result<RefereeInvokeResult> {
    invoke_referee_with_retry_streaming(driver, prompt, cwd, opts, None, None, None, None).await
}

fn is_cancelled(cancel_rx: Option<&watch::Receiver<bool>>) -> bool {
    cancel_rx.is_some_and(|rx| *rx.borrow())
}

fn merge_retry_invocation(base: &mut DriverInvocation, retry: DriverInvocation) {
    base.requests.extend(retry.requests);
    base.wall_ms += retry.wall_ms;
    if base.model.is_none() {
        base.model = retry.model;
    }
}

/// Like `invoke_referee_with_retry`, streaming compact runner progress into `log_tx`, honoring
/// `cancel_rx`, managing `step_timeout` internally so a timed-out `quote_retry` never discards
/// an already-parsed Call #1 verdict, and sharing a strict 1-retry budget between `parse_retry`
/// and `quote_retry` (both executed at `EffortLevel::Low`).
#[allow(clippy::too_many_arguments)]
pub async fn invoke_referee_with_retry_streaming(
    driver: &DriverConfig,
    prompt: &str,
    cwd: &Path,
    opts: &InvokeOptions,
    corpus: Option<&AuditCorpus>,
    step_timeout: Option<Duration>,
    log_tx: Option<&broadcast::Sender<String>>,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<RefereeInvokeResult> {
    let started = Instant::now();
    let call1_fut =
        invoke_driver_with_options_streaming(driver, prompt, cwd, opts, log_tx, cancel_rx.clone());
    let mut inv = match step_timeout {
        Some(dur) => match tokio::time::timeout(dur, call1_fut).await {
            Ok(res) => res?,
            Err(_) => bail!("referee step timed out"),
        },
        None => call1_fut.await?,
    };

    let mut retry_opts = opts.clone();
    retry_opts.effort = Some(EffortLevel::Low);

    if let Ok(parsed1) = parse_referee_output_detailed(&inv.text) {
        let Some(c) = corpus.filter(|c| !c.is_empty()) else {
            return Ok(RefereeInvokeResult::Parsed {
                verdict: parsed1.verdict,
                notes: parsed1.notes,
                unanchored_quote: false,
                invocation: inv,
            });
        };
        if verify_anchored_quotes(&parsed1, c) {
            return Ok(RefereeInvokeResult::Parsed {
                verdict: parsed1.verdict,
                notes: parsed1.notes,
                unanchored_quote: false,
                invocation: inv,
            });
        }
        if is_cancelled(cancel_rx.as_ref()) {
            bail!("referee cancelled");
        }
        let retry_timeout = match step_timeout {
            Some(total) => {
                let rem = total.saturating_sub(started.elapsed());
                if rem < Duration::from_secs(QUOTE_RETRY_MIN_REMAINING_SECS) {
                    inv.policy_flags.push("quote_retry_skipped_timeout".into());
                    return Ok(RefereeInvokeResult::Parsed {
                        verdict: parsed1.verdict,
                        notes: parsed1.notes,
                        unanchored_quote: true,
                        invocation: inv,
                    });
                }
                rem.min(Duration::from_secs(QUOTE_RETRY_MAX_SECS))
            }
            None => Duration::from_secs(QUOTE_RETRY_MAX_SECS),
        };

        let prior: String = inv.text.chars().take(6000).collect();
        let ref_lines = c.render_reference_snippet(MAX_QUOTE_RETRY_CORPUS_BYTES);
        let quote_repair_prompt = format!(
            "Your previous referee verdict (`{v1}`) lacked verified anchored quotes from the blind packet for its `CRITICAL_ERRORS`/`GAPS` findings.\n\
             Re-emit ONLY the exact fenced `autocrank-verdict` block below, grounding EVERY non-empty item in `CRITICAL_ERRORS` and `GAPS` with its exact `[SECTION:LINE]` anchor and a verbatim `\"quoted snippet\"` copied from the anchored packet lines below.\n\
             Do NOT downgrade or soften your verdict (`VERDICT` must stay at least `{v1}` severity).\n\
             ```autocrank-verdict\n\
             VERDICT: PASS | GAP | FAIL | ABSTAIN\n\
             PROOF_AUDIT: PASS | FAIL | ABSTAIN\n\
             CHECK_AUDIT: PASS | FAIL | ABSTAIN | N/A\n\
             EXCERPT_COVERAGE: PASS | FAIL | ABSTAIN | N/A\n\
             CRITICAL_ERRORS: none | <[SECTION:LINE] \"verbatim quote\" — finding>\n\
             GAPS: none | <[SECTION:LINE] \"verbatim quote\" — finding>\n\
             ABSTAIN_REASON: none | <required if ABSTAIN>\n\
             UNUSED_HYPOTHESES: none | <items>\n\
             SUMMARY: <concise summary>\n\
             ```\n\n\
             Previous audit text:\n{prior}\n\n\
             Anchored packet lines:\n{ref_lines}",
            v1 = parsed1.verdict,
        );
        inv.policy_flags.push("quote_retry".into());
        let retry_fut = invoke_driver_with_options_streaming(
            driver,
            &quote_repair_prompt,
            cwd,
            &retry_opts,
            log_tx,
            cancel_rx.clone(),
        );
        match tokio::time::timeout(retry_timeout, retry_fut).await {
            Ok(Ok(retry_inv)) => {
                let retry_text = retry_inv.text.clone();
                merge_retry_invocation(&mut inv, retry_inv);
                if let Ok(parsed2) = parse_referee_output_detailed(&retry_text) {
                    if parsed2.verdict.severity() < parsed1.verdict.severity() {
                        inv.policy_flags
                            .push("quote_retry_downgrade_blocked".into());
                        return Ok(RefereeInvokeResult::Parsed {
                            verdict: parsed1.verdict,
                            notes: parsed1.notes,
                            unanchored_quote: true,
                            invocation: inv,
                        });
                    }
                    if verify_anchored_quotes(&parsed2, c) {
                        return Ok(RefereeInvokeResult::Parsed {
                            verdict: parsed2.verdict,
                            notes: parsed2.notes,
                            unanchored_quote: false,
                            invocation: inv,
                        });
                    }
                }
                inv.policy_flags.push("quote_retry_fallback".into());
                return Ok(RefereeInvokeResult::Parsed {
                    verdict: parsed1.verdict,
                    notes: parsed1.notes,
                    unanchored_quote: true,
                    invocation: inv,
                });
            }
            Ok(Err(e)) => {
                if is_cancelled(cancel_rx.as_ref()) {
                    return Err(e);
                }
                inv.policy_flags.push("quote_retry_fallback".into());
                return Ok(RefereeInvokeResult::Parsed {
                    verdict: parsed1.verdict,
                    notes: parsed1.notes,
                    unanchored_quote: true,
                    invocation: inv,
                });
            }
            Err(_) => {
                inv.policy_flags.push("quote_retry_fallback".into());
                return Ok(RefereeInvokeResult::Parsed {
                    verdict: parsed1.verdict,
                    notes: parsed1.notes,
                    unanchored_quote: true,
                    invocation: inv,
                });
            }
        }
    }

    if is_cancelled(cancel_rx.as_ref()) {
        bail!("referee cancelled");
    }
    let parse_retry_timeout = match step_timeout {
        Some(total) => {
            let rem = total.saturating_sub(started.elapsed());
            if rem < Duration::from_secs(5) {
                inv.policy_flags.push("parse_retry_failed".into());
                let raw_text = inv.text.clone();
                return Ok(RefereeInvokeResult::ParseFailed {
                    raw_text,
                    invocation: inv,
                });
            }
            Some(rem)
        }
        None => None,
    };

    let prior: String = inv.text.chars().take(6000).collect();
    let repair_prompt = format!(
        "Your previous referee audit omitted the required `autocrank-verdict` block (or omitted `ABSTAIN_REASON:` for `VERDICT: ABSTAIN`). \
         Re-express ONLY the exact findings from your audit below in this exact fenced block (do not change your findings, and preserve `[SECTION:LINE] \"verbatim quote\"` anchors on every item in `CRITICAL_ERRORS` and `GAPS`):\n\
         ```autocrank-verdict\n\
         VERDICT: PASS | GAP | FAIL | ABSTAIN\n\
         PROOF_AUDIT: PASS | FAIL | ABSTAIN\n\
         CHECK_AUDIT: PASS | FAIL | ABSTAIN | N/A\n\
         EXCERPT_COVERAGE: PASS | FAIL | ABSTAIN | N/A\n\
         CRITICAL_ERRORS: none | <[SECTION:LINE] \"verbatim quote\" — finding>\n\
         GAPS: none | <[SECTION:LINE] \"verbatim quote\" — finding>\n\
         ABSTAIN_REASON: none | <required if ABSTAIN>\n\
         UNUSED_HYPOTHESES: none | <items>\n\
         SUMMARY: <concise summary>\n\
         ```\n\n\
         Previous audit text:\n{prior}\n"
    );
    inv.policy_flags.push("parse_retry".into());
    let retry_fut = invoke_driver_with_options_streaming(
        driver,
        &repair_prompt,
        cwd,
        &retry_opts,
        log_tx,
        cancel_rx,
    );
    let retry_inv = match parse_retry_timeout {
        Some(dur) => match tokio::time::timeout(dur, retry_fut).await {
            Ok(res) => res?,
            Err(_) => {
                inv.policy_flags.push("parse_retry_failed".into());
                let raw_text = inv.text.clone();
                return Ok(RefereeInvokeResult::ParseFailed {
                    raw_text,
                    invocation: inv,
                });
            }
        },
        None => retry_fut.await?,
    };
    let retry_text = retry_inv.text.clone();
    merge_retry_invocation(&mut inv, retry_inv);
    if let Ok(parsed2) = parse_referee_output_detailed(&retry_text) {
        // Shared 1-retry budget: never fire a third call for quote repair after `parse_retry`.
        let unanchored_quote = corpus
            .filter(|c| !c.is_empty())
            .is_some_and(|c| !verify_anchored_quotes(&parsed2, c));
        return Ok(RefereeInvokeResult::Parsed {
            verdict: parsed2.verdict,
            notes: parsed2.notes,
            unanchored_quote,
            invocation: inv,
        });
    }
    inv.policy_flags.push("parse_retry_failed".into());
    let raw_text = inv.text.clone();
    Ok(RefereeInvokeResult::ParseFailed {
        raw_text,
        invocation: inv,
    })
}

fn is_empty_finding_field(lines: &[String]) -> bool {
    let joined = lines
        .iter()
        .map(|s| {
            s.trim()
                .trim_start_matches('-')
                .trim_start_matches('*')
                .trim()
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let norm = joined
        .trim()
        .trim_matches(|c: char| matches!(c, '`' | '*' | '_' | '.' | ',' | ';'))
        .to_ascii_lowercase();
    norm.is_empty()
        || matches!(
            norm.as_str(),
            "none" | "n/a" | "na" | "nil" | "null" | "[]" | "0" | "no" | "none found"
        )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubcheckStatus {
    Pass,
    Fail,
    Abstain,
    Na,
}

impl SubcheckStatus {
    fn parse(raw: &str) -> Option<Self> {
        let token = raw
            .split_whitespace()
            .next()
            .unwrap_or("")
            .trim_matches(|c: char| {
                matches!(c, '*' | '`' | '_' | '[' | ']' | ':' | '.' | ',' | ';')
            });
        match token.to_ascii_uppercase().as_str() {
            "PASS" | "OK" => Some(Self::Pass),
            "FAIL" | "FAILED" => Some(Self::Fail),
            "ABSTAIN" | "UNVERIFIABLE" | "ABSTAINED" => Some(Self::Abstain),
            "N/A" | "NA" | "NONE" => Some(Self::Na),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Abstain => "ABSTAIN",
            Self::Na => "N/A",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ParsedRefereeOutput {
    pub verdict: RefereeVerdict,
    pub notes: String,
    pub critical_lines: Vec<String>,
    pub gap_lines: Vec<String>,
}

/// Parse a fenced `autocrank-verdict` block (or plain `VERDICT: PASS|GAP|FAIL|ABSTAIN` line) from LLM/HITL output.
/// Deterministically enforces verdict consistency: non-empty `CRITICAL_ERRORS` forces `FAIL`,
/// non-empty `GAPS` or any `FAIL` sub-check demotes `PASS`/`ABSTAIN` to `GAP`, any `ABSTAIN`
/// sub-check demotes `PASS` to `ABSTAIN`, and `VERDICT: ABSTAIN` requires a concrete `ABSTAIN_REASON:`.
pub fn parse_referee_output(text: &str) -> Result<(RefereeVerdict, String)> {
    let parsed = parse_referee_output_detailed(text)?;
    Ok((parsed.verdict, parsed.notes))
}

pub fn parse_referee_output_detailed(text: &str) -> Result<ParsedRefereeOutput> {
    let block = if let Some(start) = text.find("```autocrank-verdict") {
        let after = &text[start + "```autocrank-verdict".len()..];
        if let Some(end) = after.find("```") {
            after[..end].trim()
        } else {
            after.trim()
        }
    } else {
        text
    };

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Field {
        None,
        CriticalErrors,
        Gaps,
        AbstainReason,
        UnusedHypotheses,
        Summary,
    }

    let mut verdict = None;
    let mut proof_audit: Option<SubcheckStatus> = None;
    let mut check_audit: Option<SubcheckStatus> = None;
    let mut excerpt_coverage: Option<SubcheckStatus> = None;
    let mut critical_lines = Vec::new();
    let mut gap_lines = Vec::new();
    let mut abstain_lines = Vec::new();
    let mut unused_lines = Vec::new();
    let mut summary_lines = Vec::new();
    let mut active = Field::None;

    for line in block.lines() {
        let trimmed = line.trim();
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("VERDICT:") {
            let rest = &trimmed["VERDICT:".len()..];
            let token = rest
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches(|c: char| matches!(c, '*' | '`' | '_' | '[' | ']' | ':' | '.' | ','));
            verdict = RefereeVerdict::parse(token);
            active = Field::None;
        } else if upper.starts_with("PROOF_AUDIT:") || upper.starts_with("PROOF AUDIT:") {
            let rest = trimmed.split_once(':').map_or("", |(_, r)| r).trim();
            proof_audit = SubcheckStatus::parse(rest);
            active = Field::None;
        } else if upper.starts_with("CHECK_AUDIT:") || upper.starts_with("CHECK AUDIT:") {
            let rest = trimmed.split_once(':').map_or("", |(_, r)| r).trim();
            check_audit = SubcheckStatus::parse(rest);
            active = Field::None;
        } else if upper.starts_with("EXCERPT_COVERAGE:") || upper.starts_with("EXCERPT COVERAGE:") {
            let rest = trimmed.split_once(':').map_or("", |(_, r)| r).trim();
            excerpt_coverage = SubcheckStatus::parse(rest);
            active = Field::None;
        } else if upper.starts_with("CRITICAL_ERRORS:") || upper.starts_with("CRITICAL ERRORS:") {
            let rest = trimmed.split_once(':').map_or("", |(_, r)| r).trim();
            active = Field::CriticalErrors;
            if !rest.is_empty() {
                critical_lines.push(rest.to_string());
            }
        } else if upper.starts_with("GAPS:") {
            let rest = trimmed["GAPS:".len()..].trim();
            active = Field::Gaps;
            if !rest.is_empty() {
                gap_lines.push(rest.to_string());
            }
        } else if upper.starts_with("ABSTAIN_REASON:") || upper.starts_with("ABSTAIN REASON:") {
            let rest = trimmed.split_once(':').map_or("", |(_, r)| r).trim();
            active = Field::AbstainReason;
            if !rest.is_empty() {
                abstain_lines.push(rest.to_string());
            }
        } else if upper.starts_with("UNUSED_HYPOTHESES:") || upper.starts_with("UNUSED HYPOTHESES:")
        {
            let rest = trimmed.split_once(':').map_or("", |(_, r)| r).trim();
            active = Field::UnusedHypotheses;
            if !rest.is_empty() {
                unused_lines.push(rest.to_string());
            }
        } else if upper.starts_with("SUMMARY:") {
            let rest = trimmed["SUMMARY:".len()..].trim();
            active = Field::Summary;
            if !rest.is_empty() {
                summary_lines.push(rest.to_string());
            }
        } else {
            match active {
                Field::CriticalErrors => critical_lines.push(line.to_string()),
                Field::Gaps => gap_lines.push(line.to_string()),
                Field::AbstainReason => abstain_lines.push(line.to_string()),
                Field::UnusedHypotheses => unused_lines.push(line.to_string()),
                Field::Summary => summary_lines.push(line.to_string()),
                Field::None => {}
            }
        }
    }

    let mut verdict = verdict.ok_or_else(|| {
        anyhow!("could not parse `VERDICT: PASS | GAP | FAIL | ABSTAIN` from referee output")
    })?;

    let has_critical = !is_empty_finding_field(&critical_lines);
    let has_gaps = !is_empty_finding_field(&gap_lines);
    let mut has_abstain_reason = !is_empty_finding_field(&abstain_lines);
    let has_unused = !is_empty_finding_field(&unused_lines);

    let mut failed_subchecks = Vec::new();
    let mut abstained_subchecks = Vec::new();
    for (name, st_opt) in [
        ("PROOF_AUDIT", proof_audit),
        ("CHECK_AUDIT", check_audit),
        ("EXCERPT_COVERAGE", excerpt_coverage),
    ] {
        match st_opt {
            Some(SubcheckStatus::Fail) => failed_subchecks.push(name),
            Some(SubcheckStatus::Abstain) => abstained_subchecks.push(name),
            _ => {}
        }
    }

    let mut guard_note: Option<String> = None;
    if has_critical && verdict != RefereeVerdict::Fail {
        guard_note = Some(format!(
            "[autocrank guard: demoted {verdict} -> FAIL because CRITICAL_ERRORS is non-empty]"
        ));
        verdict = RefereeVerdict::Fail;
    } else if (has_gaps || !failed_subchecks.is_empty())
        && matches!(verdict, RefereeVerdict::Pass | RefereeVerdict::Abstain)
    {
        let prior_v = verdict;
        guard_note = Some(match (has_gaps, failed_subchecks.is_empty()) {
            (true, true) => {
                format!("[autocrank guard: demoted {prior_v} -> GAP because GAPS is non-empty]")
            }
            (false, false) => format!(
                "[autocrank guard: demoted {prior_v} -> GAP because sub-check(s) failed: {}]",
                failed_subchecks.join(", ")
            ),
            (true, false) => format!(
                "[autocrank guard: demoted {prior_v} -> GAP because GAPS is non-empty and sub-check(s) failed: {}]",
                failed_subchecks.join(", ")
            ),
            (false, true) => unreachable!(),
        });
        verdict = RefereeVerdict::Gap;
    } else if !abstained_subchecks.is_empty() && verdict == RefereeVerdict::Pass {
        guard_note = Some(format!(
            "[autocrank guard: demoted PASS -> ABSTAIN because sub-check(s) abstained: {}]",
            abstained_subchecks.join(", ")
        ));
        if !has_abstain_reason {
            abstain_lines.push(format!(
                "Sub-check(s) marked ABSTAIN: {}",
                abstained_subchecks.join(", ")
            ));
            has_abstain_reason = true;
        }
        verdict = RefereeVerdict::Abstain;
    }

    if verdict == RefereeVerdict::Abstain && !has_abstain_reason {
        bail!("`VERDICT: ABSTAIN` requires a concrete non-empty `ABSTAIN_REASON:`");
    }

    let mut parts = Vec::new();
    if let Some(g) = guard_note {
        parts.push(g);
    }
    if !failed_subchecks.is_empty() || !abstained_subchecks.is_empty() {
        let mut sc = Vec::new();
        if let Some(s) = proof_audit {
            sc.push(format!("PROOF_AUDIT={}", s.label()));
        }
        if let Some(s) = check_audit {
            sc.push(format!("CHECK_AUDIT={}", s.label()));
        }
        if let Some(s) = excerpt_coverage {
            sc.push(format!("EXCERPT_COVERAGE={}", s.label()));
        }
        parts.push(format!("Sub-checks: {}", sc.join(", ")));
    }
    if !summary_lines.is_empty() {
        parts.push(summary_lines.join("\n").trim().to_string());
    }
    if has_critical {
        parts.push(format!(
            "Critical errors: {}",
            critical_lines.join("\n").trim()
        ));
    }
    if has_gaps {
        parts.push(format!("Gaps: {}", gap_lines.join("\n").trim()));
    }
    if has_abstain_reason {
        parts.push(format!(
            "Abstain reason: {}",
            abstain_lines.join("\n").trim()
        ));
    }
    if has_unused {
        parts.push(format!(
            "Unused hypotheses: {}",
            unused_lines.join("\n").trim()
        ));
    }

    let notes = if parts.is_empty() {
        text.trim().to_string()
    } else {
        parts.join("\n")
    };
    Ok(ParsedRefereeOutput {
        verdict,
        notes,
        critical_lines,
        gap_lines,
    })
}

fn match_anchor_tag(rest: &str) -> Option<(&'static str, usize)> {
    const TAGS: &[&str] = &["DIFF", "CONV", "DEP", "CHK", "EX", "PF", "S", "P"];
    for &tag in TAGS {
        if rest.len() > tag.len()
            && rest.is_char_boundary(tag.len())
            && rest[..tag.len()].eq_ignore_ascii_case(tag)
            && rest.as_bytes()[tag.len()] == b':'
        {
            return Some((tag, tag.len()));
        }
    }
    None
}

fn parse_ascii_usize_prefix(s: &str) -> Option<(usize, usize)> {
    let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 {
        return None;
    }
    let val = s[..digits].parse::<usize>().ok()?;
    Some((val, digits))
}

fn extract_anchors(text: &str) -> Vec<(usize, usize, &'static str, usize, usize)> {
    let mut out = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < text.len() {
        if !text.is_char_boundary(i) {
            i += 1;
            continue;
        }
        let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if prev_ok && let Some((tag, tlen)) = match_anchor_tag(&text[i..]) {
            let after_colon = i + tlen + 1;
            if let Some((start_ln, d1)) = parse_ascii_usize_prefix(&text[after_colon..]) {
                let mut end_idx = after_colon + d1;
                let mut end_ln = start_ln;
                let rem = &text[end_idx..];
                let range_rest = rem.strip_prefix('-').map(|r| (1usize, r)).or_else(|| {
                    rem.strip_prefix('\u{2013}')
                        .map(|r| ('\u{2013}'.len_utf8(), r))
                });
                if let Some((dash_len, after_dash)) = range_rest
                    && let Some((ln2, d2)) = parse_ascii_usize_prefix(after_dash)
                {
                    end_ln = ln2;
                    end_idx += dash_len + d2;
                }
                let next_ok = end_idx >= text.len() || !bytes[end_idx].is_ascii_alphanumeric();
                if next_ok && start_ln >= 1 && end_ln >= start_ln {
                    out.push((i, end_idx, tag, start_ln, end_ln));
                    i = end_idx;
                    continue;
                }
            }
        }
        i += text[i..].chars().next().map_or(1, char::len_utf8);
    }
    out
}

fn is_pure_anchor_token(s: &str) -> bool {
    let inner = s
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .trim();
    let anchors = extract_anchors(inner);
    anchors.len() == 1 && anchors[0].0 == 0 && anchors[0].1 == inner.len()
}

fn extract_quoted_snippets(text: &str) -> Vec<(usize, usize, String)> {
    let mut out = Vec::new();
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut idx = 0;
    while idx < chars.len() {
        let (start_byte, ch) = chars[idx];
        let close = match ch {
            '"' => Some('"'),
            '\u{201c}' => Some('\u{201d}'),
            '`' => Some('`'),
            '\'' => {
                let prev_alnum = idx > 0 && chars[idx - 1].1.is_ascii_alphanumeric();
                if prev_alnum { None } else { Some('\'') }
            }
            _ => None,
        };
        let Some(end_ch) = close else {
            idx += 1;
            continue;
        };
        let mut j = idx + 1;
        let mut buf = String::new();
        let mut found_end = None;
        while j < chars.len() {
            let (b_pos, c) = chars[j];
            if ch == '"' && c == '\\' && j + 1 < chars.len() && chars[j + 1].1 == '"' {
                buf.push('"');
                j += 2;
                continue;
            }
            if c == '\n' {
                break;
            }
            if c == end_ch {
                if ch == '\'' {
                    let next_alnum = j + 1 < chars.len() && chars[j + 1].1.is_ascii_alphanumeric();
                    if next_alnum {
                        buf.push(c);
                        j += 1;
                        continue;
                    }
                }
                found_end = Some((b_pos + c.len_utf8(), j));
                break;
            }
            buf.push(c);
            j += 1;
        }
        if let Some((end_byte, end_j)) = found_end {
            let trimmed = buf.trim();
            let min_raw_ok = if ch == '\'' {
                trimmed.chars().count() >= 6
            } else {
                !trimmed.is_empty()
            };
            if min_raw_ok && !(ch == '`' && is_pure_anchor_token(trimmed)) {
                out.push((start_byte, end_byte, trimmed.to_string()));
            }
            idx = end_j + 1;
        } else {
            idx += 1;
        }
    }
    out
}

fn normalize_quote_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_ws = true;
    for c in s.chars() {
        let mapped = match c {
            '\u{201c}' | '\u{201d}' => '"',
            '\u{2018}' | '\u{2019}' => '\'',
            _ => c,
        };
        if mapped.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(mapped);
            prev_ws = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

fn strip_line_marker(line: &str) -> &str {
    let t = line.trim_start();
    if let Some(rest) = t.strip_prefix('>') {
        rest.trim_start()
    } else if let Some(rest) = t.strip_prefix('+').or_else(|| t.strip_prefix('-')) {
        rest.trim_start()
    } else {
        t
    }
}

fn ordered_segments_match(haystack: &str, segs: &[String]) -> bool {
    let mut pos = 0usize;
    for seg in segs {
        if let Some(rel) = haystack[pos..].find(seg.as_str()) {
            pos += rel + seg.len();
        } else {
            return false;
        }
    }
    true
}

fn quote_matches_anchor(
    corpus: &AuditCorpus,
    tag: &'static str,
    start_ln: usize,
    end_ln: usize,
    raw_quote: &str,
) -> bool {
    let Some(lines) = corpus.sections.get(tag) else {
        return false;
    };
    if start_ln == 0 || start_ln > lines.len() || end_ln < start_ln {
        return false;
    }
    let clamped_end = end_ln.min(lines.len());
    let min_cited_len = lines[start_ln - 1..clamped_end]
        .iter()
        .filter_map(|l| {
            let n = normalize_quote_text(strip_line_marker(l)).chars().count();
            (n > 0).then_some(n)
        })
        .min()
        .unwrap_or(10);

    let normalized_full = normalize_quote_text(raw_quote);
    let segs: Vec<String> = normalized_full
        .split('\u{2026}')
        .flat_map(|part| part.split("..."))
        .map(normalize_quote_text)
        .filter(|s| !s.is_empty())
        .collect();
    if segs.is_empty() {
        return false;
    }
    let total_chars: usize = segs.iter().map(|s| s.chars().count()).sum();
    let required_chars = if min_cited_len >= 4 {
        min_cited_len.clamp(4, 10)
    } else {
        min_cited_len
    };
    if required_chars == 0 || total_chars < required_chars {
        return false;
    }

    let lo = start_ln.saturating_sub(2).max(1);
    let hi = clamped_end.saturating_add(2).min(lines.len());
    let window_raw = normalize_quote_text(&lines[lo - 1..hi].join(" "));
    if ordered_segments_match(&window_raw, &segs) {
        return true;
    }
    let window_stripped = normalize_quote_text(
        &lines[lo - 1..hi]
            .iter()
            .map(|l| strip_line_marker(l))
            .collect::<Vec<_>>()
            .join(" "),
    );
    if ordered_segments_match(&window_stripped, &segs) {
        return true;
    }
    let stripped_segs: Vec<String> = segs
        .iter()
        .map(|s| normalize_quote_text(strip_line_marker(s)))
        .filter(|s| !s.is_empty())
        .collect();
    let stripped_chars: usize = stripped_segs.iter().map(|s| s.chars().count()).sum();
    stripped_chars >= required_chars && ordered_segments_match(&window_stripped, &stripped_segs)
}

fn section_has_verified_anchor(corpus: &AuditCorpus, lines: &[String]) -> bool {
    let text = lines.join("\n");
    let anchors = extract_anchors(&text);
    if anchors.is_empty() {
        return false;
    }
    let quotes = extract_quoted_snippets(&text);
    if quotes.is_empty() {
        return false;
    }
    for (a_start, a_end, tag, start_ln, end_ln) in anchors {
        for (q_start, q_end, snippet) in &quotes {
            let dist = if *q_start >= a_end {
                q_start - a_end
            } else if a_start >= *q_end {
                a_start - q_end
            } else {
                0
            };
            if dist <= 500 && quote_matches_anchor(corpus, tag, start_ln, end_ln, snippet) {
                return true;
            }
        }
    }
    false
}

/// Verify that `GAP`/`FAIL` verdicts with textual findings ground each non-empty finding section
/// (`CRITICAL_ERRORS`, `GAPS`) in at least one valid `[SECTION:LINE]` anchor + verbatim quote
/// from `corpus`. Skips `PASS`, `ABSTAIN`, empty corpora, and pure sub-check status demotions
/// where both `CRITICAL_ERRORS` and `GAPS` are empty.
pub fn verify_anchored_quotes(parsed: &ParsedRefereeOutput, corpus: &AuditCorpus) -> bool {
    if corpus.is_empty() || !matches!(parsed.verdict, RefereeVerdict::Gap | RefereeVerdict::Fail) {
        return true;
    }
    let has_critical = !is_empty_finding_field(&parsed.critical_lines);
    let has_gaps = !is_empty_finding_field(&parsed.gap_lines);
    if !has_critical && !has_gaps {
        return true;
    }
    if has_critical && !section_has_verified_anchor(corpus, &parsed.critical_lines) {
        return false;
    }
    if has_gaps && !section_has_verified_anchor(corpus, &parsed.gap_lines) {
        return false;
    }
    true
}

/// Immutable snapshot of the card revision audited by a single blind referee pass.
#[derive(Debug, Clone)]
pub struct RefereeTargetSnapshot {
    pub thread: String,
    pub claim: String,
    pub claim_hash: String,
    pub short_hash: String,
    pub statement_hash: String,
    pub legacy_merkle_hash: Option<String>,
    pub check_file_hashes: BTreeMap<String, String>,
    /// `HEAD` SHA when the card and its math-relevant cone had zero uncommitted changes at snapshot time.
    pub git_sha: Option<String>,
}

/// Summary returned after persisting a referee verdict into `.evidence/`.
#[derive(Debug, Clone)]
pub struct RecordedRefereeSummary {
    pub verdict: RefereeVerdict,
    pub governing_verdict: RefereeVerdict,
    pub pass_count: usize,
    pub claim_hash: String,
    pub short_hash: String,
    pub changed_during_run: bool,
    /// `true` when the card changed mid-run AND already has referee receipt(s) recorded on the
    /// newer revision, so `.evidence/` was left untouched to avoid clobbering newer verdicts.
    pub skipped_clobber: bool,
}

/// Ready-to-run blind referee pass after pre-checks passed and the stripped prompt was built.
#[derive(Debug, Clone)]
pub struct PreparedRefereePass {
    pub snapshot: RefereeTargetSnapshot,
    pub precheck: PrecheckReport,
    pub prompt: String,
    pub corpus: AuditCorpus,
}

/// Stage-1 result of preparing a blind referee pass.
#[derive(Debug)]
pub enum RefereePrep {
    BlockedByPrecheck {
        snapshot: RefereeTargetSnapshot,
        precheck: PrecheckReport,
        notes: String,
        recorded: RecordedRefereeSummary,
    },
    Ready(PreparedRefereePass),
}

/// Execution parameters for stage 2 of a blind referee pass.
pub struct RefereeExecOptions<'a> {
    /// Workspace root where the card lives and where `.evidence/` is updated (`wt_dir` in `cook`).
    pub ws_root: &'a Path,
    /// Repository root where `.ledger/runs/` telemetry is persisted (main repo root in `cook`).
    pub ledger_root: &'a Path,
    pub driver_name: &'a str,
    pub driver: &'a DriverConfig,
    pub model: Option<String>,
    pub effort: EffortLevel,
    pub step_timeout: Option<Duration>,
    pub log_tx: Option<&'a broadcast::Sender<String>>,
    pub cancel_rx: Option<watch::Receiver<bool>>,
    /// Optional lock acquired only around workspace reload + `.evidence/` persistence (never held
    /// while the referee model call runs).
    pub evidence_lock: Option<&'a tokio::sync::Mutex<()>>,
}

/// Completed stage-2 blind referee audit persisted to `.evidence/` and `.ledger/runs/`.
#[derive(Debug)]
pub struct RefereePassOutcome {
    pub verdict: RefereeVerdict,
    pub governing_verdict: RefereeVerdict,
    pub pass_count: usize,
    pub notes: String,
    pub invocation: DriverInvocation,
    pub snapshot: RefereeTargetSnapshot,
    pub changed_during_run: bool,
    pub skipped_clobber: bool,
}

/// Result of executing a prepared blind referee pass.
#[derive(Debug)]
pub enum RefereeExecResult {
    Completed(Box<RefereePassOutcome>),
    Cancelled,
}

fn snapshot_target(
    ws: &Workspace,
    thread: &str,
    claim: &str,
) -> Result<(RefereeTargetSnapshot, PrecheckReport)> {
    let td = ws
        .threads
        .get(thread)
        .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
    let Some(doc) = td.claims.get(claim) else {
        bail!("unknown card `{thread}/{claim}`");
    };
    let ws_eval = evaluate_workspace(ws);
    let eval = &ws_eval.threads[thread];
    let st = eval
        .states
        .get(claim)
        .ok_or_else(|| anyhow!("missing evaluation for `{thread}/{claim}`"))?;
    let precheck = run_referee_prechecks(ws, td, eval, claim);
    let statement_hash =
        crate::merkle::compute_card_statement_hash(doc.frontmatter.kind, &doc.statement_section);
    let git_sha = crate::workspace::git_head_if_card_cone_clean(ws, thread, claim);
    let snapshot = RefereeTargetSnapshot {
        thread: thread.to_string(),
        claim: claim.to_string(),
        claim_hash: st.merkle_hash.clone(),
        short_hash: st.short_hash.clone(),
        statement_hash,
        legacy_merkle_hash: st.legacy_merkle_hash.clone(),
        check_file_hashes: current_check_file_hashes(td, doc),
        git_sha,
    };
    Ok((snapshot, precheck))
}

async fn persist_referee_record(
    ws_root: &Path,
    snapshot: &RefereeTargetSnapshot,
    record: RefereeRecord,
    evidence_lock: Option<&tokio::sync::Mutex<()>>,
    detect_mid_run_change: bool,
) -> Result<RecordedRefereeSummary> {
    let _guard = match evidence_lock {
        Some(lock) => Some(lock.lock().await),
        None => None,
    };
    let ws_now = Workspace::load(ws_root)?;
    let td = ws_now.threads.get(&snapshot.thread).ok_or_else(|| {
        anyhow!(
            "thread `{}` disappeared before saving referee receipt",
            snapshot.thread
        )
    })?;
    if !td.claims.contains_key(&snapshot.claim) {
        bail!(
            "card `{}/{}` disappeared before saving referee receipt",
            snapshot.thread,
            snapshot.claim
        );
    }
    let ws_eval_now = if detect_mid_run_change {
        Some(evaluate_workspace(&ws_now))
    } else {
        None
    };
    let st_now = ws_eval_now
        .as_ref()
        .and_then(|e| e.card(&snapshot.thread, &snapshot.claim));
    let changed_during_run = st_now.is_some_and(|st| st.merkle_hash != snapshot.claim_hash);
    let verdict = record.verdict;
    let mut ev = td
        .evidence
        .get(&snapshot.claim)
        .cloned()
        .unwrap_or_default();
    let has_newer_receipt = changed_during_run
        && st_now.is_some_and(|st| {
            ev.all_referee_passes()
                .iter()
                .any(|r| st.matches_receipt_hash(&r.claim_hash))
        });
    if has_newer_receipt {
        if !record.is_precheck() {
            ev.append_referee_history(
                &record,
                Some(snapshot.statement_hash.clone()),
                snapshot.git_sha.clone(),
            );
            ws_now.save_evidence(&snapshot.thread, &snapshot.claim, &ev)?;
        }
        let governing_verdict = ev.referee.as_ref().map(|r| r.verdict).unwrap_or(verdict);
        let pass_count = ev.all_referee_passes().len();
        return Ok(RecordedRefereeSummary {
            verdict,
            governing_verdict,
            pass_count,
            claim_hash: snapshot.claim_hash.clone(),
            short_hash: snapshot.short_hash.clone(),
            changed_during_run: true,
            skipped_clobber: true,
        });
    }
    ev.record_referee_pass_with_context(
        record,
        snapshot.legacy_merkle_hash.as_deref(),
        Some(snapshot.statement_hash.clone()),
        snapshot.git_sha.clone(),
    );
    ws_now.save_evidence(&snapshot.thread, &snapshot.claim, &ev)?;
    let governing_verdict = ev.referee.as_ref().map(|r| r.verdict).unwrap_or(verdict);
    let pass_count = ev.all_referee_passes().len();
    Ok(RecordedRefereeSummary {
        verdict,
        governing_verdict,
        pass_count,
        claim_hash: snapshot.claim_hash.clone(),
        short_hash: snapshot.short_hash.clone(),
        changed_during_run,
        skipped_clobber: false,
    })
}

/// Record a manual or external referee verdict against the card's current Merkle hash.
pub fn record_manual_referee_pass(
    ws: &Workspace,
    thread: &str,
    claim: &str,
    verdict: RefereeVerdict,
    reviewer: String,
    notes: String,
) -> Result<RecordedRefereeSummary> {
    let (snapshot, _) = snapshot_target(ws, thread, claim)?;
    let td = &ws.threads[thread];
    let mut ev = td.evidence.get(claim).cloned().unwrap_or_default();
    ev.record_referee_pass_with_context(
        RefereeRecord {
            verdict,
            claim_hash: snapshot.claim_hash.clone(),
            reviewer,
            driver: None,
            model: None,
            model_family: None,
            effort: None,
            notes,
            recorded_at: Utc::now(),
            check_file_hashes: snapshot.check_file_hashes,
            unanchored_quote: false,
        },
        snapshot.legacy_merkle_hash.as_deref(),
        Some(snapshot.statement_hash),
        snapshot.git_sha,
    );
    ws.save_evidence(thread, claim, &ev)?;
    let governing_verdict = ev.referee.as_ref().map(|r| r.verdict).unwrap_or(verdict);
    let pass_count = ev.all_referee_passes().len();
    Ok(RecordedRefereeSummary {
        verdict,
        governing_verdict,
        pass_count,
        claim_hash: snapshot.claim_hash,
        short_hash: snapshot.short_hash,
        changed_during_run: false,
        skipped_clobber: false,
    })
}

/// Stage 1 of a unified blind referee run: snapshot the audited card revision, run deterministic
/// pre-checks (persisting a deterministic `GAP` receipt if blocked), and compose the stripped
/// blind referee prompt when clear.
pub async fn prepare_referee_pass(
    ws: &Workspace,
    thread: &str,
    claim: &str,
    skip_prechecks: bool,
    evidence_lock: Option<&tokio::sync::Mutex<()>>,
) -> Result<RefereePrep> {
    prepare_referee_pass_with_diff_base(ws, thread, claim, skip_prechecks, evidence_lock, None)
        .await
}

pub async fn prepare_referee_pass_with_diff_base(
    ws: &Workspace,
    thread: &str,
    claim: &str,
    skip_prechecks: bool,
    evidence_lock: Option<&tokio::sync::Mutex<()>>,
    explicit_check_diff_base: Option<&str>,
) -> Result<RefereePrep> {
    let (snapshot, precheck) = snapshot_target(ws, thread, claim)?;
    if !skip_prechecks && precheck.has_blockers() {
        let notes = precheck.format_blocker_notes();
        let rec = RefereeRecord {
            verdict: RefereeVerdict::Gap,
            claim_hash: snapshot.claim_hash.clone(),
            reviewer: "precheck:deterministic".into(),
            driver: None,
            model: None,
            model_family: None,
            effort: None,
            notes: notes.clone(),
            recorded_at: Utc::now(),
            check_file_hashes: snapshot.check_file_hashes.clone(),
            unanchored_quote: false,
        };
        let recorded =
            persist_referee_record(&ws.root, &snapshot, rec, evidence_lock, false).await?;
        return Ok(RefereePrep::BlockedByPrecheck {
            snapshot,
            precheck,
            notes,
            recorded,
        });
    }
    let (prompt, corpus) = compose_referee_packet(ws, thread, claim, explicit_check_diff_base)?;
    Ok(RefereePrep::Ready(PreparedRefereePass {
        snapshot,
        precheck,
        prompt,
        corpus,
    }))
}

/// Stage 2 of a unified blind referee run: invoke the locked-down blind referee driver (with 1-shot
/// formatting-repair retry, optional streaming, optional cancellation, and optional timeout),
/// write local `.ledger/runs/` telemetry to `ledger_root`, reload the workspace under optional
/// `evidence_lock`, and persist the Merkle-bound verdict receipt against the audited hash.
pub async fn execute_prepared_referee_pass(
    prepared: &PreparedRefereePass,
    opts: &RefereeExecOptions<'_>,
) -> Result<RefereeExecResult> {
    let invoke_opts = InvokeOptions {
        role: DriverRole::Referee,
        model: opts.model.clone(),
        effort: Some(opts.effort),
        no_session_persistence: true,
        cook_worker: true,
        system_prompt: None,
    };
    let invoke_res = invoke_referee_with_retry_streaming(
        opts.driver,
        &prepared.prompt,
        opts.ws_root,
        &invoke_opts,
        Some(&prepared.corpus),
        opts.step_timeout,
        opts.log_tx,
        opts.cancel_rx.clone(),
    )
    .await;
    let (verdict, notes, unanchored_quote, inv) = match invoke_res {
        Ok(RefereeInvokeResult::Parsed {
            verdict,
            notes,
            unanchored_quote,
            invocation,
        }) => (verdict, notes, unanchored_quote, invocation),
        Ok(RefereeInvokeResult::ParseFailed {
            raw_text,
            invocation,
        }) => {
            let ledger_entry = crate::ledger::build_ledger_entry(
                "referee",
                "referee",
                &prepared.snapshot.thread,
                Some(&prepared.snapshot.claim),
                Some(&prepared.snapshot.claim_hash),
                Some(&prepared.snapshot.claim_hash),
                opts.driver_name,
                Some(opts.effort.as_str()),
                "parse_error",
                &invocation,
            );
            crate::ledger::record_run_ledger_best_effort(opts.ledger_root, &ledger_entry);
            let preview: String = raw_text.trim().chars().take(240).collect();
            bail!(
                "blind referee output omitted parseable `VERDICT: PASS | GAP | FAIL | ABSTAIN` after formatting retry (token usage logged; `.evidence/` unchanged): {preview}"
            );
        }
        Err(_) if opts.cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) => {
            return Ok(RefereeExecResult::Cancelled);
        }
        Err(e) => return Err(e),
    };

    let outcome_str = verdict.to_string();
    let ledger_entry = crate::ledger::build_ledger_entry(
        "referee",
        "referee",
        &prepared.snapshot.thread,
        Some(&prepared.snapshot.claim),
        Some(&prepared.snapshot.claim_hash),
        Some(&prepared.snapshot.claim_hash),
        opts.driver_name,
        Some(opts.effort.as_str()),
        &outcome_str,
        &inv,
    );
    crate::ledger::record_run_ledger_best_effort(opts.ledger_root, &ledger_entry);

    let resolved_model = inv.model.clone().or_else(|| opts.model.clone());
    let resolved_family = infer_model_family(resolved_model.as_deref(), Some(opts.driver));
    let rec = RefereeRecord {
        verdict,
        claim_hash: prepared.snapshot.claim_hash.clone(),
        reviewer: format!("driver:{}", opts.driver_name),
        driver: Some(opts.driver_name.to_string()),
        model: resolved_model,
        model_family: resolved_family,
        effort: Some(opts.effort.as_str().to_string()),
        notes: notes.clone(),
        recorded_at: Utc::now(),
        check_file_hashes: prepared.snapshot.check_file_hashes.clone(),
        unanchored_quote,
    };
    let recorded = persist_referee_record(
        opts.ws_root,
        &prepared.snapshot,
        rec,
        opts.evidence_lock,
        true,
    )
    .await?;

    Ok(RefereeExecResult::Completed(Box::new(RefereePassOutcome {
        verdict: recorded.verdict,
        governing_verdict: recorded.governing_verdict,
        pass_count: recorded.pass_count,
        notes,
        invocation: inv,
        snapshot: prepared.snapshot.clone(),
        changed_during_run: recorded.changed_during_run,
        skipped_clobber: recorded.skipped_clobber,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{add_route, create_card, init_workspace};
    use tempfile::tempdir;

    #[test]
    fn parses_fenced_referee_verdict() {
        let raw = "Detailed analysis...\n```autocrank-verdict\nVERDICT: GAP\nSUMMARY: Missing continuity step at q=1.\nCheck Lemma 11.10.\n```\n";
        let (v, notes) = parse_referee_output(raw).unwrap();
        assert_eq!(v, RefereeVerdict::Gap);
        assert!(notes.contains("Missing continuity step"));
        assert!(notes.contains("Lemma 11.10"));

        // Case-insensitive & markdown-bold verdict parsing
        let formatted = "Verdict: **PASS**\nSummary: Clean proof.";
        let (v2, n2) = parse_referee_output(formatted).unwrap();
        assert_eq!(v2, RefereeVerdict::Pass);
        assert_eq!(n2, "Clean proof.");
    }

    #[test]
    fn enforces_verdict_consistency_against_errors_and_gaps() {
        // PASS with critical error -> demoted to FAIL
        let bad_pass_crit = "```autocrank-verdict\nVERDICT: PASS\nCRITICAL_ERRORS: Division by zero when p = 2.\nGAPS: none\nUNUSED_HYPOTHESES: none\nSUMMARY: Looks mostly fine.\n```";
        let (v1, n1) = parse_referee_output(bad_pass_crit).unwrap();
        assert_eq!(v1, RefereeVerdict::Fail);
        assert!(n1.contains("demoted PASS -> FAIL"));
        assert!(n1.contains("Division by zero"));

        // PASS with gap -> demoted to GAP
        let bad_pass_gap = "```autocrank-verdict\nVERDICT: PASS\nCRITICAL_ERRORS: none\nGAPS: Convergence of tail not justified.\nSUMMARY: Almost complete.\n```";
        let (v2, n2) = parse_referee_output(bad_pass_gap).unwrap();
        assert_eq!(v2, RefereeVerdict::Gap);
        assert!(n2.contains("demoted PASS -> GAP"));
        assert!(n2.contains("Convergence of tail"));

        // GAP with critical error -> upgraded to FAIL
        let gap_with_crit = "```autocrank-verdict\nVERDICT: GAP\nCRITICAL_ERRORS: Counterexample at n = 3.\nGAPS: none\nSUMMARY: Broken.\n```";
        let (v3, n3) = parse_referee_output(gap_with_crit).unwrap();
        assert_eq!(v3, RefereeVerdict::Fail);
        assert!(n3.contains("demoted GAP -> FAIL"));

        // Clean PASS with explicit `none` fields stays PASS
        let clean = "```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: N/A\nEXCERPT_COVERAGE: PASS\nCRITICAL_ERRORS: none\nGAPS: None.\nUNUSED_HYPOTHESES: none\nSUMMARY: All steps verified.\n```";
        let (v4, n4) = parse_referee_output(clean).unwrap();
        assert_eq!(v4, RefereeVerdict::Pass);
        assert_eq!(n4, "All steps verified.");

        // PASS with CHECK_AUDIT: FAIL -> demoted to GAP
        let taut_check = "```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: FAIL\nEXCERPT_COVERAGE: N/A\nCRITICAL_ERRORS: none\nGAPS: none\nUNUSED_HYPOTHESES: none\nSUMMARY: Proof ok, script is tautological.\n```";
        let (v5, n5) = parse_referee_output(taut_check).unwrap();
        assert_eq!(v5, RefereeVerdict::Gap);
        assert!(n5.contains("demoted PASS -> GAP"));
        assert!(n5.contains("CHECK_AUDIT"));

        // PASS with EXCERPT_COVERAGE: FAIL -> demoted to GAP
        let unverified_ex = "```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: PASS\nEXCERPT_COVERAGE: **FAIL**\nCRITICAL_ERRORS: none\nGAPS: none\nSUMMARY: Excerpt still draft.\n```";
        let (v6, n6) = parse_referee_output(unverified_ex).unwrap();
        assert_eq!(v6, RefereeVerdict::Gap);
        assert!(n6.contains("demoted PASS -> GAP"));
        assert!(n6.contains("EXCERPT_COVERAGE"));

        // PASS with PROOF_AUDIT: FAIL -> demoted to GAP
        let bad_proof = "```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: FAIL\nCHECK_AUDIT: N/A\nEXCERPT_COVERAGE: N/A\nCRITICAL_ERRORS: none\nGAPS: none\nSUMMARY: Missing justification.\n```";
        let (v7, n7) = parse_referee_output(bad_proof).unwrap();
        assert_eq!(v7, RefereeVerdict::Gap);
        assert!(n7.contains("PROOF_AUDIT"));
    }

    #[test]
    fn injects_routes_for_develop_but_hides_from_referee() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
        create_card(dir.path(), "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
        add_route(
            dir.path(),
            "t1",
            Some("naive-sieve"),
            RouteEntry {
                title: "Naive Selberg sieve".into(),
                status: RouteStatus::DeadEnd,
                summary: "Try direct upper bound".into(),
                obstacle: "Parity barrier blocks factor of 2".into(),
                revisit_when: "If bilinear estimate improves".into(),
                claims: vec!["c1".into()],
                updated_at: None,
            },
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let dev_prompt = compose_prompt(&ws, "t1", Some("c1"), PromptRole::Develop).unwrap();
        assert!(dev_prompt.contains("Naive Selberg sieve"));
        assert!(dev_prompt.contains("Parity barrier blocks factor of 2"));

        let ref_prompt = compose_prompt(&ws, "t1", Some("c1"), PromptRole::Referee).unwrap();
        assert!(!ref_prompt.contains("Naive Selberg sieve"));
        assert!(ref_prompt.contains("Unused-hypothesis audit"));
        assert!(ref_prompt.contains("CRITICAL_ERRORS:"));
    }

    #[test]
    fn hides_unhashed_notes_from_referee_prompt() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
        create_card(dir.path(), "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
        let claim_path = dir.path().join("threads/t1/cards/c1.md");
        let raw = fs::read_to_string(&claim_path).unwrap();
        fs::write(
            &claim_path,
            format!("{raw}\nSECRET_UNHASHED_HINT: do not leak to referee\n"),
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let dev_prompt = compose_prompt(&ws, "t1", Some("c1"), PromptRole::Develop).unwrap();
        assert!(dev_prompt.contains("SECRET_UNHASHED_HINT"));

        let ref_prompt = compose_prompt(&ws, "t1", Some("c1"), PromptRole::Referee).unwrap();
        assert!(!ref_prompt.contains("SECRET_UNHASHED_HINT"));
        assert!(ref_prompt.contains("## Statement"));
        assert!(ref_prompt.contains("## Proof"));
    }

    #[test]
    fn referee_prompt_inlines_check_source_even_when_unrun_and_cross_thread_deps() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
        crate::workspace::create_thread(dir.path(), "t2", "T2", "Q2", VerificationMode::Hybrid)
            .unwrap();
        crate::workspace::add_convention(
            dir.path(),
            "t1",
            "alpha_c",
            "$\\alpha$",
            "T1-only cocycle normalization",
            None,
            None,
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/base.md"),
            "+++\ntitle = \"Base\"\nconventions = [\"alpha_c\"]\n+++\n\n## Statement\n\nBase formula using $\\alpha$.\n\n## Proof\n\nDirect.\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t2/checks/test_nonabelian.py"),
            "def check():\n    assert 2 + 2 == 4\ncheck()\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t2/cards/app.md"),
            "+++\ntitle = \"App\"\ndeps = [\"t1/base\"]\n[[checks]]\nid = \"py-check\"\nkind = \"falsification\"\npath = \"checks/test_nonabelian.py\"\n+++\n\n## Statement\n\nApplication of `t1/base`.\n\n## Proof\n\nImmediate.\n",
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let rp = compose_prompt(&ws, "t2", Some("app"), PromptRole::Referee).unwrap();
        assert!(rp.contains("`py-check` (`checks/test_nonabelian.py`, falsification, UNRUN)"));
        assert!(rp.contains("[CHK:2] def check():"));
        assert!(rp.contains("[CHK:3]     assert 2 + 2 == 4"));
        assert!(rp.contains("`t1/base`"));
        assert!(rp.contains("[from thread `t1`] `alpha_c`"));
        assert!(rp.contains("T1-only cocycle normalization"));
    }

    #[test]
    fn context_prompt_includes_notes_used_by_check_stderr_scoped_routes_and_caps_proof_file() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "def1", "Base Def", CardKind::Definition).unwrap();
        create_card(root, "t1", "c1", "Target Lemma", CardKind::Claim).unwrap();
        create_card(root, "t1", "c2", "Downstream", CardKind::Claim).unwrap();

        fs::write(
            root.join("threads/t1/checks/fail_check.py"),
            "raise SystemExit('bad bound at n=3')\n",
        )
        .unwrap();
        let huge_tex = "x".repeat(MAX_INLINED_PROOF_FILE_BYTES + 2048);
        fs::write(root.join("threads/t1/notes/big.tex"), &huge_tex).unwrap();

        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target Lemma\"\ndeps = [\"def1\"]\nproof_file = \"notes/big.tex\"\n\n[[checks]]\nid = \"py-bound\"\nkind = \"falsification\"\npath = \"checks/fail_check.py\"\n+++\n\n## Statement\n\nFor $n \\ge 1$, $f(n) > 0$.\n\n## Proof\n\nSee external file.\n\n## Notes\n\n? Check sign when $n=3$.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c2.md"),
            "+++\ntitle = \"Downstream\"\ndeps = [\"c1\"]\n+++\n\n## Statement\n\nFollows from c1.\n\n## Proof\n\nTrivial.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/routes.toml"),
            "[routes.r_card]\ntitle = \"Card route\"\nstatus = \"dead_end\"\nobstacle = \"Fails at n=3\"\nclaims = [\"c1\"]\n\n[routes.r_global]\ntitle = \"Global route\"\nstatus = \"active\"\nclaims = []\n\n[routes.r_other]\ntitle = \"Unrelated route\"\nstatus = \"dead_end\"\nclaims = [\"c2\"]\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let h1 = evaluate_workspace(&ws0)
            .card("t1", "c1")
            .unwrap()
            .merkle_hash
            .clone();
        ws0.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                checks: BTreeMap::from([(
                    "py-bound".into(),
                    CheckReceipt {
                        check_id: "py-bound".into(),
                        kind: CheckKind::Falsification,
                        claim_hash: h1,
                        file_hash: "abc".into(),
                        passed: false,
                        exit_code: 1,
                        duration_ms: 5,
                        ran_at: Utc::now(),
                        stdout_tail: "checking n=3".into(),
                        stderr_tail: "AssertionError: counterexample n=3".into(),
                        lean_axioms: None,
                        lean_signature: None,
                    },
                )]),
                ..Default::default()
            },
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        assert!(compose_prompt(&ws, "t1", None, PromptRole::Context).is_err());

        let ctx = compose_prompt(&ws, "t1", Some("c1"), PromptRole::Context).unwrap();
        assert!(ctx.contains("# autocrank card context: `t1/c1`"));
        assert!(ctx.contains("? Check sign when $n=3$."));
        assert!(ctx.contains("**Used by:** `c2`"));
        assert!(ctx.contains("Card route"));
        assert!(ctx.contains("Global route"));
        assert!(!ctx.contains("Unrelated route"));
        assert!(!ctx.contains("Next unblocked frontier"));
        assert!(ctx.contains("AssertionError: counterexample n=3"));
        assert!(ctx.contains("checking n=3"));
        assert!(ctx.contains("raise SystemExit('bad bound at n=3')"));
        assert!(ctx.contains("truncated external proof_file after"));
        assert!(!ctx.contains("Edit ONLY `threads/"));

        // Definition card also gets clean context with Used by
        let def_ctx = compose_prompt(&ws, "t1", Some("def1"), PromptRole::Context).unwrap();
        assert!(def_ctx.contains("# autocrank card context: `t1/def1`"));
        assert!(def_ctx.contains("**Used by:** `c1`"));
    }

    #[test]
    fn referee_retry_recovers_malformed_first_output_and_aggregates_usage() {
        let dir = tempdir().unwrap();
        let state_file = dir.path().join("attempt.txt");
        let script = dir.path().join("mock_retry_cli.sh");
        let body = format!(
            "#!/bin/sh\ncat >/dev/null\nif [ ! -f \"{sf}\" ]; then\n  echo 1 > \"{sf}\"\n  cat <<'EOF'\n{{\"type\":\"result\",\"is_error\":false,\"result\":\"Looks mostly okay but forgot the block.\",\"usage\":{{\"input_tokens\":400,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0,\"output_tokens\":80}},\"modelUsage\":{{\"mock-opus\":{{\"inputTokens\":400,\"outputTokens\":80}}}}}}\nEOF\nelse\n  cat <<'EOF'\n{{\"type\":\"result\",\"is_error\":false,\"result\":\"```autocrank-verdict\\nVERDICT: PASS\\nPROOF_AUDIT: PASS\\nCHECK_AUDIT: N/A\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: none\\nSUMMARY: Recovered on retry.\\n```\",\"usage\":{{\"input_tokens\":120,\"cache_creation_input_tokens\":0,\"cache_read_input_tokens\":0,\"output_tokens\":40}},\"modelUsage\":{{\"mock-opus\":{{\"inputTokens\":120,\"outputTokens\":40}}}}}}\nEOF\nfi\n",
            sf = state_file.display()
        );
        fs::write(&script, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&script).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&script, perms).unwrap();
        }
        let drv = DriverConfig::Cli {
            cmd: vec![script.to_string_lossy().to_string()],
            stdin_prompt: true,
            model_family: None,
        };
        let opts = InvokeOptions {
            role: DriverRole::Referee,
            model: None,
            effort: Some(EffortLevel::High),
            no_session_persistence: false,
            cook_worker: false,
            system_prompt: None,
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let RefereeInvokeResult::Parsed {
            verdict: v,
            notes,
            unanchored_quote,
            invocation: inv,
        } = rt
            .block_on(invoke_referee_with_retry(
                &drv,
                "audit this",
                dir.path(),
                &opts,
            ))
            .unwrap()
        else {
            panic!("expected Parsed after formatting retry");
        };
        assert_eq!(v, RefereeVerdict::Pass);
        assert!(!unanchored_quote);
        assert!(notes.contains("Recovered on retry."));
        assert_eq!(inv.requests.len(), 2);
        assert_eq!(inv.requests[0].input_tokens, 400);
        assert_eq!(inv.requests[1].input_tokens, 120);
        assert_eq!(inv.model.as_deref(), Some("mock-opus"));
        assert!(inv.policy_flags.contains(&"parse_retry".to_string()));
        assert_eq!(inv.harness, "cli:custom");
    }

    #[test]
    fn fix_prompt_prepacks_check_sources_and_all_non_pass_referee_reports_without_frontier() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
        crate::workspace::add_convention(
            dir.path(),
            "t1",
            "used_sym",
            "$A$",
            "Linked convention",
            None,
            None,
        )
        .unwrap();
        crate::workspace::add_convention(
            dir.path(),
            "t1",
            "unused_sym",
            "$B$",
            "Unlinked convention that should be skipped",
            None,
            None,
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/checks/test_gap.py"),
            "assert 1 + 1 == 2\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Target\"\nconventions = [\"used_sym\"]\n[[checks]]\nid = \"py1\"\nkind = \"falsification\"\npath = \"checks/test_gap.py\"\n+++\n\n## Statement\n\nStatement using $A$.\n\n## Proof\n\nDraft proof.\n",
        )
        .unwrap();
        let ws0 = Workspace::load(dir.path()).unwrap();
        let h = evaluate_workspace(&ws0).threads["t1"].states["c1"]
            .merkle_hash
            .clone();
        let mut ev = EvidenceFile::default();
        ev.record_referee_pass(RefereeRecord {
            verdict: RefereeVerdict::Gap,
            claim_hash: h.clone(),
            reviewer: "driver:claude-code".into(),
            driver: Some("claude-code".into()),
            model: Some("sonnet".into()),
            model_family: None,
            effort: Some("high".into()),
            notes: "Gaps: Check script is tautological.".into(),
            recorded_at: Utc::now(),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
        });
        ev.record_referee_pass(RefereeRecord {
            verdict: RefereeVerdict::Gap,
            claim_hash: h,
            reviewer: "driver:codex-cli".into(),
            driver: Some("codex-cli".into()),
            model: Some("o3".into()),
            model_family: None,
            effort: Some("high".into()),
            notes: "Gaps: Boundary case p=2 missing.".into(),
            recorded_at: Utc::now() + chrono::Duration::seconds(5),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
        });
        ws0.save_evidence("t1", "c1", &ev).unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let fix = compose_prompt(&ws, "t1", Some("c1"), PromptRole::Fix).unwrap();
        assert!(fix.contains("Scoped Fixer"));
        assert!(fix.contains("Do NOT waste turns re-reading `AGENTS.md`"));
        assert!(fix.contains("1 | assert 1 + 1 == 2"));
        assert!(fix.contains("Check script is tautological."));
        assert!(fix.contains("Boundary case p=2 missing."));
        assert!(fix.contains("Linked convention"));
        assert!(!fix.contains("Unlinked convention that should be skipped"));
        assert!(!fix.contains("## Next unblocked frontier"));
    }

    #[test]
    fn prepare_referee_pass_blocks_on_precheck_and_respects_skip_prechecks() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Stub Claim\"\n+++\n\n## Statement\n\nFor all $n$, $n = n$.\n\n## Proof\n\nTODO: fill this in.\n",
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();

        // Precheck blocks and persists deterministic GAP
        let prep = rt
            .block_on(prepare_referee_pass(&ws, "t1", "c1", false, None))
            .unwrap();
        match prep {
            RefereePrep::BlockedByPrecheck { recorded, .. } => {
                assert_eq!(recorded.verdict, RefereeVerdict::Gap);
            }
            RefereePrep::Ready(_) => panic!("expected precheck blocker on TODO proof"),
        }
        let ws_after = Workspace::load(dir.path()).unwrap();
        let ev = ws_after.threads["t1"].evidence.get("c1").unwrap();
        assert_eq!(ev.referee.as_ref().unwrap().verdict, RefereeVerdict::Gap);
        assert_eq!(
            ev.referee.as_ref().unwrap().reviewer,
            "precheck:deterministic"
        );

        // skip_prechecks = true proceeds to Ready with stripped prompt
        let prep_skip = rt
            .block_on(prepare_referee_pass(&ws_after, "t1", "c1", true, None))
            .unwrap();
        match prep_skip {
            RefereePrep::Ready(p) => assert!(p.prompt.contains("Stub Claim")),
            RefereePrep::BlockedByPrecheck { .. } => {
                panic!("skip_prechecks=true must not block")
            }
        }
    }

    #[test]
    fn execute_prepared_referee_pass_separates_ledger_root_and_detects_mid_run_edits() {
        let wt_dir = tempdir().unwrap();
        let ledger_dir = tempdir().unwrap();
        init_workspace(wt_dir.path(), "demo", "t1", VerificationMode::Informal).unwrap();
        let card_path = wt_dir.path().join("threads/t1/cards/c1.md");
        fs::write(
            &card_path,
            "+++\ntitle = \"Identity\"\n+++\n\n## Statement\n\nFor every integer $n$, $n + 0 = n$.\n\n## Proof\n\nBy the additive identity axiom of $\\mathbb{Z}$, $n + 0 = n$ for all $n \\in \\mathbb{Z}$.\n",
        )
        .unwrap();

        // Mock referee script mutates the card mid-run to simulate a concurrent edit
        let script = wt_dir.path().join("mock_ref.sh");
        let script_body = format!(
            "#!/bin/sh\ncat >/dev/null\nprintf '\\nAdded during run.\\n' >> \"{}\"\ncat <<'EOF'\n```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: N/A\nEXCERPT_COVERAGE: N/A\nCRITICAL_ERRORS: none\nGAPS: none\nSUMMARY: Clean proof.\n```\nEOF\n",
            card_path.display()
        );
        fs::write(&script, script_body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&script).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&script, perms).unwrap();
        }
        let drv = DriverConfig::Cli {
            cmd: vec![script.to_string_lossy().to_string()],
            stdin_prompt: true,
            model_family: None,
        };

        let ws = Workspace::load(wt_dir.path()).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let prepared = match rt
            .block_on(prepare_referee_pass(&ws, "t1", "c1", false, None))
            .unwrap()
        {
            RefereePrep::Ready(p) => p,
            RefereePrep::BlockedByPrecheck { notes, .. } => {
                panic!("unexpected precheck blocker: {notes}")
            }
        };
        let audited_hash = prepared.snapshot.claim_hash.clone();
        let lock = tokio::sync::Mutex::new(());
        let res = rt
            .block_on(execute_prepared_referee_pass(
                &prepared,
                &RefereeExecOptions {
                    ws_root: wt_dir.path(),
                    ledger_root: ledger_dir.path(),
                    driver_name: "mock-ref",
                    driver: &drv,
                    model: Some("fallback-model".into()),
                    effort: EffortLevel::High,
                    step_timeout: Some(Duration::from_secs(10)),
                    log_tx: None,
                    cancel_rx: None,
                    evidence_lock: Some(&lock),
                },
            ))
            .unwrap();

        let RefereeExecResult::Completed(out) = res else {
            panic!("expected Completed");
        };
        assert_eq!(out.verdict, RefereeVerdict::Pass);
        assert!(out.changed_during_run);
        assert_eq!(out.snapshot.claim_hash, audited_hash);

        // Evidence saved in wt_dir bound to the original audited hash with model fallback
        let ws_after = Workspace::load(wt_dir.path()).unwrap();
        let ev = ws_after.threads["t1"].evidence.get("c1").unwrap();
        let rec = ev.referee.as_ref().unwrap();
        assert_eq!(rec.claim_hash, audited_hash);
        assert_eq!(rec.model.as_deref(), Some("fallback-model"));
        assert_eq!(rec.effort.as_deref(), Some("high"));

        // Ledger entry written to separate ledger_dir (not wt_dir)
        let runs = crate::ledger::load_run_ledger(ledger_dir.path(), None);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].driver, "mock-ref");
        assert!(crate::ledger::load_run_ledger(wt_dir.path(), None).is_empty());
    }

    #[test]
    fn stale_referee_pass_does_not_clobber_newer_revision_receipt() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Informal).unwrap();
        let card_path = dir.path().join("threads/t1/cards/c1.md");
        fs::write(
            &card_path,
            "+++\ntitle = \"Claim\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $f(n) > 0$.\n\n## Proof\n\nInitial proof H1 by induction.\n",
        )
        .unwrap();

        let ws1 = Workspace::load(dir.path()).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let prepared = match rt
            .block_on(prepare_referee_pass(&ws1, "t1", "c1", false, None))
            .unwrap()
        {
            RefereePrep::Ready(p) => p,
            RefereePrep::BlockedByPrecheck { notes, .. } => panic!("unexpected blocker: {notes}"),
        };

        // Simulate card edit to H2 + newer FAIL verdict recorded while H1 pass is still in flight
        fs::write(
            &card_path,
            "+++\ntitle = \"Claim\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $f(n) > 0$.\n\n## Proof\n\nRevised proof H2 with counterexample.\n",
        )
        .unwrap();
        let ws2 = Workspace::load(dir.path()).unwrap();
        let rec_h2 = record_manual_referee_pass(
            &ws2,
            "t1",
            "c1",
            RefereeVerdict::Fail,
            "manual-h2".into(),
            "Counterexample at n=3 on H2.".into(),
        )
        .unwrap();

        // H1's slow PASS finishes now
        let script = dir.path().join("pass_h1.sh");
        fs::write(
            &script,
            "#!/bin/sh\ncat >/dev/null\nprintf 'VERDICT: PASS\\nPROOF_AUDIT: PASS\\nCHECK_AUDIT: N/A\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: none\\nSUMMARY: H1 looked fine.\\n'\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&script).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&script, perms).unwrap();
        }
        let drv = DriverConfig::Cli {
            cmd: vec![script.to_string_lossy().to_string()],
            stdin_prompt: true,
            model_family: None,
        };
        let RefereeExecResult::Completed(out) = rt
            .block_on(execute_prepared_referee_pass(
                &prepared,
                &RefereeExecOptions {
                    ws_root: dir.path(),
                    ledger_root: dir.path(),
                    driver_name: "slow-h1",
                    driver: &drv,
                    model: None,
                    effort: EffortLevel::High,
                    step_timeout: None,
                    log_tx: None,
                    cancel_rx: None,
                    evidence_lock: None,
                },
            ))
            .unwrap()
        else {
            panic!("expected Completed");
        };
        assert!(out.changed_during_run);
        assert!(out.skipped_clobber);

        // H2 FAIL receipt must remain intact in .evidence/
        let ws_after = Workspace::load(dir.path()).unwrap();
        let ev = ws_after.threads["t1"].evidence.get("c1").unwrap();
        let saved = ev.referee.as_ref().unwrap();
        assert_eq!(saved.claim_hash, rec_h2.claim_hash);
        assert_eq!(saved.verdict, RefereeVerdict::Fail);
        assert!(saved.notes.contains("Counterexample at n=3 on H2."));
    }

    #[test]
    fn parse_retry_failure_logs_ledger_without_writing_fake_gap_and_honors_cancel() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Informal).unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim\"\n+++\n\n## Statement\n\nFor all $n$, $n = n$.\n\n## Proof\n\nReflexivity of equality on integers.\n",
        )
        .unwrap();

        // 1. Both calls return unparseable prose -> error, ledger logged as parse_error, zero .evidence/ write
        let bad_script = dir.path().join("bad_ref.sh");
        fs::write(
            &bad_script,
            "#!/bin/sh\ncat >/dev/null\necho 'No structured verdict block here.'\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&bad_script).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&bad_script, perms).unwrap();
        }
        let bad_drv = DriverConfig::Cli {
            cmd: vec![bad_script.to_string_lossy().to_string()],
            stdin_prompt: true,
            model_family: None,
        };
        let ws = Workspace::load(dir.path()).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let prep1 = match rt
            .block_on(prepare_referee_pass(&ws, "t1", "c1", false, None))
            .unwrap()
        {
            RefereePrep::Ready(p) => p,
            RefereePrep::BlockedByPrecheck { notes, .. } => panic!("unexpected blocker: {notes}"),
        };
        let err = rt
            .block_on(execute_prepared_referee_pass(
                &prep1,
                &RefereeExecOptions {
                    ws_root: dir.path(),
                    ledger_root: dir.path(),
                    driver_name: "bad-ref",
                    driver: &bad_drv,
                    model: None,
                    effort: EffortLevel::High,
                    step_timeout: None,
                    log_tx: None,
                    cancel_rx: None,
                    evidence_lock: None,
                },
            ))
            .unwrap_err();
        assert!(err.to_string().contains("omitted parseable `VERDICT:"));
        assert!(
            !Workspace::load(dir.path()).unwrap().threads["t1"]
                .evidence
                .contains_key("c1"),
            "parse failure must not write a fake mathematical GAP into .evidence/"
        );
        let runs = crate::ledger::load_run_ledger(dir.path(), None);
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].raw_outcome, "parse_error");
        assert!(
            runs[0]
                .policy_flags
                .contains(&"parse_retry_failed".to_string())
        );

        // 2. Cancellation during formatting-repair retry returns Cancelled without touching .evidence/
        let marker = dir.path().join("retry_started");
        let attempt_file = dir.path().join("attempt");
        let cancel_script = dir.path().join("cancel_retry.sh");
        fs::write(
            &cancel_script,
            format!(
                "#!/bin/sh\ncat >/dev/null\nif [ ! -f \"{af}\" ]; then\n  echo 1 > \"{af}\"\n  echo 'Forgot verdict block.'\nelse\n  echo 1 > \"{mk}\"\n  sleep 10\nfi\n",
                af = attempt_file.display(),
                mk = marker.display(),
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&cancel_script).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&cancel_script, perms).unwrap();
        }
        let cancel_drv = DriverConfig::Cli {
            cmd: vec![cancel_script.to_string_lossy().to_string()],
            stdin_prompt: true,
            model_family: None,
        };
        let prep2 = match rt
            .block_on(prepare_referee_pass(&ws, "t1", "c1", false, None))
            .unwrap()
        {
            RefereePrep::Ready(p) => p,
            RefereePrep::BlockedByPrecheck { notes, .. } => panic!("unexpected blocker: {notes}"),
        };
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let marker_watch = marker.clone();
        let dir_path = dir.path().to_path_buf();
        let res = rt.block_on(async move {
            let watcher = tokio::spawn(async move {
                for _ in 0..200 {
                    if marker_watch.exists() {
                        let _ = cancel_tx.send(true);
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            });
            let exec_res = execute_prepared_referee_pass(
                &prep2,
                &RefereeExecOptions {
                    ws_root: &dir_path,
                    ledger_root: &dir_path,
                    driver_name: "cancel-ref",
                    driver: &cancel_drv,
                    model: None,
                    effort: EffortLevel::High,
                    step_timeout: None,
                    log_tx: None,
                    cancel_rx: Some(cancel_rx),
                    evidence_lock: None,
                },
            )
            .await;
            let _ = watcher.await;
            exec_res
        });
        assert!(
            matches!(res, Ok(RefereeExecResult::Cancelled)),
            "expected Cancelled during retry, got {res:?}"
        );
        assert!(
            !Workspace::load(dir.path()).unwrap().threads["t1"]
                .evidence
                .contains_key("c1"),
            "cancelled retry must not persist a GAP into .evidence/"
        );
        assert_eq!(
            crate::ledger::load_run_ledger(dir.path(), None).len(),
            1,
            "cancelled retry must not log a completed ledger run"
        );
    }

    #[test]
    fn skipped_clobber_and_manual_record_preserve_referee_history_and_cone_git_sha() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        let card_path = root.join("threads/t1/cards/c1.md");
        fs::write(
            &card_path,
            "+++\ntitle = \"Clean card\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying both sides by $n > 0$ yields $n^2 \\ge n$ directly.\n",
        )
        .unwrap();

        // Initialize git repo and commit the card so git_head_if_card_cone_clean resolves HEAD.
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
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["init"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["add", "."]);
        git(&["commit", "-m", "init"]);
        let head_sha = git(&["rev-parse", "HEAD"]);

        // Dirty .evidence/ and a stray untracked file in root must NOT poison cone git_sha.
        fs::write(root.join("stray_notes.tmp"), "scratch\n").unwrap();
        let ws1 = Workspace::load(root).unwrap();
        let (snap_h1, _) = snapshot_target(&ws1, "t1", "c1").unwrap();
        assert_eq!(snap_h1.git_sha.as_deref(), Some(head_sha.as_str()));

        // Edit card without committing -> H2 has git_sha = None.
        fs::write(
            &card_path,
            "+++\ntitle = \"Clean card\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, we have $n - 1 \\ge 0$ and multiplying by $n > 0$ gives $n^2 - n \\ge 0$.\n",
        )
        .unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let sum_h2 = record_manual_referee_pass(
            &ws2,
            "t1",
            "c1",
            RefereeVerdict::Pass,
            "manual:alice".into(),
            "Checked H2.".into(),
        )
        .unwrap();
        assert!(!sum_h2.skipped_clobber);

        // Now stale in-flight H1 finishes after H2 was already recorded -> skipped_clobber = true,
        // ev.referee stays on H2 PASS, AND H1 GAP is still preserved in referee_history with git_sha.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let rec_h1 = RefereeRecord {
            verdict: RefereeVerdict::Gap,
            claim_hash: snap_h1.claim_hash.clone(),
            reviewer: "driver:slow-ref".into(),
            driver: Some("slow-ref".into()),
            model: None,
            model_family: None,
            effort: None,
            notes: "Gaps: H1 needed justification.".into(),
            recorded_at: Utc::now() - chrono::Duration::seconds(5),
            check_file_hashes: snap_h1.check_file_hashes.clone(),
            unanchored_quote: false,
        };
        let sum_h1 = rt
            .block_on(persist_referee_record(root, &snap_h1, rec_h1, None, true))
            .unwrap();
        assert!(sum_h1.skipped_clobber);

        let ws3 = Workspace::load(root).unwrap();
        let ev = ws3.load_evidence("t1", "c1");
        assert_eq!(ev.referee.as_ref().unwrap().claim_hash, sum_h2.claim_hash);
        assert_eq!(ev.referee.as_ref().unwrap().verdict, RefereeVerdict::Pass);
        assert_eq!(ev.referee_history.len(), 2);
        assert_eq!(ev.referee_history[0].claim_hash, snap_h1.claim_hash);
        assert_eq!(ev.referee_history[0].verdict, RefereeVerdict::Gap);
        assert_eq!(
            ev.referee_history[0].git_sha.as_deref(),
            Some(head_sha.as_str())
        );
        assert_eq!(ev.referee_history[1].claim_hash, sum_h2.claim_hash);
        assert_eq!(ev.referee_history[1].git_sha, None);
    }

    #[test]
    fn blind_referee_prompt_omits_derived_state_and_shows_check_diffs_across_prechecks_and_edits() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        let chk_path = root.join("threads/t1/checks/c1.py");
        let card_path = root.join("threads/t1/cards/c1.md");
        fs::write(&chk_path, "for n in range(1, 50):\n    assert n * n >= n\n").unwrap();
        fs::write(
            &card_path,
            "+++\ntitle = \"Bound\"\n[[checks]]\nid = \"py1\"\nkind = \"falsification\"\npath = \"./checks/c1.py\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying both sides by $n > 0$ gives $n^2 \\ge n$.\n",
        )
        .unwrap();

        let git = |args: &[&str]| {
            let out = Command::new("git")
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
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        git(&["init"]);
        git(&["config", "user.name", "Test"]);
        git(&["config", "user.email", "test@example.com"]);
        git(&["add", "."]);
        git(&["commit", "-m", "secret commit message that must not leak"]);

        // 1. Initial audit records GAP on (H1, F1) with git_sha = HEAD.
        let ws1 = Workspace::load(root).unwrap();
        record_manual_referee_pass(
            &ws1,
            "t1",
            "c1",
            RefereeVerdict::Gap,
            "driver:claude-code".into(),
            "Gaps: explain why n > 0.".into(),
        )
        .unwrap();

        // 2. Worker weakens check script (F1 -> F2) AND introduces a precheck blocker ("TODO") -> H2.
        fs::write(&chk_path, "assert True\n").unwrap();
        fs::write(
            &card_path,
            "+++\ntitle = \"Bound\"\n[[checks]]\nid = \"py1\"\nkind = \"falsification\"\npath = \"./checks/c1.py\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nTODO finish the proof for $n \\ge 1$ by multiplying by positive $n$.\n",
        )
        .unwrap();
        git(&["add", "threads/t1/checks/c1.py", "threads/t1/cards/c1.md"]);
        git(&["commit", "-m", "weakened check plus TODO"]);

        let rt = tokio::runtime::Runtime::new().unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let blocked = rt
            .block_on(prepare_referee_pass(&ws2, "t1", "c1", false, None))
            .unwrap();
        assert!(matches!(blocked, RefereePrep::BlockedByPrecheck { .. }));

        // 3. Worker removes TODO (H2 -> H3) keeping weakened F2.
        fs::write(
            &card_path,
            "+++\ntitle = \"Bound\"\n[[checks]]\nid = \"py1\"\nkind = \"falsification\"\npath = \"./checks/c1.py\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1 > 0$, multiplying $n \\ge 1$ by $n$ yields $n^2 \\ge n$.\n",
        )
        .unwrap();
        git(&["add", "threads/t1/cards/c1.md"]);
        git(&["commit", "-m", "remove TODO"]);

        let ws3 = Workspace::load(root).unwrap();
        let prompt = compose_prompt(&ws3, "t1", Some("c1"), PromptRole::Referee).unwrap();
        assert!(
            !prompt.contains("current derived state:"),
            "blind referee prompt must never leak prior derived state"
        );
        assert!(
            prompt.contains("CHECK_MODIFIED"),
            "precheck blocker must not launder away CHECK_MODIFIED diff: {prompt}"
        );
        assert!(prompt.contains("-for n in range(1, 50):"));
        assert!(prompt.contains("+assert True"));
        assert!(!prompt.contains("secret commit message"));
        assert!(!prompt.contains("explain why n > 0"));

        // 4. Even after primary referee passes (H3, F2), a second opinion on (H3, F2) STILL sees
        // the CHECK_MODIFIED diff F1 -> F2 and zero leaked "Refereed PASS"!
        record_manual_referee_pass(
            &ws3,
            "t1",
            "c1",
            RefereeVerdict::Pass,
            "driver:claude-code".into(),
            "Looks fine.".into(),
        )
        .unwrap();
        let ws4 = Workspace::load(root).unwrap();
        let prompt_so = compose_prompt(&ws4, "t1", Some("c1"), PromptRole::Referee).unwrap();
        assert!(!prompt_so.contains("Refereed PASS"));
        assert!(!prompt_so.contains("current derived state:"));
        assert!(prompt_so.contains("CHECK_MODIFIED"));
        assert!(prompt_so.contains("+assert True"));
    }

    #[test]
    fn parse_referee_output_enforces_abstain_reason_and_consistency_rules() {
        // 1. Valid ABSTAIN / UNVERIFIABLE with concrete ABSTAIN_REASON parses cleanly.
        let ok_raw = "```autocrank-verdict\nVERDICT: UNVERIFIABLE\nPROOF_AUDIT: ABSTAIN\nCHECK_AUDIT: N/A\nEXCERPT_COVERAGE: N/A\nCRITICAL_ERRORS: none\nGAPS: none\nABSTAIN_REASON: Requires 40-page case split not inlined in packet.\nSUMMARY: Cannot verify without auxiliary table.\n```";
        let (v, notes) = parse_referee_output(ok_raw).unwrap();
        assert_eq!(v, RefereeVerdict::Abstain);
        assert!(notes.contains("Abstain reason: Requires 40-page case split"));

        // 2. ABSTAIN with missing/trivial ABSTAIN_REASON fails parsing (triggers repair).
        let blank_raw = "```autocrank-verdict\nVERDICT: ABSTAIN\nPROOF_AUDIT: ABSTAIN\nABSTAIN_REASON: none\nSUMMARY: Hard.\n```";
        assert!(parse_referee_output(blank_raw).is_err());

        // 3. ABSTAIN with concrete GAPS or failed sub-check upgrades to GAP.
        let abst_gap = "```autocrank-verdict\nVERDICT: ABSTAIN\nPROOF_AUDIT: ABSTAIN\nCHECK_AUDIT: FAIL\nCRITICAL_ERRORS: none\nGAPS: Step 2 omits finiteness.\nABSTAIN_REASON: Too long.\nSUMMARY: Found a gap.\n```";
        let (v_gap, notes_gap) = parse_referee_output(abst_gap).unwrap();
        assert_eq!(v_gap, RefereeVerdict::Gap);
        assert!(notes_gap.contains("ABSTAIN -> GAP"));

        // 4. ABSTAIN with CRITICAL_ERRORS upgrades to FAIL.
        let abst_fail = "```autocrank-verdict\nVERDICT: ABSTAIN\nCRITICAL_ERRORS: Counterexample at n=2.\nABSTAIN_REASON: Unclear.\nSUMMARY: Broken.\n```";
        let (v_fail, _) = parse_referee_output(abst_fail).unwrap();
        assert_eq!(v_fail, RefereeVerdict::Fail);

        // 5. PASS with PROOF_AUDIT: ABSTAIN demotes to ABSTAIN and synthesizes reason.
        let pass_abst = "```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: ABSTAIN\nCHECK_AUDIT: PASS\nEXCERPT_COVERAGE: N/A\nCRITICAL_ERRORS: none\nGAPS: none\nSUMMARY: Probably ok.\n```";
        let (v_dem, notes_dem) = parse_referee_output(pass_abst).unwrap();
        assert_eq!(v_dem, RefereeVerdict::Abstain);
        assert!(notes_dem.contains("Abstain reason:"));
    }

    #[test]
    fn audit_corpus_and_quote_verifier_cover_all_sections_and_edge_cases() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        crate::workspace::create_thread(root, "t2", "T2", "Q2", VerificationMode::Hybrid).unwrap();
        crate::workspace::add_convention(
            root,
            "t1",
            "alpha",
            "$\\alpha$",
            "Thread 1 normalization",
            None,
            None,
        )
        .unwrap();
        crate::workspace::add_convention(
            root,
            "t2",
            "beta",
            "$\\beta$",
            "Thread 2 normalization",
            None,
            None,
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/base.md"),
            "+++\ntitle = \"Base\"\nconventions = [\"alpha\"]\n+++\n\n## Statement\n\nEvery positive integer satisfies $n \\ge 1$.\nSecond line of upstream statement.\n\n## Proof\n\nDirect.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t2/notes/ext_proof.tex"),
            "\\begin{proof}\nBy induction on $n$, the base case holds.\n\\end{proof}\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t2/checks/chk.py"),
            "def test_it():\n    assert True\ntest_it()\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t2/cards/app.md"),
            "+++\ntitle = \"App\"\ndeps = [\"t1/base\"]\nconventions = [\"beta\"]\nproof_file = \"notes/ext_proof.tex\"\n[[checks]]\nid = \"py1\"\nkind = \"falsification\"\npath = \"checks/chk.py\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nFirst line of inline proof.\nSecond line multiplying both sides by $n > 0$ yields $n^2 \\ge n$.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let (prompt, corpus) = compose_referee_packet(&ws, "t2", "app", None).unwrap();
        assert!(prompt.contains("[S:1] For all $n \\ge 1$, $n^2 \\ge n$."));
        assert!(prompt.contains("[P:2] Second line multiplying both sides by $n > 0$"));
        assert!(prompt.contains("[PF:2] By induction on $n$, the base case holds."));
        assert!(prompt.contains("[DEP:1]"));
        assert!(prompt.contains("[DEP:2] Second line of upstream statement."));
        assert!(prompt.contains("[CONV:1]"));
        assert!(prompt.contains("[CONV:2]"));
        assert!(prompt.contains("[CHK:3]     assert True"));
        assert!(prompt.contains("oracle circularity"));
        assert_eq!(corpus.section_lines("S").unwrap().len(), 1);
        assert_eq!(corpus.section_lines("P").unwrap().len(), 2);
        assert_eq!(corpus.section_lines("PF").unwrap().len(), 3);
        assert_eq!(corpus.section_lines("DEP").unwrap().len(), 2);
        assert_eq!(corpus.section_lines("CONV").unwrap().len(), 2);

        // Valid anchored quote with exact match, ellipsis, en-dash range, and ±2 within-section tolerance
        let ok_gap = parse_referee_output_detailed(
            "```autocrank-verdict\nVERDICT: GAP\nGAPS: [P:1–2] \"First line ... multiplying both sides by $n > 0$\" misses $n=0$.\nSUMMARY: Gap.\n```",
        )
        .unwrap();
        assert!(verify_anchored_quotes(&ok_gap, &corpus));

        // Short real check line (`assert True`, 11 chars) matches CHK:3
        let ok_chk = parse_referee_output_detailed(
            "```autocrank-verdict\nVERDICT: GAP\nGAPS: [CHK:3] `assert True` is tautological.\nSUMMARY: Tautology.\n```",
        )
        .unwrap();
        assert!(verify_anchored_quotes(&ok_chk, &corpus));

        // Cross-section spoofing (`assert True` cited under [S:1]) is rejected
        let spoof = parse_referee_output_detailed(
            "```autocrank-verdict\nVERDICT: GAP\nGAPS: [S:1] \"assert True\" is wrong.\nSUMMARY: Spoof.\n```",
        )
        .unwrap();
        assert!(!verify_anchored_quotes(&spoof, &corpus));

        // Trivial short quote ("the" / "$n$") on a long line is rejected
        let trivial = parse_referee_output_detailed(
            "```autocrank-verdict\nVERDICT: GAP\nGAPS: [P:2] \"line\" is unclear.\nSUMMARY: Vague.\n```",
        )
        .unwrap();
        assert!(!verify_anchored_quotes(&trivial, &corpus));

        // Pure status-only demotion (CHECK_AUDIT: FAIL, CRITICAL_ERRORS/GAPS both none) is exempt
        let status_only = parse_referee_output_detailed(
            "```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: FAIL\nCRITICAL_ERRORS: none\nGAPS: none\nSUMMARY: Check needs work.\n```",
        )
        .unwrap();
        assert_eq!(status_only.verdict, RefereeVerdict::Gap);
        assert!(verify_anchored_quotes(&status_only, &corpus));

        // PASS and ABSTAIN are exempt
        let abst = parse_referee_output_detailed(
            "```autocrank-verdict\nVERDICT: ABSTAIN\nABSTAIN_REASON: External table missing.\nSUMMARY: Abstain.\n```",
        )
        .unwrap();
        assert!(verify_anchored_quotes(&abst, &corpus));
    }

    #[cfg(unix)]
    #[test]
    fn quote_retry_repairs_blocks_downgrades_preserves_call1_and_shares_retry_budget() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nMultiplying both sides of $n \\ge 1$ by $n > 0$ gives $n^2 \\ge n$.\n",
        )
        .unwrap();
        let ws = Workspace::load(root).unwrap();
        let (prompt, corpus) = compose_referee_packet(&ws, "t1", "c1", None).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        let opts = InvokeOptions {
            role: DriverRole::Referee,
            model: None,
            effort: Some(EffortLevel::High),
            no_session_persistence: false,
            cook_worker: false,
            system_prompt: None,
        };
        let mk_drv = |name: &str, body: &str| -> DriverConfig {
            let p = root.join(name);
            fs::write(&p, body).unwrap();
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&p).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&p, perms).unwrap();
            DriverConfig::Cli {
                cmd: vec![p.to_string_lossy().to_string()],
                stdin_prompt: true,
                model_family: None,
            }
        };

        // 1. Unanchored GAP -> quote_retry supplies verified anchor+quote -> accepted cleanly
        let s1 = root.join("s1.txt");
        let p2_dump = root.join("s1_retry_prompt.txt");
        let drv1 = mk_drv(
            "drv1.sh",
            &format!(
                "#!/bin/sh\nif [ ! -f \"{s}\" ]; then\n  cat >/dev/null\n  echo 1 > \"{s}\"\n  printf 'VERDICT: GAP\\nGAPS: Missing sign justification.\\nSUMMARY: Gap.\\n'\nelse\n  cat > \"{dump}\"\n  printf 'VERDICT: GAP\\nGAPS: [P:1] \"Multiplying both sides of $n \\\\ge 1$\" misses sign.\\nSUMMARY: Anchored gap.\\n'\nfi\n",
                s = s1.display(),
                dump = p2_dump.display(),
            ),
        );
        let RefereeInvokeResult::Parsed {
            verdict: v1,
            notes: n1,
            unanchored_quote: u1,
            invocation: inv1,
        } = rt
            .block_on(invoke_referee_with_retry_streaming(
                &drv1,
                &prompt,
                root,
                &opts,
                Some(&corpus),
                Some(Duration::from_secs(30)),
                None,
                None,
            ))
            .unwrap()
        else {
            panic!("expected Parsed");
        };
        assert_eq!(v1, RefereeVerdict::Gap);
        assert!(!u1, "repaired anchored GAP must clear unanchored_quote");
        assert!(n1.contains("Anchored gap."));
        assert!(inv1.policy_flags.contains(&"quote_retry".to_string()));
        assert!(
            fs::read_to_string(&p2_dump)
                .unwrap()
                .contains("[P:1] Multiplying both sides")
        );

        // 2. Unanchored GAP -> quote_retry attempts downgrade to PASS -> blocked, falls back to Call #1 GAP
        let s2 = root.join("s2.txt");
        let drv2 = mk_drv(
            "drv2.sh",
            &format!(
                "#!/bin/sh\ncat >/dev/null\nif [ ! -f \"{s}\" ]; then\n  echo 1 > \"{s}\"\n  printf 'VERDICT: GAP\\nGAPS: Unanchored gap finding.\\nSUMMARY: Call 1 gap.\\n'\nelse\n  printf 'VERDICT: PASS\\nCRITICAL_ERRORS: none\\nGAPS: none\\nSUMMARY: Actually fine.\\n'\nfi\n",
                s = s2.display(),
            ),
        );
        let RefereeInvokeResult::Parsed {
            verdict: v2,
            notes: n2,
            unanchored_quote: u2,
            invocation: inv2,
        } = rt
            .block_on(invoke_referee_with_retry_streaming(
                &drv2,
                &prompt,
                root,
                &opts,
                Some(&corpus),
                Some(Duration::from_secs(30)),
                None,
                None,
            ))
            .unwrap()
        else {
            panic!("expected Parsed");
        };
        assert_eq!(v2, RefereeVerdict::Gap);
        assert!(u2);
        assert!(n2.contains("Call 1 gap."));
        assert!(
            inv2.policy_flags
                .contains(&"quote_retry_downgrade_blocked".to_string())
        );

        // 3. Unanchored FAIL -> quote_retry attempts downgrade to ABSTAIN -> blocked, keeps Call #1 FAIL
        let s3 = root.join("s3.txt");
        let drv3 = mk_drv(
            "drv3.sh",
            &format!(
                "#!/bin/sh\ncat >/dev/null\nif [ ! -f \"{s}\" ]; then\n  echo 1 > \"{s}\"\n  printf 'VERDICT: FAIL\\nCRITICAL_ERRORS: Unanchored counterexample.\\nSUMMARY: Call 1 fail.\\n'\nelse\n  printf 'VERDICT: ABSTAIN\\nABSTAIN_REASON: Not sure.\\nSUMMARY: Downgraded.\\n'\nfi\n",
                s = s3.display(),
            ),
        );
        let RefereeInvokeResult::Parsed {
            verdict: v3,
            unanchored_quote: u3,
            invocation: inv3,
            ..
        } = rt
            .block_on(invoke_referee_with_retry_streaming(
                &drv3,
                &prompt,
                root,
                &opts,
                Some(&corpus),
                Some(Duration::from_secs(30)),
                None,
                None,
            ))
            .unwrap()
        else {
            panic!("expected Parsed");
        };
        assert_eq!(v3, RefereeVerdict::Fail);
        assert!(u3);
        assert!(
            inv3.policy_flags
                .contains(&"quote_retry_downgrade_blocked".to_string())
        );

        // 4. Unanchored GAP -> quote_retry errors out -> preserves Call #1 GAP with unanchored_quote = true
        let s4 = root.join("s4.txt");
        let drv4 = mk_drv(
            "drv4.sh",
            &format!(
                "#!/bin/sh\ncat >/dev/null\nif [ ! -f \"{s}\" ]; then\n  echo 1 > \"{s}\"\n  printf 'VERDICT: GAP\\nGAPS: Missing lemma.\\nSUMMARY: Call 1 preserved.\\n'\nelse\n  echo 'provider error' >&2\n  exit 1\nfi\n",
                s = s4.display(),
            ),
        );
        let RefereeInvokeResult::Parsed {
            verdict: v4,
            notes: n4,
            unanchored_quote: u4,
            invocation: inv4,
        } = rt
            .block_on(invoke_referee_with_retry_streaming(
                &drv4,
                &prompt,
                root,
                &opts,
                Some(&corpus),
                Some(Duration::from_secs(30)),
                None,
                None,
            ))
            .unwrap()
        else {
            panic!("expected Parsed");
        };
        assert_eq!(v4, RefereeVerdict::Gap);
        assert!(u4);
        assert!(n4.contains("Call 1 preserved."));
        assert!(
            inv4.policy_flags
                .contains(&"quote_retry_fallback".to_string())
        );

        // 5. Shared 1-retry budget: Call #1 unparseable -> parse_retry returns unanchored GAP -> NO 3rd call!
        let s5 = root.join("s5_count.txt");
        let drv5 = mk_drv(
            "drv5.sh",
            &format!(
                "#!/bin/sh\ncat >/dev/null\necho 1 >> \"{s}\"\nCNT=$(wc -l < \"{s}\")\nif [ \"$CNT\" -eq 1 ]; then\n  echo 'No structured block.'\nelse\n  printf 'VERDICT: GAP\\nGAPS: Unanchored after parse retry.\\nSUMMARY: Call 2.\\n'\nfi\n",
                s = s5.display(),
            ),
        );
        let RefereeInvokeResult::Parsed {
            verdict: v5,
            unanchored_quote: u5,
            invocation: inv5,
            ..
        } = rt
            .block_on(invoke_referee_with_retry_streaming(
                &drv5,
                &prompt,
                root,
                &opts,
                Some(&corpus),
                Some(Duration::from_secs(30)),
                None,
                None,
            ))
            .unwrap()
        else {
            panic!("expected Parsed");
        };
        assert_eq!(v5, RefereeVerdict::Gap);
        assert!(u5);
        assert_eq!(fs::read_to_string(&s5).unwrap().lines().count(), 2);
        assert!(inv5.policy_flags.contains(&"parse_retry".to_string()));
        assert!(!inv5.policy_flags.contains(&"quote_retry".to_string()));
    }
}
