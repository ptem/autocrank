//! Built-in native sandboxed worker loop for `OpenAiCompat` and `Anthropic` HTTP drivers.
//!
//! Enables local models (llama.cpp, vLLM, SGLang, Ollama) and gateway models (OpenRouter,
//! Anthropic, OpenAI) to execute full `autocrank cook` Falsify, Develop, and Fix turns
//! without requiring an external CLI agent harness.
//!
//! Security & integrity invariants:
//! - Zero shell access (`read_file`, `search_local`, `patch_card`, `edit_block`,
//!   `replace_section`, `write_file`, dry-run `run_check` via fail-closed `WorkerCheck`,
//!   read-only `precheck`, and `finish`).
//! - Pre-write scope confinement and symlink rejection before every disk mutation, followed
//!   by `cook/guard.rs` post-turn tamper/provenance verification and commit staging.
//! - Dual tool-calling protocol: native function calling (`tools` / `tool_calls`) plus
//!   CommonMark fenced `autocrank-tool` fallback for local models/servers without native tools.
//! - Immediate per-turn charging into `BudgetLedger` and bounded append-only history compaction.

use super::budget::BudgetLedger;
use crate::drivers::http_chat::{
    ChatMessage, ChatRole, ChatToolCall, ChatToolDef, invoke_http_chat_turn,
};
use crate::drivers::{DriverConfig, DriverInvocation, DriverRole, InvokeOptions};
use crate::merkle::evaluate_workspace;
use crate::model::{EffortLevel, TokenUsage};
use crate::prechecks::run_referee_prechecks;
use crate::referee::PromptRole;
use crate::runners::run_worker_dry_check;
use crate::workspace::{Workspace, atomic_write_bytes, safe_join};
use anyhow::{Context, Result, anyhow, bail};
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch};

const DEFAULT_NATIVE_DEV_MAX_TURNS: usize = 16;
const HISTORY_COMPACT_BYTE_LIMIT: usize = 120_000;
const MAX_READ_BYTES: usize = 64 * 1024;
const MAX_SEARCH_MATCHES: usize = 40;

pub struct NativeWorkerTurnParams<'a> {
    pub wt_dir: &'a Path,
    pub thread: &'a str,
    pub claim: &'a str,
    pub role: PromptRole,
    pub prompt: &'a str,
    pub driver_name: &'a str,
    pub driver: &'a DriverConfig,
    pub model: Option<&'a str>,
    pub effort: EffortLevel,
    pub allow_api_billing: bool,
    pub step_timeout: Duration,
    pub budget: Option<&'a BudgetLedger>,
    pub log_tx: &'a Option<broadcast::Sender<String>>,
    pub cancel_rx: Option<watch::Receiver<bool>>,
}

pub enum NativeWorkerTurnResult {
    Completed(DriverInvocation),
    Cancelled(DriverInvocation),
    BudgetExhausted {
        invocation: DriverInvocation,
        reason: String,
    },
    DriverError {
        invocation: DriverInvocation,
        error: anyhow::Error,
    },
}

fn native_worker_system_prompt(thread: &str, claim: &str, role: PromptRole) -> String {
    let role_desc = match role {
        PromptRole::Falsify => {
            "Falsify (test the statement for counterexamples, bind/run a falsification check if helpful, or confirm it survives)"
        }
        PromptRole::Fix => {
            "Fix (repair the mathematical gap or failing check without altering a locked statement)"
        }
        _ => "Develop (complete or strengthen the proof and any supporting checks cleanly)",
    };
    format!(
        "You are an autonomous mathematical research worker inside an isolated autocrank git worktree.\n\
         Target card: `threads/{thread}/cards/{claim}.md`.\n\
         Role: {role_desc}.\n\
         You do NOT have a shell. Use ONLY the provided scoped tools (`read_file`, `search_local`, `patch_card`, `edit_block`, `replace_section`, `write_file`, `run_check`, `precheck`, `finish`).\n\
         Never touch `.evidence/`, `.ledger/`, `.git/`, `project.toml`, or sibling threads. After editing, run `precheck` (and `run_check` if the card has checks), then call `finish` with a concise summary.\n\
         If your endpoint does not support native function calls, emit one or more fenced blocks:\n\
         ```autocrank-tool\n\
         {{\"name\": \"patch_card\", \"arguments\": {{\"proof\": \"...\"}}}}\n\
         ```"
    )
}

fn native_dev_tools() -> Vec<ChatToolDef> {
    vec![
        ChatToolDef {
            name: "read_file".into(),
            description: "Read a workspace file inside the active thread or library excerpts (optional 1-indexed line range).".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string", "description": "Workspace-relative path" },
                    "start_line": { "type": "integer", "minimum": 1 },
                    "end_line": { "type": "integer", "minimum": 1 }
                },
                "required": ["path"]
            }),
        },
        ChatToolDef {
            name: "search_local".into(),
            description: "Search text inside the active thread or library excerpts (case-insensitive substring).".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "pattern": { "type": "string" },
                    "path": { "type": "string", "description": "Optional workspace-relative subdirectory" }
                },
                "required": ["pattern"]
            }),
        },
        ChatToolDef {
            name: "patch_card".into(),
            description: "Replace the `## Proof`, `## Notes`, or (when unlocked) `## Statement` section of the target card without altering protected frontmatter.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "statement": { "type": "string" },
                    "proof": { "type": "string" },
                    "notes": { "type": "string" }
                }
            }),
        },
        ChatToolDef {
            name: "edit_block".into(),
            description: "Replace one exact unique substring inside an allowed writable file (target card, its proof_file, or checks/formal scripts).".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "old_text": { "type": "string" },
                    "new_text": { "type": "string" }
                },
                "required": ["path", "old_text", "new_text"]
            }),
        },
        ChatToolDef {
            name: "replace_section".into(),
            description: "Replace a `## <heading>` markdown section in an allowed writable markdown file.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "heading": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["path", "heading", "content"]
            }),
        },
        ChatToolDef {
            name: "write_file".into(),
            description: "Write a complete file inside the target card's allowed write scope (target proof_file or threads/<thread>/checks/* or threads/<thread>/formal/*).".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "path": { "type": "string" },
                    "content": { "type": "string" }
                },
                "required": ["path", "content"]
            }),
        },
        ChatToolDef {
            name: "run_check".into(),
            description: "Run one or all bound math checks on the target card in a fail-closed dry-run sandbox (never writes .evidence/).".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "check_id": { "type": "string", "description": "Optional check id; omit to run all checks on this card" }
                }
            }),
        },
        ChatToolDef {
            name: "precheck".into(),
            description: "Run deterministic referee prechecks on the target card to verify zero blockers before finishing.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {}
            }),
        },
        ChatToolDef {
            name: "finish".into(),
            description: "Complete the worker turn after edits and checks are done.".into(),
            parameters: serde_json::json!({
                "type": "object",
                "properties": {
                    "summary": { "type": "string" }
                },
                "required": ["summary"]
            }),
        },
    ]
}

fn normalize_rel_components(raw: &str) -> Result<Vec<String>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("path cannot be empty");
    }
    let mut parts = Vec::new();
    for comp in Path::new(trimmed).components() {
        match comp {
            Component::Normal(s) => {
                let st = s.to_string_lossy();
                if st.is_empty() || st.chars().any(char::is_control) {
                    bail!("path `{trimmed}` contains invalid component");
                }
                parts.push(st.into_owned());
            }
            Component::CurDir => {}
            _ => bail!("path `{trimmed}` escapes worktree (no `..` or absolute paths)"),
        }
    }
    if parts.is_empty() {
        bail!("path `{trimmed}` resolved to empty path");
    }
    Ok(parts)
}

fn verify_no_symlink_components(wt_dir: &Path, parts: &[String]) -> Result<()> {
    let mut cur = wt_dir.to_path_buf();
    for seg in parts {
        cur.push(seg);
        if let Ok(meta) = fs::symlink_metadata(&cur)
            && meta.file_type().is_symlink()
        {
            bail!("refusing symlink path component `{}`", cur.display());
        }
    }
    Ok(())
}

fn is_forbidden_top_dir(first: &str) -> bool {
    [".git", ".evidence", ".ledger", ".autocrank", "manuscripts"]
        .iter()
        .any(|d| first.eq_ignore_ascii_case(d))
}

fn resolve_allowed_read_path(wt_dir: &Path, thread: &str, raw_rel: &str) -> Result<PathBuf> {
    let parts = normalize_rel_components(raw_rel)?;
    if is_forbidden_top_dir(&parts[0]) {
        bail!("read access denied to protected path `{raw_rel}`");
    }
    if parts[0].eq_ignore_ascii_case("threads")
        && !parts.get(1).is_some_and(|t| t.eq_ignore_ascii_case(thread))
    {
        bail!("read access denied outside active thread `{thread}` (`{raw_rel}`)");
    }
    if parts[0].eq_ignore_ascii_case("threads")
        && parts
            .get(2)
            .is_some_and(|sub| sub.eq_ignore_ascii_case("notes"))
    {
        bail!("read access denied to thread notes `{raw_rel}`");
    }
    verify_no_symlink_components(wt_dir, &parts)?;
    let joined = safe_join(wt_dir, raw_rel)?;
    let wt_canon = wt_dir
        .canonicalize()
        .unwrap_or_else(|_| wt_dir.to_path_buf());
    let target_canon = joined
        .canonicalize()
        .with_context(|| format!("file not found: `{raw_rel}`"))?;
    if !target_canon.starts_with(&wt_canon) {
        bail!("path `{raw_rel}` escapes worktree");
    }
    Ok(target_canon)
}

fn resolve_allowed_write_path(
    wt_dir: &Path,
    thread: &str,
    claim: &str,
    proof_file_rel: Option<&str>,
    raw_rel: &str,
) -> Result<PathBuf> {
    let parts = normalize_rel_components(raw_rel)?;
    if is_forbidden_top_dir(&parts[0]) || parts[0] == "project.toml" || parts[0] == "library" {
        bail!("write access denied to protected path `{raw_rel}`");
    }
    let rel_norm = parts.join("/");
    let card_rel = format!("threads/{thread}/cards/{claim}.md");
    let checks_prefix = format!("threads/{thread}/checks/");
    let formal_prefix = format!("threads/{thread}/formal/");

    let allowed = rel_norm == card_rel
        || rel_norm.starts_with(&checks_prefix)
        || rel_norm.starts_with(&formal_prefix)
        || proof_file_rel == Some(rel_norm.as_str());
    if !allowed {
        bail!(
            "write access denied outside target card scope (`{raw_rel}`); allowed: `{card_rel}`, `{checks_prefix}*`, `{formal_prefix}*`{}",
            proof_file_rel
                .map(|p| format!(", `{p}`"))
                .unwrap_or_default()
        );
    }

    verify_no_symlink_components(wt_dir, &parts)?;
    let joined = safe_join(wt_dir, &rel_norm)?;
    let wt_canon = wt_dir
        .canonicalize()
        .unwrap_or_else(|_| wt_dir.to_path_buf());
    if let Some(parent) = joined.parent() {
        fs::create_dir_all(parent)?;
        let parent_canon = parent.canonicalize()?;
        if !parent_canon.starts_with(&wt_canon) {
            bail!("write parent for `{raw_rel}` escapes worktree");
        }
    }
    Ok(joined)
}

/// Replace or append a `## <heading>` section in a markdown document while preserving frontmatter
/// and all other sections verbatim.
fn replace_markdown_section(doc: &str, heading: &str, new_content: &str) -> String {
    let bom_len = if doc.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let (prefix, body) = match crate::fsutil::strip_frontmatter_block(&doc[bom_len..]) {
        Ok(Some((_, after, _))) => (&doc[..doc.len() - after.len()], after),
        _ => ("", doc),
    };

    let lines: Vec<&str> = body.lines().collect();
    let mut start_idx: Option<usize> = None;
    let mut end_idx: usize = lines.len();
    let mut fence = crate::fsutil::FenceState::default();

    for (idx, line) in lines.iter().enumerate() {
        if fence.step(line) {
            continue;
        }
        if let Some(h) = line.trim().strip_prefix("## ") {
            let h_clean = h.trim();
            if start_idx.is_none() && h_clean.eq_ignore_ascii_case(heading.trim()) {
                start_idx = Some(idx);
            } else if start_idx.is_some() {
                end_idx = idx;
                break;
            }
        }
    }

    let clean_body = new_content.trim();
    let mut out = String::from(prefix);
    if let Some(s) = start_idx {
        for line in &lines[..s] {
            out.push_str(line);
            out.push('\n');
        }
        out.push_str("## ");
        out.push_str(heading.trim());
        out.push_str("\n\n");
        if !clean_body.is_empty() {
            out.push_str(clean_body);
            out.push('\n');
        }
        if end_idx < lines.len() {
            out.push('\n');
            for line in &lines[end_idx..] {
                out.push_str(line);
                out.push('\n');
            }
        }
    } else {
        out.push_str(body.trim_end());
        if !out.ends_with('\n') && !out.is_empty() {
            out.push('\n');
        }
        out.push_str("\n## ");
        out.push_str(heading.trim());
        out.push_str("\n\n");
        if !clean_body.is_empty() {
            out.push_str(clean_body);
            out.push('\n');
        }
    }
    out
}

/// Extract fenced ```` ```autocrank-tool ```` JSON tool invocations for local servers/models
/// that ignore OpenAI `tools` definitions and emit plain-text tool calls.
fn extract_fenced_tool_calls(text: &str) -> Vec<ChatToolCall> {
    let mut calls = Vec::new();
    let lines: Vec<&str> = text.lines().collect();
    let mut i = 0usize;
    while i < lines.len() {
        let trimmed = lines[i].trim();
        let fence_marker = if let Some(rest) = trimmed.strip_prefix("```") {
            let lang = rest.trim().to_ascii_lowercase();
            if lang == "autocrank-tool" || lang == "autocrank_tool" {
                Some("```")
            } else {
                None
            }
        } else if let Some(rest) = trimmed.strip_prefix("~~~") {
            let lang = rest.trim().to_ascii_lowercase();
            if lang == "autocrank-tool" || lang == "autocrank_tool" {
                Some("~~~")
            } else {
                None
            }
        } else {
            None
        };
        if let Some(marker) = fence_marker {
            let mut body_lines = Vec::new();
            i += 1;
            while i < lines.len() && !lines[i].trim().starts_with(marker) {
                body_lines.push(lines[i]);
                i += 1;
            }
            let raw = body_lines.join("\n");
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(raw.trim()) {
                let name = val
                    .get("name")
                    .or_else(|| val.get("tool"))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_string();
                let args = val
                    .get("arguments")
                    .or_else(|| val.get("args"))
                    .cloned()
                    .unwrap_or_else(|| serde_json::json!({}));
                if !name.is_empty() {
                    let raw_arguments = args.to_string();
                    calls.push(ChatToolCall {
                        id: format!("fenced_{}", calls.len()),
                        name,
                        arguments: args,
                        raw_arguments,
                    });
                }
            }
        }
        i += 1;
    }
    calls
}

fn compact_history_if_needed(messages: &mut [ChatMessage]) {
    let total: usize = messages.iter().map(ChatMessage::approx_bytes).sum();
    if total <= HISTORY_COMPACT_BYTE_LIMIT || messages.len() <= 8 {
        return;
    }
    let keep_tail_start = messages.len().saturating_sub(6);
    for msg in &mut messages[2..keep_tail_start] {
        if msg.role == ChatRole::Tool && msg.content.len() > 400 {
            let preview: String = msg.content.chars().take(240).collect();
            msg.content = format!(
                "[compacted {} tool output: {} ... ({} bytes total)]",
                msg.tool_name.as_deref().unwrap_or("tool"),
                preview.replace('\n', " "),
                msg.content.len()
            );
        }
    }
}

fn tool_read_file(wt_dir: &Path, thread: &str, args: &serde_json::Value) -> Result<String> {
    let rel = args
        .get("path")
        .and_then(|v| v.as_str())
        .ok_or_else(|| anyhow!("read_file requires `path`"))?;
    let path = resolve_allowed_read_path(wt_dir, thread, rel)?;
    let raw = fs::read_to_string(&path).with_context(|| format!("failed reading `{rel}`"))?;
    let start_line = args
        .get("start_line")
        .and_then(|v| v.as_u64())
        .map(|n| n.max(1) as usize)
        .unwrap_or(1);
    let end_line = args
        .get("end_line")
        .and_then(|v| v.as_u64())
        .map(|n| n.max(1) as usize);
    let mut out = String::new();
    for (idx, line) in raw.lines().enumerate() {
        let ln = idx + 1;
        if ln < start_line {
            continue;
        }
        if end_line.is_some_and(|e| ln > e) {
            break;
        }
        out.push_str(&format!("{ln}: {line}\n"));
        if out.len() >= MAX_READ_BYTES {
            out.push_str("...[truncated]\n");
            break;
        }
    }
    Ok(out)
}

fn collect_searchable_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        let Ok(meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if meta.is_dir() {
            if p.file_name().and_then(|n| n.to_str()) == Some("notes") {
                continue;
            }
            collect_searchable_files(&p, out);
        } else if meta.is_file() {
            out.push(p);
        }
    }
}

fn tool_search_local(wt_dir: &Path, thread: &str, args: &serde_json::Value) -> Result<String> {
    let pattern = args
        .get("pattern")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow!("search_local requires non-empty `pattern`"))?;
    let needle = pattern.to_ascii_lowercase();
    let search_roots = if let Some(sub) = args
        .get("path")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        vec![resolve_allowed_read_path(wt_dir, thread, sub)?]
    } else {
        let mut roots = Vec::new();
        let td = wt_dir.join("threads").join(thread);
        if td.is_dir() {
            roots.push(td);
        }
        let ex = wt_dir.join("library").join("excerpts");
        if ex.is_dir() {
            roots.push(ex);
        }
        roots
    };

    let mut files = Vec::new();
    for r in search_roots {
        if r.is_file() {
            files.push(r);
        } else {
            collect_searchable_files(&r, &mut files);
        }
    }
    let wt_canon = wt_dir
        .canonicalize()
        .unwrap_or_else(|_| wt_dir.to_path_buf());
    let mut hits = Vec::new();
    for f in files {
        let Ok(text) = fs::read_to_string(&f) else {
            continue;
        };
        let rel = f
            .canonicalize()
            .ok()
            .and_then(|c| c.strip_prefix(&wt_canon).ok().map(Path::to_path_buf))
            .unwrap_or(f);
        for (idx, line) in text.lines().enumerate() {
            if line.to_ascii_lowercase().contains(&needle) {
                hits.push(format!("{}:{}: {}", rel.display(), idx + 1, line.trim()));
                if hits.len() >= MAX_SEARCH_MATCHES {
                    return Ok(hits.join("\n"));
                }
            }
        }
    }
    if hits.is_empty() {
        Ok("No matches found.".into())
    } else {
        Ok(hits.join("\n"))
    }
}

fn tool_patch_card(
    wt_dir: &Path,
    thread: &str,
    claim: &str,
    role: PromptRole,
    statement_locked: bool,
    args: &serde_json::Value,
) -> Result<String> {
    let card_rel = format!("threads/{thread}/cards/{claim}.md");
    let card_path = resolve_allowed_write_path(wt_dir, thread, claim, None, &card_rel)?;
    let mut text = fs::read_to_string(&card_path)
        .with_context(|| format!("target card `{thread}/{claim}` not found"))?;
    let mut edited = Vec::new();
    if let Some(stmt) = args.get("statement").and_then(|v| v.as_str()) {
        if statement_locked || role == PromptRole::Fix {
            bail!(
                "refusing to modify `## Statement` during `{}` or while `statement_locked = true`",
                if role == PromptRole::Fix {
                    "fix"
                } else {
                    "locked card"
                }
            );
        }
        text = replace_markdown_section(&text, "Statement", stmt);
        edited.push("Statement");
    }
    if let Some(proof) = args.get("proof").and_then(|v| v.as_str()) {
        text = replace_markdown_section(&text, "Proof", proof);
        edited.push("Proof");
    }
    if let Some(notes) = args.get("notes").and_then(|v| v.as_str()) {
        text = replace_markdown_section(&text, "Notes", notes);
        edited.push("Notes");
    }
    if edited.is_empty() {
        bail!("patch_card requires at least one of `statement`, `proof`, or `notes`");
    }
    atomic_write_bytes(&card_path, text.as_bytes())?;
    Ok(format!(
        "Updated {} section(s) in `{card_rel}`.",
        edited.join(", ")
    ))
}

/// Resolve and validate an initial card's `proof_file` once before the worker turn begins,
/// preventing in-turn frontmatter rewrites from expanding write scope to `cards/`, `notes/`,
/// `thread.toml`, or sibling threads.
fn pin_initial_proof_file(ws: &Workspace, thread: &str, claim: &str) -> Option<String> {
    let raw_pf = ws
        .threads
        .get(thread)?
        .claims
        .get(claim)?
        .frontmatter
        .proof_file
        .as_deref()?;
    validate_pinned_proof_file_rel(thread, raw_pf)
}

fn validate_pinned_proof_file_rel(thread: &str, raw_pf: &str) -> Option<String> {
    let trimmed = raw_pf.trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = if trimmed.starts_with(&format!("threads/{thread}/")) {
        trimmed.to_string()
    } else {
        format!("threads/{thread}/{}", trimmed.trim_start_matches("./"))
    };
    let parts = normalize_rel_components(&candidate).ok()?;
    if parts.len() < 3 || !parts[0].eq_ignore_ascii_case("threads") || parts[1] != thread {
        return None;
    }
    if ["cards", "notes", "thread.toml"]
        .iter()
        .any(|d| parts[2].eq_ignore_ascii_case(d))
    {
        return None;
    }
    Some(parts.join("/"))
}

fn verify_card_edit_invariants(
    before: &str,
    after: &str,
    statement_locked: bool,
    role: PromptRole,
) -> Result<()> {
    let (before_fm_raw, _) = crate::fsutil::split_toml_frontmatter_raw(before, "claim")?;
    let (after_fm_raw, _) = crate::fsutil::split_toml_frontmatter_raw(after, "claim")
        .context("edited card is missing valid TOML frontmatter")?;
    if before_fm_raw != after_fm_raw {
        bail!(
            "refusing to modify card TOML frontmatter from a native worker (frontmatter, checks, deps, and proof_file are immutable)"
        );
    }
    let (before_fm, before_body) = crate::workspace::split_frontmatter(before)?;
    let (after_fm, after_body) = crate::workspace::split_frontmatter(after)?;
    if statement_locked || role == PromptRole::Fix {
        let (before_stmt, _, _) =
            crate::workspace::split_body_sections_for_kind(&before_body, before_fm.kind);
        let (after_stmt, _, _) =
            crate::workspace::split_body_sections_for_kind(&after_body, after_fm.kind);
        if before_stmt.trim() != after_stmt.trim() {
            bail!(
                "refusing to modify `## Statement` during `{}` or while `statement_locked = true`",
                if role == PromptRole::Fix {
                    "fix"
                } else {
                    "locked card"
                }
            );
        }
    }
    Ok(())
}

fn is_target_card_rel(thread: &str, claim: &str, raw_rel: &str) -> bool {
    normalize_rel_components(raw_rel)
        .map(|parts| parts.join("/") == format!("threads/{thread}/cards/{claim}.md"))
        .unwrap_or(false)
}

async fn execute_native_tool(
    params: &NativeWorkerTurnParams<'_>,
    pinned_proof_file: Option<&str>,
    initial_statement_locked: bool,
    call: &ChatToolCall,
) -> Result<(String, bool)> {
    match call.name.as_str() {
        "read_file" => Ok((
            tool_read_file(params.wt_dir, params.thread, &call.arguments)?,
            false,
        )),
        "search_local" => Ok((
            tool_search_local(params.wt_dir, params.thread, &call.arguments)?,
            false,
        )),
        "patch_card" => Ok((
            tool_patch_card(
                params.wt_dir,
                params.thread,
                params.claim,
                params.role,
                initial_statement_locked,
                &call.arguments,
            )?,
            false,
        )),
        "edit_block" => {
            let rel = call
                .arguments
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("edit_block requires `path`"))?;
            let old_text = call
                .arguments
                .get("old_text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("edit_block requires `old_text`"))?;
            let new_text = call
                .arguments
                .get("new_text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("edit_block requires `new_text`"))?;
            let path = resolve_allowed_write_path(
                params.wt_dir,
                params.thread,
                params.claim,
                pinned_proof_file,
                rel,
            )?;
            let current = fs::read_to_string(&path)?;
            let matches = current.matches(old_text).count();
            if matches != 1 {
                bail!(
                    "edit_block expected exactly 1 occurrence of `old_text` in `{rel}`, found {matches}"
                );
            }
            let updated = current.replacen(old_text, new_text, 1);
            if is_target_card_rel(params.thread, params.claim, rel) {
                verify_card_edit_invariants(
                    &current,
                    &updated,
                    initial_statement_locked,
                    params.role,
                )?;
            }
            atomic_write_bytes(&path, updated.as_bytes())?;
            Ok((format!("Applied unique block edit to `{rel}`."), false))
        }
        "replace_section" => {
            let rel = call
                .arguments
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("replace_section requires `path`"))?;
            let heading = call
                .arguments
                .get("heading")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("replace_section requires `heading`"))?;
            let content = call
                .arguments
                .get("content")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("replace_section requires `content`"))?;
            let path = resolve_allowed_write_path(
                params.wt_dir,
                params.thread,
                params.claim,
                pinned_proof_file,
                rel,
            )?;
            let current = fs::read_to_string(&path)?;
            let updated = replace_markdown_section(&current, heading, content);
            if is_target_card_rel(params.thread, params.claim, rel) {
                verify_card_edit_invariants(
                    &current,
                    &updated,
                    initial_statement_locked,
                    params.role,
                )?;
            }
            atomic_write_bytes(&path, updated.as_bytes())?;
            Ok((
                format!("Replaced section `## {heading}` in `{rel}`."),
                false,
            ))
        }
        "write_file" => {
            let rel = call
                .arguments
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("write_file requires `path`"))?;
            let content = call
                .arguments
                .get("content")
                .and_then(|v| v.as_str())
                .ok_or_else(|| anyhow!("write_file requires `content`"))?;
            if is_target_card_rel(params.thread, params.claim, rel) {
                bail!(
                    "write_file cannot overwrite target card `{rel}` directly; use `patch_card`, `edit_block`, or `replace_section` so frontmatter and statement locks are preserved"
                );
            }
            let path = resolve_allowed_write_path(
                params.wt_dir,
                params.thread,
                params.claim,
                pinned_proof_file,
                rel,
            )?;
            atomic_write_bytes(&path, content.as_bytes())?;
            Ok((format!("Wrote {} bytes to `{rel}`.", content.len()), false))
        }
        "run_check" => {
            let ws = Workspace::load(params.wt_dir)?;
            let check_id = call
                .arguments
                .get("check_id")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let out = run_worker_dry_check(
                &ws,
                params.thread,
                params.claim,
                check_id,
                Some(params.step_timeout.min(Duration::from_secs(120))),
                params.cancel_rx.clone(),
            )
            .await?;
            Ok((out, false))
        }
        "precheck" => {
            let ws = Workspace::load(params.wt_dir)?;
            let ws_eval = evaluate_workspace(&ws);
            let td = ws
                .threads
                .get(params.thread)
                .ok_or_else(|| anyhow!("thread `{}` not found", params.thread))?;
            let te = ws_eval
                .threads
                .get(params.thread)
                .ok_or_else(|| anyhow!("thread evaluation for `{}` missing", params.thread))?;
            let report = run_referee_prechecks(&ws, td, te, params.claim);
            if report.blockers.is_empty() && report.warnings.is_empty() {
                Ok(("Precheck clean: 0 blockers, 0 warnings.".into(), false))
            } else {
                let mut lines = Vec::new();
                for b in &report.blockers {
                    lines.push(format!("[BLOCKER:{}] {}", b.code, b.message));
                }
                for w in &report.warnings {
                    lines.push(format!("[WARN:{}] {}", w.code, w.message));
                }
                Ok((lines.join("\n"), false))
            }
        }
        "finish" => {
            let summary = call
                .arguments
                .get("summary")
                .and_then(|v| v.as_str())
                .unwrap_or("Completed native worker turn.");
            Ok((format!("Finished: {summary}"), true))
        }
        other => bail!("unknown native worker tool `{other}`"),
    }
}

/// Run a complete bounded native HTTP worker turn (`Falsify`, `Develop`, or `Fix`) with
/// scoped tools, dual native/fenced protocol, compaction, and live `BudgetLedger` enforcement.
pub async fn run_native_worker_turn(
    params: NativeWorkerTurnParams<'_>,
) -> Result<NativeWorkerTurnResult> {
    let started = Instant::now();
    let initial_ws = Workspace::load(params.wt_dir)?;
    let pinned_proof_file = pin_initial_proof_file(&initial_ws, params.thread, params.claim);
    let initial_statement_locked = evaluate_workspace(&initial_ws)
        .card(params.thread, params.claim)
        .is_some_and(|s| s.statement_locked);
    let tools = native_dev_tools();
    let sys_prompt = native_worker_system_prompt(params.thread, params.claim, params.role);
    let mut messages = vec![
        ChatMessage::system(sys_prompt),
        ChatMessage::user(params.prompt),
    ];

    let configured_model = BudgetLedger::effective_driver_model(params.model, params.driver);
    let mut requests: Vec<TokenUsage> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut policy_flags: Vec<String> = vec!["native_http_worker".into()];
    let mut resolved_model: Option<String> = params.model.map(str::to_string);
    let mut harness = "api:http_native".to_string();
    let mut final_text = String::new();
    let mut reasoning_parts: Vec<String> = Vec::new();
    let mut last_finish_reason: Option<String> = None;
    let mut send_native_tools = true;

    let build_inv = |text: String,
                     reqs: Vec<TokenUsage>,
                     model: Option<String>,
                     h: String,
                     warns: Vec<String>,
                     flags: Vec<String>,
                     fr: Option<String>,
                     rparts: Vec<String>| DriverInvocation {
        text,
        requests: reqs,
        model,
        harness: h,
        wall_ms: started.elapsed().as_millis() as u64,
        warnings: warns,
        policy_flags: flags,
        finish_reason: fr,
        executed_tool_calls: Vec::new(),
        denied_tool_calls: Vec::new(),
        reasoning_text: (!rparts.is_empty()).then(|| rparts.join("\n\n")),
        #[cfg(test)]
        raw_stdout: None,
    };

    for turn in 1..=DEFAULT_NATIVE_DEV_MAX_TURNS {
        if params.cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
            return Ok(NativeWorkerTurnResult::Cancelled(build_inv(
                final_text,
                requests,
                resolved_model,
                harness,
                warnings,
                policy_flags,
                last_finish_reason,
                reasoning_parts,
            )));
        }
        if let Some(budget) = params.budget
            && let Some(reason) = budget.exhausted_reason()
        {
            return Ok(NativeWorkerTurnResult::BudgetExhausted {
                invocation: build_inv(
                    final_text,
                    requests,
                    resolved_model,
                    harness,
                    warnings,
                    policy_flags,
                    last_finish_reason,
                    reasoning_parts,
                ),
                reason,
            });
        }

        compact_history_if_needed(&mut messages);

        let turn_opts = InvokeOptions {
            role: DriverRole::Dev,
            model: params.model.map(str::to_string),
            effort: Some(params.effort),
            no_session_persistence: true,
            cook_worker: true,
            system_prompt: None,
            allow_prompt_caching: false,
            allow_api_billing: params.allow_api_billing,
        };
        let active_tools: &[ChatToolDef] = if send_native_tools { &tools } else { &[] };
        let resp = match invoke_http_chat_turn(
            params.driver,
            &messages,
            active_tools,
            &turn_opts,
            params.cancel_rx.clone(),
        )
        .await
        {
            Ok(r) => r,
            Err(_) if params.cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) => {
                return Ok(NativeWorkerTurnResult::Cancelled(build_inv(
                    final_text,
                    requests,
                    resolved_model,
                    harness,
                    warnings,
                    policy_flags,
                    last_finish_reason,
                    reasoning_parts,
                )));
            }
            Err(e) => {
                if !requests.is_empty() {
                    return Ok(NativeWorkerTurnResult::DriverError {
                        invocation: build_inv(
                            final_text,
                            requests,
                            resolved_model,
                            harness,
                            warnings,
                            policy_flags,
                            last_finish_reason,
                            reasoning_parts,
                        ),
                        error: e,
                    });
                }
                return Err(e);
            }
        };

        harness = resp.harness;
        if let Some(m) = resp.model {
            resolved_model = Some(m);
        }
        last_finish_reason = resp.finish_reason;
        if let Some(r) = resp.reasoning_text
            && !r.trim().is_empty()
        {
            reasoning_parts.push(r);
        }
        if resp.native_tools_rejected {
            send_native_tools = false;
        }
        for w in resp.warnings {
            if !warnings.contains(&w) {
                warnings.push(w);
            }
        }
        for f in resp.policy_flags {
            if !policy_flags.contains(&f) {
                policy_flags.push(f);
            }
        }

        if let Some(ref u) = resp.usage {
            requests.push(u.clone());
        }
        if let Some(budget) = params.budget {
            let slice: &[TokenUsage] = resp.usage.as_slice();
            if !slice.is_empty() || budget.has_active_cap() {
                let (_, exhausted) = budget.record_usage(
                    resolved_model.as_deref(),
                    configured_model.as_deref(),
                    slice,
                );
                if let Some(reason) = exhausted {
                    final_text = resp.content;
                    return Ok(NativeWorkerTurnResult::BudgetExhausted {
                        invocation: build_inv(
                            final_text,
                            requests,
                            resolved_model,
                            harness,
                            warnings,
                            policy_flags,
                            last_finish_reason,
                            reasoning_parts,
                        ),
                        reason,
                    });
                }
            }
        }

        let mut calls = resp.tool_calls;
        let used_fenced_fallback = calls.is_empty() && !resp.content.is_empty();
        if used_fenced_fallback {
            calls = extract_fenced_tool_calls(&resp.content);
            if !calls.is_empty() && !policy_flags.iter().any(|f| f == "fenced_tool_fallback") {
                policy_flags.push("fenced_tool_fallback".into());
            }
        }

        final_text = resp.content.clone();
        messages.push(ChatMessage::assistant_with_blocks(
            resp.content,
            if used_fenced_fallback {
                Vec::new()
            } else {
                calls.clone()
            },
            resp.provider_blocks,
        ));

        if calls.is_empty() {
            break;
        }

        let mut finished = false;
        let mut fenced_feedback = Vec::new();
        for call in &calls {
            if let Some(tx) = params.log_tx {
                let _ = tx.send(format!(
                    "[cook:native:{}:t{turn}] tool `{}`",
                    params.driver_name, call.name
                ));
            }
            let (result_text, is_done) = match execute_native_tool(
                &params,
                pinned_proof_file.as_deref(),
                initial_statement_locked,
                call,
            )
            .await
            {
                Ok(pair) => pair,
                Err(e) => (format!("TOOL ERROR ({}): {e}", call.name), false),
            };
            if is_done {
                finished = true;
            }
            if used_fenced_fallback {
                fenced_feedback.push(format!("[tool_result:{}]\n{result_text}", call.name));
            } else {
                messages.push(ChatMessage::tool_result(
                    call.id.clone(),
                    call.name.clone(),
                    result_text,
                ));
            }
        }
        if used_fenced_fallback && !fenced_feedback.is_empty() {
            messages.push(ChatMessage::user(fenced_feedback.join("\n\n")));
        }
        if finished {
            break;
        }
    }

    Ok(NativeWorkerTurnResult::Completed(build_inv(
        final_text,
        requests,
        resolved_model,
        harness,
        warnings,
        policy_flags,
        last_finish_reason,
        reasoning_parts,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_guard_blocks_evidence_git_sibling_and_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path();
        fs::create_dir_all(wt.join("threads/main/cards")).unwrap();
        fs::create_dir_all(wt.join("threads/main/checks")).unwrap();
        fs::create_dir_all(wt.join("threads/other/cards")).unwrap();
        fs::create_dir_all(wt.join(".evidence/main")).unwrap();
        fs::write(wt.join("threads/main/cards/c1.md"), "ok").unwrap();
        fs::write(wt.join("threads/other/cards/c2.md"), "secret").unwrap();
        fs::write(wt.join(".evidence/main/c1.json"), "{}").unwrap();

        assert!(resolve_allowed_read_path(wt, "main", "threads/main/cards/c1.md").is_ok());
        assert!(resolve_allowed_read_path(wt, "main", "threads").is_err());
        assert!(resolve_allowed_read_path(wt, "main", ".evidence/main/c1.json").is_err());
        assert!(resolve_allowed_read_path(wt, "main", ".EVIDENCE/main/c1.json").is_err());
        assert!(resolve_allowed_read_path(wt, "main", "threads/other/cards/c2.md").is_err());
        assert!(resolve_allowed_read_path(wt, "main", "Threads/other/cards/c2.md").is_err());
        assert!(resolve_allowed_read_path(wt, "main", "threads/main/Notes/x.md").is_err());
        assert!(resolve_allowed_read_path(wt, "main", "../outside.txt").is_err());
        assert!(
            tool_search_local(
                wt,
                "main",
                &serde_json::json!({"pattern": "secret", "path": "threads"})
            )
            .is_err()
        );
        assert_eq!(
            validate_pinned_proof_file_rel("main", "notes/secret.md"),
            None
        );
        assert_eq!(
            validate_pinned_proof_file_rel("main", "cards/other.md"),
            None
        );
        assert_eq!(validate_pinned_proof_file_rel("main", "thread.toml"), None);
        assert_eq!(
            validate_pinned_proof_file_rel("main", "proofs/c1.md").as_deref(),
            Some("threads/main/proofs/c1.md")
        );

        let before_card = "+++\ntitle = \"Demo\"\n+++\n\n## Statement\n\nS1.\n\n## Proof\n\nP1.\n";
        let changed_fm = "+++\ntitle = \"Demo\"\nproof_file = \"notes/x.md\"\n+++\n\n## Statement\n\nS1.\n\n## Proof\n\nP1.\n";
        let changed_stmt = "+++\ntitle = \"Demo\"\n+++\n\n## Statement\n\nS2.\n\n## Proof\n\nP1.\n";
        let changed_proof =
            "+++\ntitle = \"Demo\"\n+++\n\n## Statement\n\nS1.\n\n## Proof\n\nP2.\n";
        assert!(
            verify_card_edit_invariants(before_card, changed_fm, false, PromptRole::Develop)
                .is_err()
        );
        assert!(
            verify_card_edit_invariants(before_card, changed_stmt, true, PromptRole::Develop)
                .is_err()
        );
        assert!(
            verify_card_edit_invariants(before_card, changed_stmt, false, PromptRole::Fix).is_err()
        );
        assert!(
            verify_card_edit_invariants(before_card, changed_proof, true, PromptRole::Fix).is_ok()
        );

        assert!(
            resolve_allowed_write_path(wt, "main", "c1", None, "threads/main/cards/c1.md").is_ok()
        );
        assert!(
            resolve_allowed_write_path(wt, "main", "c1", None, "threads/main/checks/test.py")
                .is_ok()
        );
        assert!(
            resolve_allowed_write_path(wt, "main", "c1", None, "threads/main/cards/other.md")
                .is_err()
        );
        assert!(
            resolve_allowed_write_path(wt, "main", "c1", None, ".evidence/main/c1.json").is_err()
        );
        fs::create_dir_all(wt.join(".git")).unwrap();
        fs::write(wt.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
        assert!(resolve_allowed_read_path(wt, "main", ".git/HEAD").is_err());
        assert!(resolve_allowed_write_path(wt, "main", "c1", None, ".git/HEAD").is_err());
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let outside = tempfile::tempdir().unwrap();
            let outside_file = outside.path().join("escape.txt");
            fs::write(&outside_file, "secret").unwrap();
            symlink(&outside_file, wt.join("threads/main/checks/escape.py")).unwrap();
            symlink(
                wt.join("threads/other/cards/c2.md"),
                wt.join("threads/main/checks/in_wt_link.py"),
            )
            .unwrap();
            assert!(
                resolve_allowed_read_path(wt, "main", "threads/main/checks/escape.py").is_err()
            );
            assert!(
                resolve_allowed_read_path(wt, "main", "threads/main/checks/in_wt_link.py").is_err()
            );
            assert!(
                resolve_allowed_write_path(wt, "main", "c1", None, "threads/main/checks/escape.py")
                    .is_err()
            );
            assert!(
                resolve_allowed_write_path(
                    wt,
                    "main",
                    "c1",
                    None,
                    "threads/main/checks/in_wt_link.py"
                )
                .is_err()
            );
        }
    }

    #[test]
    fn extract_fenced_tool_calls_parses_commonmark_blocks() {
        let raw = "Let me edit the proof.\n```autocrank-tool\n{\"name\": \"patch_card\", \"arguments\": {\"proof\": \"QED.\"}}\n```\n";
        let calls = extract_fenced_tool_calls(raw);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "patch_card");
        assert_eq!(calls[0].arguments["proof"], "QED.");
    }

    #[test]
    fn replace_markdown_section_preserves_frontmatter_and_other_sections() {
        let doc = "+++\ntitle = \"Demo\"\n+++\n\n## Statement\n\nS1.\n\n## Proof\n\nOld.\n\n## Notes\n\nKeep me.\n";
        let updated = replace_markdown_section(doc, "Proof", "New proof body.");
        assert!(updated.contains("title = \"Demo\""));
        assert!(updated.contains("## Statement\n\nS1."));
        assert!(updated.contains("## Proof\n\nNew proof body."));
        assert!(updated.contains("## Notes\n\nKeep me."));
        assert!(!updated.contains("Old."));
    }
}
