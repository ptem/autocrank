use crate::library::{parse_source_ref, resolve_excerpt_context_ref};
use crate::merkle::{CardKey, compute_next_frontier, evaluate_workspace, parse_card_ref};
use crate::model::*;
use crate::prechecks::run_referee_prechecks;
use crate::workspace::{Workspace, find_executable, safe_join};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{broadcast, watch};

const MAX_INLINED_CHECK_BYTES: usize = 20_480;
const MAX_INLINED_PROOF_FILE_BYTES: usize = 32_768;

/// Set in child CLI driver environments launched by `cook`/`swarm` workers.
/// When `"1"`, `autocrank run-check` executes bound checks in dry-run mode (without mutating
/// `.evidence/`) and `autocrank referee run`/`record` exit cleanly with instructions to let the
/// harness run bound checks and a fresh blind referee after the worker exits.
pub const COOK_WORKER_ENV: &str = "AUTOCRANK_COOK_WORKER";

pub const REFEREE_SYSTEM_PROMPT: &str = "You are a blind, adversarial mathematical referee auditing a single self-contained claim packet. Do NOT attempt to invoke tools, read files, or inspect external context—everything you need is inlined in the user prompt. Report only concrete mathematical errors, logical gaps, unverified or mismatched excerpts, and deficient check scripts, and end with the exact fenced `autocrank-verdict` block.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DriverRole {
    Referee,
    Dev,
    #[default]
    Other,
}

#[derive(Debug, Clone, Default)]
pub struct InvokeOptions {
    pub role: DriverRole,
    pub model: Option<String>,
    pub effort: Option<EffortLevel>,
    pub no_session_persistence: bool,
    /// When `true`, export `AUTOCRANK_COOK_WORKER=1` into CLI child processes so worker-invoked
    /// `autocrank run-check` runs dry-run and `autocrank referee run/record` skip cleanly.
    pub cook_worker: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
}

impl TokenUsage {
    pub fn is_zero(&self) -> bool {
        self.input_tokens == 0
            && self.cache_write_tokens == 0
            && self.cache_read_tokens == 0
            && self.output_tokens == 0
    }
}

#[derive(Debug, Clone)]
pub struct DriverInvocation {
    pub text: String,
    pub requests: Vec<TokenUsage>,
    pub model: Option<String>,
    pub harness: String,
    pub wall_ms: u64,
    pub warnings: Vec<String>,
    pub policy_flags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedCli {
    pub bin: String,
    pub args: Vec<String>,
    pub env_overrides: Vec<(String, String)>,
    pub harness: String,
    pub warnings: Vec<String>,
    pub policy_flags: Vec<String>,
    pub stdin_prompt: bool,
    pub stdin_stream_json: bool,
}

pub fn detect_cli_family(bin: &str) -> &'static str {
    let base = Path::new(bin)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(bin)
        .to_ascii_lowercase();
    let stem = base.strip_suffix(".exe").unwrap_or(&base);
    match stem {
        "claude" => "claude",
        "codex" => "codex",
        "gemini" => "gemini",
        "agy" => "agy",
        _ => "custom",
    }
}

fn has_cli_flag(args: &[String], flag: &str) -> bool {
    let eq_prefix = format!("{flag}=");
    args.iter().any(|a| a == flag || a.starts_with(&eq_prefix))
}

fn cli_flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let eq_prefix = format!("{flag}=");
    for (i, a) in args.iter().enumerate() {
        if let Some(rest) = a.strip_prefix(&eq_prefix) {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        } else if a == flag
            && let Some(next) = args.get(i + 1)
        {
            let trimmed = next.trim();
            if !trimmed.is_empty() {
                return Some(trimmed);
            }
        }
    }
    None
}

/// Returns `true` when an `agy` model ID already encodes its thinking tier as a suffix
/// (e.g. `gemini-4-neon-xhigh`, `gemini-3.8-flash-low`), so passing a separate `--effort` flag
/// would conflict with or silently downgrade the user's chosen model variant.
pub fn agy_model_has_baked_effort(model: &str) -> bool {
    let low = model.trim().to_ascii_lowercase();
    ["-low", "-medium", "-high", "-xhigh", "-max"]
        .iter()
        .any(|suf| low.ends_with(suf))
}

/// Returns `true` when `agy` rejects a separate `--effort` flag for `model` — either because
/// the slug already bakes its effort tier (`*-low`, `*-high`, `*-xhigh`, etc.) or because the
/// model family (`*-flash`, `*orchestrator*`) does not expose a configurable `--effort` knob.
pub fn agy_model_disallows_effort_flag(model: &str) -> bool {
    let low = model.trim().to_ascii_lowercase();
    agy_model_has_baked_effort(&low) || low.ends_with("-flash") || low.contains("orchestrator")
}

fn insert_before_trailing_dash(args: &mut Vec<String>, extra: &[String]) {
    if args.last().is_some_and(|a| a == "-") {
        let pos = args.len() - 1;
        for (i, item) in extra.iter().enumerate() {
            args.insert(pos + i, item.clone());
        }
    } else {
        args.extend(extra.iter().cloned());
    }
}

/// Returns a concise description of the non-interactive permission flag `autocrank` will inject
/// for `cfg` in `DriverRole::Dev` mode, or `None` when the driver does not receive an auto-injected
/// permission flag (HTTP APIs, generic/custom scripts, or CLIs where the user already pinned
/// explicit permission flags in `drivers.toml`).
pub fn dev_driver_unattended_flag_description(cfg: &DriverConfig) -> Option<&'static str> {
    let DriverConfig::Cli { cmd, .. } = cfg else {
        return None;
    };
    let (bin, base_args) = cmd.split_first()?;
    let args: Vec<String> = base_args.to_vec();
    match detect_cli_family(bin) {
        "claude" => {
            if has_cli_flag(&args, "--dangerously-skip-permissions")
                || has_cli_flag(&args, "--permission-mode")
                || has_cli_flag(&args, "--allowedTools")
                || has_cli_flag(&args, "--allowed-tools")
            {
                None
            } else {
                Some("claude --dangerously-skip-permissions")
            }
        }
        "agy" => {
            if has_cli_flag(&args, "--dangerously-skip-permissions")
                || has_cli_flag(&args, "--mode")
            {
                None
            } else {
                Some("agy --dangerously-skip-permissions")
            }
        }
        "codex" => {
            if has_cli_flag(&args, "--sandbox")
                || has_cli_flag(&args, "-s")
                || has_cli_flag(&args, "--full-auto")
                || has_cli_flag(&args, "--dangerously-bypass-approvals-and-sandbox")
            {
                None
            } else {
                Some("codex --sandbox workspace-write")
            }
        }
        "gemini" => {
            if has_cli_flag(&args, "--approval-mode")
                || has_cli_flag(&args, "--yolo")
                || has_cli_flag(&args, "-y")
            {
                None
            } else {
                Some("gemini --approval-mode yolo")
            }
        }
        _ => None,
    }
}

/// Build the exact CLI argv, environment overrides, warnings, and policy flags for a driver call.
/// Keeps Claude Code referees locked down (zero tools, strict MCP, no setting sources, short
/// system prompt, JSON output, `DISABLE_PROMPT_CACHING=1`) while keeping dev/fixer sessions
/// tool-enabled and prompt-cached. Never passes `--bare` (which breaks Pro/Max OAuth subscriptions).
pub fn prepare_cli_invocation(
    cmd: &[String],
    stdin_prompt: bool,
    opts: &InvokeOptions,
    anthropic_api_key_set: bool,
) -> Result<PreparedCli> {
    let (bin, base_args) = cmd
        .split_first()
        .ok_or_else(|| anyhow!("driver CLI command is empty"))?;
    let family = detect_cli_family(bin);
    let mut args: Vec<String> = base_args.to_vec();
    let mut env_overrides: Vec<(String, String)> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut policy_flags: Vec<String> = Vec::new();
    let mut stdin_stream_json = false;

    match family {
        "claude" => {
            if anthropic_api_key_set {
                warnings.push(
                    "ANTHROPIC_API_KEY is exported in this shell — `claude` will bill your Anthropic API key instead of your Claude Pro/Max subscription. Unset ANTHROPIC_API_KEY to use subscription OAuth.".into(),
                );
                policy_flags.push("anthropic_api_key_env_set".into());
            }
            match opts.role {
                DriverRole::Referee => {
                    if !has_cli_flag(&args, "-p") && !has_cli_flag(&args, "--print") {
                        args.push("-p".into());
                    }
                    if !has_cli_flag(&args, "--tools") {
                        args.push("--tools".into());
                        args.push(String::new());
                        policy_flags.push("tools_disabled".into());
                    }
                    if !has_cli_flag(&args, "--strict-mcp-config") {
                        args.push("--strict-mcp-config".into());
                        policy_flags.push("strict_mcp".into());
                    }
                    if !has_cli_flag(&args, "--disable-slash-commands") {
                        args.push("--disable-slash-commands".into());
                        policy_flags.push("slash_commands_disabled".into());
                    }
                    if !has_cli_flag(&args, "--setting-sources") {
                        args.push("--setting-sources".into());
                        args.push(String::new());
                        policy_flags.push("setting_sources_empty".into());
                    }
                    if !has_cli_flag(&args, "--system-prompt") {
                        args.push("--system-prompt".into());
                        args.push(REFEREE_SYSTEM_PROMPT.into());
                    }
                    if !has_cli_flag(&args, "--output-format") {
                        args.push("--output-format".into());
                        args.push("json".into());
                    }
                    if opts.no_session_persistence
                        && !has_cli_flag(&args, "--no-session-persistence")
                    {
                        args.push("--no-session-persistence".into());
                        policy_flags.push("no_session_persistence".into());
                    }
                    env_overrides.push(("DISABLE_PROMPT_CACHING".into(), "1".into()));
                    policy_flags.push("disable_prompt_caching".into());
                    policy_flags.push("locked_down_referee".into());
                }
                DriverRole::Dev => {
                    if !has_cli_flag(&args, "-p") && !has_cli_flag(&args, "--print") {
                        args.push("-p".into());
                    }
                    if !has_cli_flag(&args, "--strict-mcp-config") {
                        args.push("--strict-mcp-config".into());
                        policy_flags.push("strict_mcp".into());
                    }
                    if !has_cli_flag(&args, "--dangerously-skip-permissions")
                        && !has_cli_flag(&args, "--permission-mode")
                        && !has_cli_flag(&args, "--allowedTools")
                        && !has_cli_flag(&args, "--allowed-tools")
                    {
                        args.push("--dangerously-skip-permissions".into());
                        policy_flags.push("dangerously_skip_permissions".into());
                    }
                    if !has_cli_flag(&args, "--output-format") {
                        args.push("--output-format".into());
                        args.push("stream-json".into());
                        if !has_cli_flag(&args, "--verbose") {
                            args.push("--verbose".into());
                        }
                    }
                }
                DriverRole::Other => {}
            }
            if let Some(ref m) = opts.model
                && !m.trim().is_empty()
                && !has_cli_flag(&args, "--model")
            {
                args.push("--model".into());
                args.push(m.trim().to_string());
            }
            if let Some(e) = opts.effort
                && !has_cli_flag(&args, "--effort")
            {
                args.push("--effort".into());
                args.push(e.as_str().into());
            }
        }
        "codex" => {
            if opts.role == DriverRole::Referee {
                if !has_cli_flag(&args, "--sandbox") && !has_cli_flag(&args, "-s") {
                    insert_before_trailing_dash(
                        &mut args,
                        &["--sandbox".into(), "read-only".into()],
                    );
                    policy_flags.push("sandbox_read_only".into());
                }
                if !has_cli_flag(&args, "--skip-git-repo-check") {
                    insert_before_trailing_dash(&mut args, &["--skip-git-repo-check".into()]);
                    policy_flags.push("skip_git_repo_check".into());
                }
            } else if opts.role == DriverRole::Dev
                && !has_cli_flag(&args, "--sandbox")
                && !has_cli_flag(&args, "-s")
                && !has_cli_flag(&args, "--full-auto")
                && !has_cli_flag(&args, "--dangerously-bypass-approvals-and-sandbox")
            {
                insert_before_trailing_dash(
                    &mut args,
                    &["--sandbox".into(), "workspace-write".into()],
                );
                policy_flags.push("sandbox_workspace_write".into());
            }
            if let Some(ref m) = opts.model
                && !m.trim().is_empty()
                && !has_cli_flag(&args, "-m")
                && !has_cli_flag(&args, "--model")
            {
                insert_before_trailing_dash(&mut args, &["-m".into(), m.trim().to_string()]);
            }
            if let Some(e) = opts.effort
                && !args.iter().any(|a| a.contains("model_reasoning_effort"))
            {
                let val = match e {
                    EffortLevel::Low => "low",
                    EffortLevel::Medium => "medium",
                    EffortLevel::High | EffortLevel::Max => "high",
                };
                insert_before_trailing_dash(
                    &mut args,
                    &["-c".into(), format!("model_reasoning_effort=\"{val}\"")],
                );
            }
        }
        "gemini" => {
            if let Some(ref m) = opts.model
                && !m.trim().is_empty()
                && !has_cli_flag(&args, "-m")
                && !has_cli_flag(&args, "--model")
            {
                args.push("-m".into());
                args.push(m.trim().to_string());
            }
            if opts.role == DriverRole::Referee && !has_cli_flag(&args, "--output-format") {
                args.push("--output-format".into());
                args.push("json".into());
                policy_flags.push("json_output".into());
            } else if opts.role == DriverRole::Dev
                && !has_cli_flag(&args, "--approval-mode")
                && !has_cli_flag(&args, "--yolo")
                && !has_cli_flag(&args, "-y")
            {
                args.push("--approval-mode".into());
                args.push("yolo".into());
                policy_flags.push("approval_mode_yolo".into());
            }
        }
        "agy" => {
            // Backward compatibility: older drivers.toml configs used `["agy", "-p"]` with
            // `stdin_prompt = true`, but `agy -p` requires a prompt argument. Strip a bare
            // trailing `-p`/`--print`/`--prompt` and switch to documented NDJSON stdin mode.
            if stdin_prompt
                && args
                    .last()
                    .is_some_and(|a| matches!(a.as_str(), "-p" | "--print" | "--prompt"))
            {
                args.pop();
            }
            if stdin_prompt {
                if !has_cli_flag(&args, "--input-format") {
                    args.push("--input-format".into());
                    args.push("stream-json".into());
                }
                if !has_cli_flag(&args, "--output-format") {
                    args.push("--output-format".into());
                    args.push("stream-json".into());
                }
                if args
                    .windows(2)
                    .any(|w| w[0] == "--input-format" && w[1] == "stream-json")
                    || args.iter().any(|a| a == "--input-format=stream-json")
                {
                    stdin_stream_json = true;
                    policy_flags.push("stream_json_io".into());
                }
            }
            match opts.role {
                DriverRole::Referee => {
                    if !has_cli_flag(&args, "--disable-slash-commands") {
                        args.push("--disable-slash-commands".into());
                        policy_flags.push("slash_commands_disabled".into());
                    }
                }
                DriverRole::Dev => {
                    if !has_cli_flag(&args, "--dangerously-skip-permissions")
                        && !has_cli_flag(&args, "--mode")
                    {
                        args.push("--dangerously-skip-permissions".into());
                        policy_flags.push("dangerously_skip_permissions".into());
                    }
                }
                DriverRole::Other => {}
            }
            if let Some(ref m) = opts.model
                && !m.trim().is_empty()
                && !has_cli_flag(&args, "--model")
            {
                args.push("--model".into());
                args.push(m.trim().to_string());
            }
            let effective_model = opts
                .model
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| cli_flag_value(&args, "--model"));
            if let Some(e) = opts.effort
                && !has_cli_flag(&args, "--effort")
                && !effective_model.is_some_and(agy_model_disallows_effort_flag)
            {
                args.push("--effort".into());
                args.push(e.as_str().into());
            }
        }
        _ => {}
    }

    if opts.cook_worker {
        env_overrides.push((COOK_WORKER_ENV.into(), "1".into()));
        policy_flags.push("cook_worker_env".into());
    }

    Ok(PreparedCli {
        bin: bin.clone(),
        args,
        env_overrides,
        harness: format!("cli:{family}"),
        warnings,
        policy_flags,
        stdin_prompt,
        stdin_stream_json,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCliOutput {
    pub text: String,
    pub usage: Option<TokenUsage>,
    pub model: Option<String>,
}

fn extract_claude_usage(v: &serde_json::Value) -> Option<TokenUsage> {
    if let Some(u) = v.get("usage").and_then(|x| x.as_object()) {
        let usage = TokenUsage {
            input_tokens: u.get("input_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
            cache_write_tokens: u
                .get("cache_creation_input_tokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0),
            cache_read_tokens: u
                .get("cache_read_input_tokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0),
            output_tokens: u.get("output_tokens").and_then(|x| x.as_u64()).unwrap_or(0),
        };
        if !usage.is_zero() {
            return Some(usage);
        }
    }
    if let Some(mu) = v.get("modelUsage").and_then(|x| x.as_object()) {
        let mut total = TokenUsage::default();
        for entry in mu.values() {
            total.input_tokens += entry
                .get("inputTokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            total.cache_write_tokens += entry
                .get("cacheCreationInputTokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            total.cache_read_tokens += entry
                .get("cacheReadInputTokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            total.output_tokens += entry
                .get("outputTokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
        }
        if !total.is_zero() {
            return Some(total);
        }
    }
    None
}

fn extract_gemini_usage(v: &serde_json::Value) -> (Option<TokenUsage>, Option<String>) {
    let Some(models) = v
        .get("stats")
        .and_then(|s| s.get("models"))
        .and_then(|m| m.as_object())
    else {
        return (None, None);
    };
    let mut total = TokenUsage::default();
    let mut first_model = None;
    for (name, entry) in models {
        if first_model.is_none() {
            first_model = Some(name.clone());
        }
        if let Some(toks) = entry.get("tokens") {
            let prompt = toks.get("prompt").and_then(|x| x.as_u64()).unwrap_or(0);
            let cached = toks.get("cached").and_then(|x| x.as_u64()).unwrap_or(0);
            let out = toks.get("candidates").and_then(|x| x.as_u64()).unwrap_or(0)
                + toks.get("thoughts").and_then(|x| x.as_u64()).unwrap_or(0);
            total.input_tokens += prompt.saturating_sub(cached);
            total.cache_read_tokens += cached;
            total.output_tokens += out;
        }
    }
    let usage = if total.is_zero() { None } else { Some(total) };
    (usage, first_model)
}

fn extract_agy_usage(v: &serde_json::Value) -> Option<TokenUsage> {
    let u = v.get("usage")?;
    let input = u.get("input_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
    let cache_write = u
        .get("cache_write_tokens")
        .or_else(|| u.get("cache_creation_input_tokens"))
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let cache_read = u
        .get("cache_read_tokens")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    // `agy` reports `input_tokens` already excluding `cache_read_tokens` (verified: on cached
    // turns `input_tokens < cache_read_tokens` and `input_tokens + output_tokens == total_tokens`),
    // and already includes `thinking_tokens` inside `output_tokens`.
    let output = u.get("output_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
    let usage = TokenUsage {
        input_tokens: input,
        cache_write_tokens: cache_write,
        cache_read_tokens: cache_read,
        output_tokens: output,
    };
    if usage.is_zero() { None } else { Some(usage) }
}

/// Parse structured JSON stdout from `claude -p --output-format json`, `gemini --output-format json`,
/// or `agy --output-format stream-json|json`, falling back seamlessly to plain raw stdout for other
/// CLIs or custom mock scripts.
pub fn parse_cli_json_output(raw: &str) -> Result<ParsedCliOutput> {
    let trimmed = raw.trim();
    let parsed_lines: Vec<serde_json::Value> = trimmed
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        .collect();
    let candidate = serde_json::from_str::<serde_json::Value>(trimmed)
        .ok()
        .or_else(|| {
            parsed_lines
                .iter()
                .rev()
                .find(|v| {
                    v.get("event").and_then(|e| e.as_str()) == Some("result")
                        || v.get("result").is_some()
                        || v.get("response").is_some()
                })
                .cloned()
        });

    if let Some(v) = candidate {
        if v.get("is_error").and_then(|x| x.as_bool()) == Some(true) {
            let msg = v
                .get("result")
                .and_then(|x| x.as_str())
                .unwrap_or("unknown CLI JSON error");
            bail!("CLI driver returned error: {msg}");
        }
        // Antigravity (`agy --output-format stream-json`) terminal event:
        // {"event":"result","result":{"status":"SUCCESS","response":"...","usage":{...}}}
        if let Some(res_obj) = v.get("result").and_then(|x| x.as_object()) {
            if let Some(status) = res_obj.get("status").and_then(|x| x.as_str())
                && !status.eq_ignore_ascii_case("SUCCESS")
            {
                let msg = res_obj
                    .get("error")
                    .and_then(|x| x.as_str())
                    .or_else(|| res_obj.get("response").and_then(|x| x.as_str()))
                    .unwrap_or("unknown agy CLI error");
                bail!("CLI driver returned error ({status}): {msg}");
            }
            if let Some(resp_text) = res_obj.get("response").and_then(|x| x.as_str()) {
                let res_val = serde_json::Value::Object(res_obj.clone());
                let usage = extract_agy_usage(&res_val);
                let model = res_obj
                    .get("model")
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_string())
                    .or_else(|| {
                        parsed_lines.iter().find_map(|ln| {
                            ln.get("init")
                                .and_then(|i| i.get("model"))
                                .and_then(|m| m.as_str())
                                .or_else(|| ln.get("model").and_then(|m| m.as_str()))
                                .map(|s| s.to_string())
                        })
                    });
                return Ok(ParsedCliOutput {
                    text: resp_text.to_string(),
                    usage,
                    model,
                });
            }
        }
        if let Some(res_text) = v.get("result").and_then(|x| x.as_str()) {
            let model = v
                .get("modelUsage")
                .and_then(|x| x.as_object())
                .and_then(|m| m.keys().next().cloned())
                .or_else(|| {
                    parsed_lines.iter().find_map(|ln| {
                        ln.get("model")
                            .and_then(|m| m.as_str())
                            .map(|s| s.to_string())
                    })
                });
            let usage = extract_claude_usage(&v);
            return Ok(ParsedCliOutput {
                text: res_text.to_string(),
                usage,
                model,
            });
        }
        if let Some(status) = v.get("status").and_then(|x| x.as_str())
            && !status.eq_ignore_ascii_case("SUCCESS")
        {
            let msg = v
                .get("error")
                .and_then(|x| x.as_str())
                .or_else(|| v.get("response").and_then(|x| x.as_str()))
                .unwrap_or("unknown CLI JSON error");
            bail!("CLI driver returned error ({status}): {msg}");
        }
        if let Some(resp_text) = v.get("response").and_then(|x| x.as_str()) {
            let (gem_usage, gem_model) = extract_gemini_usage(&v);
            let usage = gem_usage.or_else(|| extract_agy_usage(&v));
            let model = gem_model.or_else(|| {
                v.get("model")
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_string())
            });
            return Ok(ParsedCliOutput {
                text: resp_text.to_string(),
                usage,
                model,
            });
        }
    }

    Ok(ParsedCliOutput {
        text: raw.to_string(),
        usage: None,
        model: None,
    })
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

/// Strictly ToS-compliant driver definitions (official CLIs, official APIs, or local OpenAI-compat servers).
/// Never scrapes or wraps consumer web sessions.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DriverConfig {
    /// Official vendor CLI (e.g. `claude -p`, `codex exec`, `gemini`, `agy`).
    Cli {
        cmd: Vec<String>,
        #[serde(default = "default_true")]
        stdin_prompt: bool,
    },
    /// OpenAI-compatible HTTP endpoint (`/v1/chat/completions`).
    /// Covers OpenAI API, Gemini OpenAI-compat API, OpenRouter, and local models (Ollama, llama-server, vLLM).
    #[serde(rename = "openai_compat", alias = "open_ai_compat")]
    OpenAiCompat {
        base_url: String,
        model: String,
        /// Env var holding API key. Omit for local models like Ollama/llama.cpp.
        #[serde(default)]
        api_key_env: Option<String>,
        #[serde(default)]
        max_tokens: Option<u32>,
    },
    /// Official Anthropic Messages API (`/v1/messages`).
    Anthropic {
        model: String,
        #[serde(default = "default_anthropic_env")]
        api_key_env: String,
        #[serde(default = "default_anthropic_tokens")]
        max_tokens: u32,
    },
}

fn default_true() -> bool {
    true
}
fn default_anthropic_env() -> String {
    "ANTHROPIC_API_KEY".into()
}
fn default_anthropic_tokens() -> u32 {
    4096
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriversFile {
    #[serde(default)]
    pub drivers: BTreeMap<String, DriverConfig>,
}

impl Default for DriversFile {
    fn default() -> Self {
        let mut drivers = BTreeMap::new();
        drivers.insert(
            "claude-code".into(),
            DriverConfig::Cli {
                cmd: vec!["claude".into(), "-p".into()],
                stdin_prompt: true,
            },
        );
        drivers.insert(
            "codex-cli".into(),
            DriverConfig::Cli {
                cmd: vec!["codex".into(), "exec".into(), "-".into()],
                stdin_prompt: true,
            },
        );
        drivers.insert(
            "agy-cli".into(),
            DriverConfig::Cli {
                cmd: vec![
                    "agy".into(),
                    "--input-format".into(),
                    "stream-json".into(),
                    "--output-format".into(),
                    "stream-json".into(),
                ],
                stdin_prompt: true,
            },
        );
        drivers.insert(
            "gemini-cli".into(),
            DriverConfig::Cli {
                cmd: vec!["gemini".into(), "-p".into(), String::new()],
                stdin_prompt: true,
            },
        );
        drivers.insert(
            "openai-api".into(),
            DriverConfig::OpenAiCompat {
                base_url: "https://api.openai.com/v1".into(),
                model: "gpt-4.1".into(),
                api_key_env: Some("OPENAI_API_KEY".into()),
                max_tokens: Some(4096),
            },
        );
        drivers.insert(
            "gemini-api".into(),
            DriverConfig::OpenAiCompat {
                base_url: "https://generativelanguage.googleapis.com/v1beta/openai".into(),
                model: "gemini-2.5-pro".into(),
                api_key_env: Some("GEMINI_API_KEY".into()),
                max_tokens: Some(4096),
            },
        );
        drivers.insert(
            "anthropic-api".into(),
            DriverConfig::Anthropic {
                model: "claude-sonnet-4-20250514".into(),
                api_key_env: "ANTHROPIC_API_KEY".into(),
                max_tokens: 4096,
            },
        );
        drivers.insert(
            "ollama-local".into(),
            DriverConfig::OpenAiCompat {
                base_url: "http://127.0.0.1:11434/v1".into(),
                model: "qwen2.5:32b".into(),
                api_key_env: None,
                max_tokens: Some(4096),
            },
        );
        Self { drivers }
    }
}

pub fn user_drivers_path() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|d| d.join("autocrank").join("drivers.toml"))
}

pub fn load_drivers(ws_root: &Path) -> Result<DriversFile> {
    let mut cfg = DriversFile::default();
    if let Some(p) = user_drivers_path()
        && p.is_file()
    {
        let user_cfg: DriversFile = toml::from_str(&fs::read_to_string(&p)?)
            .with_context(|| format!("parse {}", p.display()))?;
        cfg.drivers.extend(user_cfg.drivers);
    }
    let local = ws_root.join("drivers.toml");
    if local.is_file() {
        let local_cfg: DriversFile = toml::from_str(&fs::read_to_string(&local)?)
            .with_context(|| format!("parse {}", local.display()))?;
        cfg.drivers.extend(local_cfg.drivers);
    }
    Ok(cfg)
}

/// Returns `true` when the configured driver can actually be invoked from this environment
/// (installed CLI binary, non-empty API key env var, or reachable local keyless server).
pub fn is_driver_runnable(cfg: &DriverConfig) -> bool {
    match cfg {
        DriverConfig::Cli { cmd, .. } => {
            let Some(bin) = cmd.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
                return false;
            };
            Path::new(bin).is_file() || find_executable(bin).is_some()
        }
        DriverConfig::Anthropic { api_key_env, .. } => {
            std::env::var(api_key_env).is_ok_and(|v| !v.trim().is_empty())
        }
        DriverConfig::OpenAiCompat {
            base_url,
            api_key_env,
            ..
        } => {
            if let Some(env_name) = api_key_env.as_deref().filter(|s| !s.trim().is_empty()) {
                return std::env::var(env_name).is_ok_and(|v| !v.trim().is_empty());
            }
            let Ok(parsed) = url::Url::parse(base_url) else {
                return false;
            };
            let host = parsed.host_str().unwrap_or("");
            if matches!(host, "127.0.0.1" | "localhost" | "::1") {
                let port = parsed.port_or_known_default().unwrap_or(80);
                let Ok(addrs) = (host, port).to_socket_addrs() else {
                    return false;
                };
                for addr in addrs {
                    if TcpStream::connect_timeout(&addr, Duration::from_millis(25)).is_ok() {
                        return true;
                    }
                }
                false
            } else {
                !host.is_empty()
            }
        }
    }
}

pub fn runnable_drivers(drivers: &DriversFile) -> Vec<(&str, &DriverConfig)> {
    drivers
        .drivers
        .iter()
        .filter(|(_, cfg)| is_driver_runnable(cfg))
        .map(|(k, v)| (k.as_str(), v))
        .collect()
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

/// Compose a self-contained prompt packet for either HITL copy-paste or automated driver runs.
pub fn compose_prompt(
    ws: &Workspace,
    thread_slug: &str,
    claim_id: Option<&str>,
    role: PromptRole,
) -> Result<String> {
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
                out.push_str(&format!(
                    "- `{k}` ({}): {}{scope}{src}\n",
                    cv.symbol, cv.definition
                ));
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
        out.push_str(&format!(
            "## Target card: `{}/{}` ({}, Merkle hash `{}` | current derived state: {}{lock_tag})\n\n",
            thread.slug,
            cid,
            claim.frontmatter.kind.label(),
            st.short_hash,
            st.label
        ));
        if !st.taints.is_empty() {
            out.push_str(&format!("**Active flags:** {}\n\n", st.taints.join("; ")));
        }
        if st.check_modified_since_referee {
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
            out.push_str("```markdown\n");
            out.push_str(&format!(
                "# {}\n\n## {stmt_heading}\n\n{}\n\n## Proof\n\n{}\n",
                claim.frontmatter.title,
                claim.statement_section.trim(),
                claim.proof_section.trim()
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
            out.push_str(&format!(
                "### External proof file (`{pf}`)\n```latex\n{body}\n```\n\n",
            ));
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
                        "- `{disp}` ({} | {} | hash `{}`): {}\n",
                        dc.frontmatter.kind.label(),
                        dst.label,
                        dst.short_hash,
                        dc.statement_section
                    ));
                } else {
                    project_deps.push(format!("- `{disp}` [MISSING]\n"));
                }
            }
            if !project_deps.is_empty() {
                out.push_str("### Upstream dependencies\n");
                for l in &project_deps {
                    out.push_str(l);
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
                            "- [from thread `{other_t}`] `{ck}` ({}): {}{src}\n",
                            cv.symbol, cv.definition
                        ));
                    }
                }
                if !lines.is_empty() {
                    out.push_str("### Cross-thread upstream conventions\n");
                    for l in lines {
                        out.push_str(&l);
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
            for raw_ref in &claim.frontmatter.sources {
                let (sid, ex_opt) = parse_source_ref(raw_ref);
                if let Some(s) = thread.sources.sources.get(sid) {
                    out.push_str(&format!(
                        "- `{raw_ref}` [{}]: {} ({})\n",
                        s.provenance.label(),
                        s.citation,
                        s.ref_note
                    ));
                } else if let Some(ls) = ws.library.index.sources.get(sid) {
                    out.push_str(&format!(
                        "- `{raw_ref}` [{}]: {} ({})\n",
                        ls.provenance.label(),
                        ls.citation,
                        ls.ref_note
                    ));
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
                            out.push_str(&format!(
                                "  > Context excerpt `{cur_sid}#{cur_slug}` [MISSING]\n"
                            ));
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
                        out.push_str(&format!(
                            "  > {role_tag} `{cur_sid}#{cur_slug}` ({}, status={status_tag}{suspect_tag}):\n  > {}\n",
                            cur_ex.frontmatter.title,
                            excerpt_text.replace('\n', "\n  > ")
                        ));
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
                        conv_lines.push(format!(
                            "- `{ck}` ({}): {}{src}\n",
                            cv.symbol, cv.definition
                        ));
                    } else {
                        conv_lines.push(format!("- `{ck}` [MISSING SHARED CONVENTION]\n"));
                    }
                }
                if !conv_lines.is_empty() {
                    out.push_str("### Shared conventions referenced by cited excerpts\n");
                    for l in conv_lines {
                        out.push_str(&l);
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
                        out.push_str(&format!(
                            "- `{}` (`{}`, {}, {}): passed={} (exit {})\n",
                            spec.id,
                            spec.path,
                            spec.kind.label(),
                            fresh,
                            rec.passed,
                            rec.exit_code
                        ));
                        if let Some(ref sig) = rec.lean_signature {
                            out.push_str(&format!("  Lean signature: `{sig}`\n"));
                        }
                        if let Some(ref ax) = rec.lean_axioms {
                            out.push_str(&format!("  Lean axioms: {ax:?}\n"));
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
                        out.push_str(&format!(
                            "- `{}` (`{}`, {}, UNRUN): no receipt recorded yet\n",
                            spec.id,
                            spec.path,
                            spec.kind.label()
                        ));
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
                            out.push_str(&format!(
                                "\n#### Check script source: `{}` (`{}`)\n```{lang}\n{}```\n",
                                spec.id,
                                spec.path,
                                format_numbered_source(&src_code)
                            ));
                        }
                        Err(e) => {
                            out.push_str(&format!(
                                "  > [MISSING/UNREADABLE CHECK FILE `{}`: {e}]\n",
                                spec.path
                            ));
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
                 4. **Bound checks & Lean signatures (`CHECK_AUDIT`):** inspect the actual inlined check script source code above (do not trust exit codes alone!). Verify that Python/CAS falsification scripts exercise non-trivial group/module actions, non-coboundary/non-degenerate inputs, and actually test the stated formula rather than a tautology or hardcoded instance; if Lean is present, verify that the Lean statement matches the prose statement without vacuous/unsatisfiable hypotheses, hardcoded bridges, or `sorry`/custom axioms, and flag any `UNRUN` or `STALE` checks. Mark `CHECK_AUDIT: FAIL` if any bound check is tautological, degenerate, mismatched, `UNRUN`/`STALE`, or incomplete (use `N/A` only when no checks are bound).\n\n\
                 Strict verdict rule: return `PASS` ONLY if `CRITICAL_ERRORS` and `GAPS` are both `none`, AND none of `PROOF_AUDIT`, `CHECK_AUDIT`, or `EXCERPT_COVERAGE` is `FAIL`.\n\
                 End your response with this exact fenced verdict block so autocrank can record it:\n\
                 ```autocrank-verdict\n\
                 VERDICT: PASS | GAP | FAIL\n\
                 PROOF_AUDIT: PASS | FAIL\n\
                 CHECK_AUDIT: PASS | FAIL | N/A\n\
                 EXCERPT_COVERAGE: PASS | FAIL | N/A\n\
                 CRITICAL_ERRORS: none | <critical logical errors, false implications, invalid theorem uses>\n\
                 GAPS: none | <missing steps, unjustified transitions, unexplained unused hypotheses>\n\
                 UNUSED_HYPOTHESES: none | <any hypothesis in Statement not used in Proof>\n\
                 SUMMARY: <concise technical findings>\n\
                 ```\n",
            );
        }
    }

    Ok(out)
}

/// Append explicit automated-worker guardrails to a `cook`/`swarm` dev/falsify/fix prompt so
/// interactive instructions in repository `AGENTS.md` (running `autocrank referee` or spawning
/// blind referee subagents) cannot trick the worker into touching `.evidence/` or doubling load.
pub fn append_cook_worker_instructions(prompt: &mut String, thread: &str, claim: &str) {
    prompt.push_str(&format!(
        "\n## Automated Worker Turn (`{COOK_WORKER_ENV}=1` — Overrides Interactive `AGENTS.md`)\n\
         You are executing inside an automated `autocrank cook` / Swarm worker turn.\n\
         - **Do NOT run `autocrank referee run` or `autocrank referee record`, and do NOT spawn blind referee subagents.** \
         The harness automatically runs bound checks, persists `.evidence/`, runs prechecks, and launches a fresh blind referee right after you exit.\n\
         - **Never modify `.evidence/`.** You may test bound checks directly or via `autocrank run-check {thread} {claim}` (dry-run mode in worker turns; does not write `.evidence/`) and run `autocrank referee precheck {thread} {claim}`.\n\
         - **Keep changes strictly in scope** (`threads/{thread}/cards/{claim}.md`, its `proof_file`, its bound checks under `threads/{thread}/checks/`, `threads/{thread}/routes.toml`, `conventions.toml`, or draft `library/excerpts/`). Do not leave temporary helper scripts (e.g. `rewrite.py`) in the repository.\n\
         - **Exit immediately** once your edits and checks pass.\n"
    ));
}

/// Prepend `exe_dir` to `PATH` when it is not already listed, so worker child processes can
/// invoke the exact running `autocrank` binary without searching `target/debug` or `$HOME`.
pub fn child_path_with_current_exe(
    current_path: Option<&OsStr>,
    exe_dir: Option<&Path>,
) -> Option<OsString> {
    let dir = exe_dir?;
    let mut paths: Vec<PathBuf> = current_path
        .map(|p| std::env::split_paths(p).collect())
        .unwrap_or_default();
    if paths.iter().any(|p| p == dir) {
        return None;
    }
    paths.insert(0, dir.to_path_buf());
    std::env::join_paths(paths).ok()
}

fn truncate_one_line(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn first_non_empty_line(raw: &str, max_chars: usize) -> Option<String> {
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    Some(truncate_one_line(line, max_chars))
}

fn format_tok_count(n: u64) -> String {
    if n >= 1000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}

fn format_usage_compact(u: &TokenUsage) -> String {
    let mut parts = vec![format!("in={}", format_tok_count(u.input_tokens))];
    if u.cache_read_tokens > 0 {
        parts.push(format!("cached={}", format_tok_count(u.cache_read_tokens)));
    }
    if u.cache_write_tokens > 0 {
        parts.push(format!("cwrite={}", format_tok_count(u.cache_write_tokens)));
    }
    parts.push(format!("out={}", format_tok_count(u.output_tokens)));
    parts.join(" ")
}

fn extract_brief_tool_arg(params: &serde_json::Value) -> Option<String> {
    let obj = params.as_object()?;
    for key in [
        "Path",
        "path",
        "file_path",
        "TargetFile",
        "CommandLine",
        "command",
        "cmd",
        "Query",
        "query",
        "Pattern",
        "pattern",
        "SearchPath",
        "DirectoryPath",
        "Role",
        "TypeName",
        "description",
    ] {
        if let Some(val) = obj.get(key).and_then(|v| v.as_str()) {
            let t = val.trim();
            if !t.is_empty() {
                return Some(truncate_one_line(t, 96));
            }
        }
    }
    None
}

fn extract_json_error_text(err: &serde_json::Value) -> Option<String> {
    if err.is_null() {
        return None;
    }
    if let Some(s) = err.as_str() {
        let t = s.trim();
        return (!t.is_empty()).then(|| truncate_one_line(t, 140));
    }
    if let Some(obj) = err.as_object() {
        let ty = obj
            .get("type")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let msg = obj
            .get("message")
            .and_then(|v| v.as_str())
            .or_else(|| obj.get("error").and_then(|v| v.as_str()))
            .unwrap_or("")
            .trim();
        let combined = match (ty.is_empty(), msg.is_empty()) {
            (false, false) => format!("{ty}: {msg}"),
            (true, false) => msg.to_string(),
            (false, true) => ty.to_string(),
            (true, true) => err.to_string(),
        };
        return Some(truncate_one_line(&combined, 140));
    }
    Some(truncate_one_line(&err.to_string(), 140))
}

fn nonzero_command_exit_hint(output: &str) -> Option<String> {
    for line in output.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Command exited with code ") {
            let code_str = rest.trim_end_matches('.');
            if let Ok(code) = code_str.parse::<i32>()
                && code != 0
            {
                return Some(format!("exit {code}"));
            }
        }
    }
    None
}

/// Stateful per-invocation summarizer turning CLI NDJSON (`agy`, `claude`) or plain stdout/stderr
/// lines into compact, human-readable 1-line progress logs for the Swarm / Cook console.
#[derive(Debug, Default)]
pub struct StreamSummarizer {
    seen_active_tools: HashSet<u64>,
    seen_subagents: HashSet<(u64, String)>,
    agent_text_buf: std::collections::HashMap<u64, String>,
}

impl StreamSummarizer {
    pub fn summarize_stderr_line(line: &str) -> Option<String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }
        Some(format!("[stderr] {}", truncate_one_line(trimmed, 200)))
    }

    pub fn summarize_stdout_line(&mut self, family: &str, line: &str) -> Vec<String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
            return vec![format!("[{family}] {}", truncate_one_line(trimmed, 160))];
        };

        // Antigravity (`agy --output-format stream-json`) NDJSON schema
        if let Some(ev) = v.get("event").and_then(|e| e.as_str()) {
            return self.summarize_agy_event(ev, &v);
        }

        // Claude Code (`claude -p --output-format stream-json --verbose`) NDJSON schema
        if let Some(ty) = v.get("type").and_then(|t| t.as_str()) {
            return self.summarize_claude_event(ty, &v);
        }

        Vec::new()
    }

    fn summarize_agy_event(&mut self, ev: &str, v: &serde_json::Value) -> Vec<String> {
        let mut out = Vec::new();
        match ev {
            "init" => {
                let mut parts = Vec::new();
                if let Some(m) = v
                    .get("init")
                    .and_then(|i| i.get("model"))
                    .and_then(|m| m.as_str())
                    .or_else(|| v.get("model").and_then(|m| m.as_str()))
                    .filter(|s| !s.trim().is_empty())
                {
                    parts.push(format!("model={}", m.trim()));
                }
                if let Some(cid) = v
                    .get("conversation_id")
                    .and_then(|c| c.as_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    let short: String = cid.chars().take(8).collect();
                    parts.push(format!("conv={short}"));
                }
                if parts.is_empty() {
                    out.push("[agy] init".into());
                } else {
                    out.push(format!("[agy] init · {}", parts.join(" · ")));
                }
            }
            "step_update" => {
                let Some(su) = v.get("step_update") else {
                    return out;
                };
                let idx = su.get("step_index").and_then(|n| n.as_u64());
                let idx_tag = idx.map(|i| format!("#{i} ")).unwrap_or_default();
                let state = su.get("state").and_then(|s| s.as_str()).unwrap_or("");
                let stype = su.get("step_type").and_then(|s| s.as_str()).unwrap_or("");
                let dur = su.get("duration_seconds").and_then(|d| d.as_f64());

                if let Some(subs) = su
                    .get("subagent_info")
                    .and_then(|si| si.get("subagents"))
                    .and_then(|a| a.as_array())
                {
                    for sub in subs {
                        let tname = sub
                            .get("type_name")
                            .and_then(|s| s.as_str())
                            .unwrap_or("subagent");
                        let role = sub.get("role").and_then(|s| s.as_str()).unwrap_or("");
                        let key = (idx.unwrap_or(0), format!("{tname}:{role}"));
                        if self.seen_subagents.insert(key) {
                            if role.is_empty() {
                                out.push(format!("[agy] {idx_tag}subagent {tname}"));
                            } else {
                                out.push(format!("[agy] {idx_tag}subagent {tname} ({role})"));
                            }
                        }
                    }
                }

                let is_tool = stype == "tool"
                    || su.get("tool_name").is_some()
                    || su.get("tool_info").is_some();
                if is_tool {
                    let tinfo = su.get("tool_info");
                    let name = su
                        .get("tool_name")
                        .and_then(|s| s.as_str())
                        .or_else(|| tinfo.and_then(|ti| ti.get("name")).and_then(|s| s.as_str()))
                        .unwrap_or("tool");
                    let arg = tinfo
                        .and_then(|ti| ti.get("parameters"))
                        .and_then(extract_brief_tool_arg);
                    let dur_tag = dur.map(|d| format!(" ({d:.1}s)")).unwrap_or_default();

                    if state.eq_ignore_ascii_case("ACTIVE") {
                        if idx.is_none_or(|i| self.seen_active_tools.insert(i)) {
                            match arg {
                                Some(a) => out.push(format!("[agy] {idx_tag}tool {name}: {a}")),
                                None => out.push(format!("[agy] {idx_tag}tool {name}")),
                            }
                        }
                    } else if state.eq_ignore_ascii_case("DONE") {
                        if let Some(err_txt) = tinfo
                            .and_then(|ti| ti.get("error"))
                            .and_then(extract_json_error_text)
                        {
                            out.push(format!(
                                "[agy] {idx_tag}tool {name} ERROR{dur_tag}: {err_txt}"
                            ));
                        } else if let Some(exit_hint) = tinfo
                            .and_then(|ti| ti.get("output"))
                            .and_then(|o| o.as_str())
                            .and_then(nonzero_command_exit_hint)
                        {
                            out.push(format!(
                                "[agy] {idx_tag}tool {name} ({exit_hint}{})",
                                dur.map(|d| format!(", {d:.1}s")).unwrap_or_default()
                            ));
                        } else if idx.is_none_or(|i| !self.seen_active_tools.contains(&i)) {
                            match arg {
                                Some(a) => {
                                    out.push(format!("[agy] {idx_tag}tool {name}: {a}{dur_tag}"))
                                }
                                None => out.push(format!("[agy] {idx_tag}tool {name}{dur_tag}")),
                            }
                        } else if dur.is_some_and(|d| d >= 1.0) {
                            out.push(format!("[agy] {idx_tag}tool {name} done{dur_tag}"));
                        }
                    }
                } else if stype == "agent_response" {
                    let step_key = idx.unwrap_or(0);
                    if let Some(delta) = su.get("text_delta").and_then(|s| s.as_str())
                        && !delta.is_empty()
                    {
                        let buf = self.agent_text_buf.entry(step_key).or_default();
                        for ch in delta.chars() {
                            if buf.len() + ch.len_utf8() > 512 {
                                break;
                            }
                            buf.push(ch);
                        }
                    }
                    if state.eq_ignore_ascii_case("DONE") {
                        let buffered = self.agent_text_buf.remove(&step_key);
                        let mut meta = Vec::new();
                        if let Some(d) = dur {
                            meta.push(format!("{d:.1}s"));
                        }
                        if let Some(u) = extract_agy_usage(su) {
                            meta.push(format_usage_compact(&u));
                        }
                        let meta_str = if meta.is_empty() {
                            String::new()
                        } else {
                            format!(" ({})", meta.join(", "))
                        };
                        let snippet = buffered
                            .as_deref()
                            .and_then(|s| first_non_empty_line(s, 110))
                            .or_else(|| {
                                su.get("text")
                                    .or_else(|| su.get("response"))
                                    .or_else(|| su.get("content"))
                                    .and_then(|s| s.as_str())
                                    .and_then(|s| first_non_empty_line(s, 110))
                            });
                        match snippet {
                            Some(sn) => out.push(format!("[agy] {idx_tag}reply{meta_str}: {sn}")),
                            None if !meta_str.is_empty() => {
                                out.push(format!("[agy] {idx_tag}reply{meta_str}"))
                            }
                            None => {}
                        }
                    }
                } else if let Some(err_txt) = su.get("error").and_then(extract_json_error_text) {
                    out.push(format!("[agy] {idx_tag}error: {err_txt}"));
                }
            }
            "result" => {
                if let Some(r) = v.get("result") {
                    let status = r.get("status").and_then(|s| s.as_str()).unwrap_or("DONE");
                    let mut meta = Vec::new();
                    if let Some(d) = r.get("duration_seconds").and_then(|d| d.as_f64()) {
                        meta.push(format!("{d:.1}s"));
                    }
                    if let Some(n) = r.get("num_turns").and_then(|n| n.as_u64()) {
                        meta.push(format!("{n} {}", if n == 1 { "turn" } else { "turns" }));
                    }
                    if let Some(u) = extract_agy_usage(r) {
                        meta.push(format_usage_compact(&u));
                    }
                    if meta.is_empty() {
                        out.push(format!("[agy] result {status}"));
                    } else {
                        out.push(format!("[agy] result {status} ({})", meta.join(", ")));
                    }
                }
            }
            "error" => {
                let err_txt = v
                    .get("error")
                    .and_then(extract_json_error_text)
                    .or_else(|| v.get("message").and_then(extract_json_error_text))
                    .unwrap_or_else(|| truncate_one_line(&v.to_string(), 140));
                out.push(format!("[agy] error: {err_txt}"));
            }
            _ => {}
        }
        out
    }

    fn summarize_claude_event(&mut self, ty: &str, v: &serde_json::Value) -> Vec<String> {
        let mut out = Vec::new();
        match ty {
            "system" if v.get("subtype").and_then(|s| s.as_str()) == Some("init") => {
                let mut parts = Vec::new();
                if let Some(m) = v
                    .get("model")
                    .and_then(|s| s.as_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    parts.push(format!("model={}", m.trim()));
                }
                if let Some(sid) = v
                    .get("session_id")
                    .and_then(|s| s.as_str())
                    .filter(|s| !s.trim().is_empty())
                {
                    let short: String = sid.chars().take(8).collect();
                    parts.push(format!("session={short}"));
                }
                if parts.is_empty() {
                    out.push("[claude] init".into());
                } else {
                    out.push(format!("[claude] init · {}", parts.join(" · ")));
                }
            }
            "assistant" => {
                if let Some(items) = v
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_array())
                {
                    for item in items {
                        match item.get("type").and_then(|s| s.as_str()) {
                            Some("tool_use") => {
                                let name =
                                    item.get("name").and_then(|s| s.as_str()).unwrap_or("tool");
                                let arg = item.get("input").and_then(extract_brief_tool_arg);
                                match arg {
                                    Some(a) => out.push(format!("[claude] tool {name}: {a}")),
                                    None => out.push(format!("[claude] tool {name}")),
                                }
                            }
                            Some("text") => {
                                if let Some(line) = item
                                    .get("text")
                                    .and_then(|s| s.as_str())
                                    .and_then(|s| first_non_empty_line(s, 110))
                                {
                                    out.push(format!("[claude] {line}"));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            "user" => {
                if let Some(items) = v
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_array())
                {
                    for item in items {
                        if item.get("type").and_then(|s| s.as_str()) == Some("tool_result")
                            && item.get("is_error").and_then(|b| b.as_bool()) == Some(true)
                        {
                            let msg = item
                                .get("content")
                                .and_then(|c| {
                                    c.as_str()
                                        .and_then(|s| first_non_empty_line(s, 120))
                                        .or_else(|| {
                                            c.as_array().and_then(|arr| {
                                                arr.iter().find_map(|x| {
                                                    x.get("text")
                                                        .and_then(|t| t.as_str())
                                                        .and_then(|s| first_non_empty_line(s, 120))
                                                })
                                            })
                                        })
                                })
                                .unwrap_or_else(|| "tool failed".into());
                            out.push(format!("[claude] tool ERROR: {msg}"));
                        }
                    }
                }
            }
            "result" => {
                let status = if v.get("is_error").and_then(|b| b.as_bool()) == Some(true) {
                    "error"
                } else {
                    v.get("subtype").and_then(|s| s.as_str()).unwrap_or("done")
                };
                let mut meta = Vec::new();
                if let Some(ms) = v.get("duration_ms").and_then(|d| d.as_u64()) {
                    meta.push(format!("{:.1}s", ms as f64 / 1000.0));
                }
                if let Some(n) = v.get("num_turns").and_then(|n| n.as_u64()) {
                    meta.push(format!("{n} {}", if n == 1 { "turn" } else { "turns" }));
                }
                if let Some(u) = extract_claude_usage(v) {
                    meta.push(format_usage_compact(&u));
                }
                if meta.is_empty() {
                    out.push(format!("[claude] result {status}"));
                } else {
                    out.push(format!("[claude] result {status} ({})", meta.join(", ")));
                }
            }
            _ => {}
        }
        out
    }
}

async fn wait_for_cancel(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow() {
            return;
        }
        if rx.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

/// Invoke a configured driver with role-aware options (effort, model override, locked-down referee flags,
/// usage capture, and subscription billing warnings).
pub async fn invoke_driver_with_options(
    driver: &DriverConfig,
    prompt: &str,
    cwd: &Path,
    opts: &InvokeOptions,
) -> Result<DriverInvocation> {
    invoke_driver_with_options_streaming(driver, prompt, cwd, opts, None, None).await
}

/// Like `invoke_driver_with_options`, while streaming compact live CLI progress/stderr lines
/// into `log_tx` and honoring `cancel_rx` to terminate an in-flight child process immediately.
#[cfg(test)]
static LAST_TEST_RAW_STDOUT: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

pub async fn invoke_driver_with_options_streaming(
    driver: &DriverConfig,
    prompt: &str,
    cwd: &Path,
    opts: &InvokeOptions,
    log_tx: Option<&broadcast::Sender<String>>,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<DriverInvocation> {
    let started = Instant::now();
    match driver {
        DriverConfig::Cli { cmd, stdin_prompt } => {
            let anthropic_key_set =
                std::env::var("ANTHROPIC_API_KEY").is_ok_and(|v| !v.trim().is_empty());
            let prep = prepare_cli_invocation(cmd, *stdin_prompt, opts, anthropic_key_set)?;
            let family = detect_cli_family(&prep.bin);
            // Isolate blind referees in an empty tempdir so tool-capable CLIs (`codex`, `gemini`,
            // `agy`, etc.) cannot read workspace `## Notes`, `routes.toml`, or `.evidence/`.
            // Declared before `child` so Rust drops `child` (`kill_on_drop`) before removing the dir.
            let isolated_dir = if opts.role == DriverRole::Referee {
                Some(
                    tempfile::Builder::new()
                        .prefix("autocrank-referee-")
                        .tempdir()
                        .context("failed to create isolated tempdir for blind referee")?,
                )
            } else {
                None
            };
            let resolved_bin = {
                let bp = Path::new(&prep.bin);
                if isolated_dir.is_some() && bp.is_relative() && bp.components().count() > 1 {
                    cwd.join(bp)
                } else {
                    bp.to_path_buf()
                }
            };
            let effective_cwd = isolated_dir.as_ref().map(|d| d.path()).unwrap_or(cwd);
            let mut command = Command::new(&resolved_bin);
            command
                .args(&prep.args)
                .current_dir(effective_cwd)
                .kill_on_drop(true);
            if !prep.env_overrides.iter().any(|(k, _)| k == "PATH") {
                let exe_dir = std::env::current_exe()
                    .ok()
                    .and_then(|p| p.parent().map(Path::to_path_buf));
                if let Some(new_path) = child_path_with_current_exe(
                    std::env::var_os("PATH").as_deref(),
                    exe_dir.as_deref(),
                ) {
                    command.env("PATH", new_path);
                }
            }
            for (k, v) in &prep.env_overrides {
                command.env(k, v);
            }
            if prep.stdin_prompt {
                command.stdin(Stdio::piped());
            } else {
                command.arg(prompt).stdin(Stdio::null());
            }
            command.stdout(Stdio::piped()).stderr(Stdio::piped());

            let mut child = command
                .spawn()
                .with_context(|| format!("failed to spawn CLI driver `{}`", prep.bin))?;

            let stdin_task = if prep.stdin_prompt {
                child.stdin.take().map(|mut stdin| {
                    let payload = if prep.stdin_stream_json {
                        let line = serde_json::json!({
                            "event": "user",
                            "message": { "content": prompt }
                        });
                        format!("{line}\n").into_bytes()
                    } else {
                        prompt.as_bytes().to_vec()
                    };
                    tokio::spawn(async move {
                        let res = stdin.write_all(&payload).await;
                        let _ = stdin.shutdown().await;
                        res
                    })
                })
            } else {
                None
            };

            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| anyhow!("missing piped stdout for CLI driver `{}`", prep.bin))?;
            let stderr = child
                .stderr
                .take()
                .ok_or_else(|| anyhow!("missing piped stderr for CLI driver `{}`", prep.bin))?;

            let out_tx = log_tx.cloned();
            let family_str = family.to_string();
            let stdout_task = tokio::spawn(async move {
                let mut reader = BufReader::new(stdout);
                let mut raw = String::new();
                let mut line = String::new();
                let mut summarizer = StreamSummarizer::default();
                loop {
                    line.clear();
                    match reader.read_line(&mut line).await {
                        Ok(0) => break,
                        Ok(_) => {
                            raw.push_str(&line);
                            if let Some(ref tx) = out_tx {
                                for summary in summarizer.summarize_stdout_line(&family_str, &line)
                                {
                                    let _ = tx.send(summary);
                                }
                            }
                        }
                        Err(_) => break,
                    }
                }
                raw
            });

            let err_tx = log_tx.cloned();
            let stderr_task = tokio::spawn(async move {
                let mut reader = BufReader::new(stderr);
                let mut raw = String::new();
                let mut line = String::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line).await {
                        Ok(0) => break,
                        Ok(_) => {
                            raw.push_str(&line);
                            if let Some(ref tx) = err_tx
                                && let Some(summary) =
                                    StreamSummarizer::summarize_stderr_line(&line)
                            {
                                let _ = tx.send(summary);
                            }
                        }
                        Err(_) => break,
                    }
                }
                raw
            });

            let status = if let Some(mut crx) = cancel_rx {
                if *crx.borrow() {
                    let _ = child.kill().await;
                    let _ = child.wait().await;
                    stdout_task.abort();
                    stderr_task.abort();
                    if let Some(st) = stdin_task {
                        st.abort();
                    }
                    bail!("CLI driver `{}` cancelled", prep.bin);
                }
                tokio::select! {
                    res = child.wait() => res.with_context(|| format!("failed to wait on CLI driver `{}`", prep.bin))?,
                    _ = wait_for_cancel(&mut crx) => {
                        let _ = child.kill().await;
                        let _ = child.wait().await;
                        stdout_task.abort();
                        stderr_task.abort();
                        if let Some(st) = stdin_task {
                            st.abort();
                        }
                        if let Some(tx) = log_tx {
                            let _ = tx.send(format!("[{family}] cancelled; terminated `{}`.", prep.bin));
                        }
                        bail!("CLI driver `{}` cancelled", prep.bin);
                    }
                }
            } else {
                child
                    .wait()
                    .await
                    .with_context(|| format!("failed to wait on CLI driver `{}`", prep.bin))?
            };

            if let Some(st) = stdin_task
                && let Ok(Err(e)) = st.await
                && e.kind() != std::io::ErrorKind::BrokenPipe
            {
                return Err(e).with_context(|| {
                    format!(
                        "failed writing prompt to stdin of CLI driver `{}`",
                        prep.bin
                    )
                });
            }
            let raw_stdout = stdout_task.await.unwrap_or_default();
            #[cfg(test)]
            if let Ok(mut slot) = LAST_TEST_RAW_STDOUT.lock() {
                *slot = Some(raw_stdout.clone());
            }
            let raw_stderr = stderr_task.await.unwrap_or_default();

            if !status.success() {
                let err_detail = if !raw_stderr.trim().is_empty() {
                    raw_stderr
                } else {
                    raw_stdout.chars().take(1500).collect()
                };
                bail!(
                    "CLI driver `{}` exited {:?}:\n{}",
                    prep.bin,
                    status.code(),
                    err_detail
                );
            }
            let parsed = parse_cli_json_output(&raw_stdout)?;
            let requests = parsed.usage.into_iter().collect();
            let model = parsed.model.or_else(|| opts.model.clone());
            Ok(DriverInvocation {
                text: parsed.text,
                requests,
                model,
                harness: prep.harness,
                wall_ms: started.elapsed().as_millis() as u64,
                warnings: prep.warnings,
                policy_flags: prep.policy_flags,
            })
        }
        DriverConfig::OpenAiCompat {
            base_url,
            model,
            api_key_env,
            max_tokens,
        } => {
            let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
            let client = reqwest::Client::new();
            let mut req = client.post(&url);
            if let Some(env_name) = api_key_env {
                let key = std::env::var(env_name).with_context(|| {
                    format!("environment variable `{env_name}` not set for OpenAI-compat driver")
                })?;
                req = req.bearer_auth(key);
            }
            let eff_model = opts.model.as_deref().unwrap_or(model).to_string();
            let mut messages = Vec::new();
            if opts.role == DriverRole::Referee {
                messages.push(serde_json::json!({
                    "role": "system",
                    "content": REFEREE_SYSTEM_PROMPT
                }));
            }
            messages.push(serde_json::json!({ "role": "user", "content": prompt }));
            let mut body = serde_json::json!({
                "model": eff_model,
                "messages": messages,
            });
            if let Some(mt) = max_tokens {
                body["max_tokens"] = serde_json::json!(mt);
            }
            if let Some(e) = opts.effort
                && base_url.contains("api.openai.com")
            {
                let re = match e {
                    EffortLevel::Low => "low",
                    EffortLevel::Medium => "medium",
                    EffortLevel::High | EffortLevel::Max => "high",
                };
                body["reasoning_effort"] = serde_json::json!(re);
            }
            let resp = req
                .json(&body)
                .send()
                .await
                .with_context(|| format!("HTTP request to {url} failed"))?;
            let status = resp.status();
            let text = resp.text().await?;
            if !status.is_success() {
                bail!("HTTP {status} from {url}: {text}");
            }
            let v: serde_json::Value = serde_json::from_str(&text)?;
            let content = v["choices"][0]["message"]["content"]
                .as_str()
                .map(|s| s.to_string())
                .ok_or_else(|| anyhow!("unexpected OpenAI-compat response shape: {text}"))?;
            let mut requests = Vec::new();
            if let Some(u) = v.get("usage") {
                let prompt_toks = u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
                let cached = u
                    .get("prompt_tokens_details")
                    .and_then(|d| d.get("cached_tokens"))
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                let out = u
                    .get("completion_tokens")
                    .and_then(|x| x.as_u64())
                    .unwrap_or(0);
                let usage = TokenUsage {
                    input_tokens: prompt_toks.saturating_sub(cached),
                    cache_write_tokens: 0,
                    cache_read_tokens: cached,
                    output_tokens: out,
                };
                if !usage.is_zero() {
                    requests.push(usage);
                }
            }
            Ok(DriverInvocation {
                text: content,
                requests,
                model: v
                    .get("model")
                    .and_then(|m| m.as_str())
                    .map(|s| s.to_string())
                    .or(Some(eff_model)),
                harness: "api:openai_compat".into(),
                wall_ms: started.elapsed().as_millis() as u64,
                warnings: Vec::new(),
                policy_flags: if opts.role == DriverRole::Referee {
                    vec!["referee_system_prompt".into()]
                } else {
                    Vec::new()
                },
            })
        }
        DriverConfig::Anthropic {
            model,
            api_key_env,
            max_tokens,
        } => {
            let key = std::env::var(api_key_env).with_context(|| {
                format!("environment variable `{api_key_env}` not set for Anthropic driver")
            })?;
            let eff_model = opts.model.as_deref().unwrap_or(model).to_string();
            let thinking_budget: Option<u32> = match opts.effort {
                Some(EffortLevel::Medium) => Some(4096),
                Some(EffortLevel::High) => Some(10_000),
                Some(EffortLevel::Max) => Some(24_000),
                Some(EffortLevel::Low) | None => None,
            };
            let eff_max_tokens = match thinking_budget {
                Some(b) => (*max_tokens).max(b + 4096),
                None => *max_tokens,
            };
            let mut body = serde_json::json!({
                "model": eff_model,
                "max_tokens": eff_max_tokens,
                "messages": [
                    { "role": "user", "content": prompt }
                ]
            });
            if opts.role == DriverRole::Referee {
                body["system"] = serde_json::json!(REFEREE_SYSTEM_PROMPT);
            }
            if let Some(budget) = thinking_budget {
                body["thinking"] = serde_json::json!({
                    "type": "enabled",
                    "budget_tokens": budget,
                });
            }
            let client = reqwest::Client::new();
            let resp = client
                .post("https://api.anthropic.com/v1/messages")
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01")
                .json(&body)
                .send()
                .await
                .context("HTTP request to Anthropic API failed")?;
            let status = resp.status();
            let text = resp.text().await?;
            if !status.is_success() {
                bail!("HTTP {status} from Anthropic API: {text}");
            }
            let v: serde_json::Value = serde_json::from_str(&text)?;
            let parts: Vec<&str> = v["content"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| item["text"].as_str())
                        .collect()
                })
                .unwrap_or_default();
            if parts.is_empty() {
                bail!("unexpected Anthropic response shape: {text}");
            }
            let requests = extract_claude_usage(&v).into_iter().collect();
            Ok(DriverInvocation {
                text: parts.join("\n"),
                requests,
                model: v
                    .get("model")
                    .and_then(|m| m.as_str())
                    .map(|s| s.to_string())
                    .or(Some(eff_model)),
                harness: "api:anthropic".into(),
                wall_ms: started.elapsed().as_millis() as u64,
                warnings: Vec::new(),
                policy_flags: if opts.role == DriverRole::Referee {
                    vec!["referee_system_prompt".into()]
                } else {
                    Vec::new()
                },
            })
        }
    }
}

/// Run a blind referee driver call and parse the fenced verdict block, performing at most one
/// lightweight formatting-repair retry if the initial response omits a parseable `VERDICT:` line.
pub async fn invoke_referee_with_retry(
    driver: &DriverConfig,
    prompt: &str,
    cwd: &Path,
    opts: &InvokeOptions,
) -> Result<(RefereeVerdict, String, DriverInvocation)> {
    invoke_referee_with_retry_streaming(driver, prompt, cwd, opts, None, None).await
}

/// Like `invoke_referee_with_retry`, streaming compact runner progress into `log_tx` and honoring
/// `cancel_rx` during both initial audit and formatting-repair retry.
pub async fn invoke_referee_with_retry_streaming(
    driver: &DriverConfig,
    prompt: &str,
    cwd: &Path,
    opts: &InvokeOptions,
    log_tx: Option<&broadcast::Sender<String>>,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<(RefereeVerdict, String, DriverInvocation)> {
    let mut inv =
        invoke_driver_with_options_streaming(driver, prompt, cwd, opts, log_tx, cancel_rx.clone())
            .await?;
    if let Ok((v, notes)) = parse_referee_output(&inv.text) {
        return Ok((v, notes, inv));
    }

    let prior: String = inv.text.chars().take(6000).collect();
    let repair_prompt = format!(
        "Your previous referee audit omitted the required `autocrank-verdict` block. \
         Re-express ONLY the exact findings from your audit below in this exact fenced block (do not change your findings):\n\
         ```autocrank-verdict\n\
         VERDICT: PASS | GAP | FAIL\n\
         PROOF_AUDIT: PASS | FAIL\n\
         CHECK_AUDIT: PASS | FAIL | N/A\n\
         EXCERPT_COVERAGE: PASS | FAIL | N/A\n\
         CRITICAL_ERRORS: none | <items>\n\
         GAPS: none | <items>\n\
         UNUSED_HYPOTHESES: none | <items>\n\
         SUMMARY: <concise summary>\n\
         ```\n\n\
         Previous audit text:\n{prior}\n"
    );
    inv.policy_flags.push("parse_retry".into());
    if let Ok(retry_inv) =
        invoke_driver_with_options_streaming(driver, &repair_prompt, cwd, opts, log_tx, cancel_rx)
            .await
    {
        inv.requests.extend(retry_inv.requests);
        inv.wall_ms += retry_inv.wall_ms;
        if inv.model.is_none() {
            inv.model = retry_inv.model;
        }
        if let Ok((v, notes)) = parse_referee_output(&retry_inv.text) {
            return Ok((v, notes, inv));
        }
    }
    inv.policy_flags.push("parse_retry_failed".into());
    let fallback = inv.text.clone();
    Ok((RefereeVerdict::Gap, fallback, inv))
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
            "N/A" | "NA" | "NONE" => Some(Self::Na),
            _ => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Na => "N/A",
        }
    }
}

/// Parse a fenced `autocrank-verdict` block (or plain `VERDICT: PASS|GAP|FAIL` line) from LLM/HITL output.
/// Deterministically enforces verdict consistency: non-empty `CRITICAL_ERRORS` forces `FAIL`,
/// and non-empty `GAPS` or any failing structured sub-check (`PROOF_AUDIT`, `CHECK_AUDIT`,
/// `EXCERPT_COVERAGE`) demotes `PASS` to `GAP` so an LLM cannot sneak a `PASS` past its own findings.
pub fn parse_referee_output(text: &str) -> Result<(RefereeVerdict, String)> {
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
        UnusedHypotheses,
        Summary,
    }

    let mut verdict = None;
    let mut proof_audit: Option<SubcheckStatus> = None;
    let mut check_audit: Option<SubcheckStatus> = None;
    let mut excerpt_coverage: Option<SubcheckStatus> = None;
    let mut critical_lines = Vec::new();
    let mut gap_lines = Vec::new();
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
                Field::UnusedHypotheses => unused_lines.push(line.to_string()),
                Field::Summary => summary_lines.push(line.to_string()),
                Field::None => {}
            }
        }
    }

    let mut verdict = verdict.ok_or_else(|| {
        anyhow!("could not parse `VERDICT: PASS | GAP | FAIL` from referee output")
    })?;

    let has_critical = !is_empty_finding_field(&critical_lines);
    let has_gaps = !is_empty_finding_field(&gap_lines);
    let has_unused = !is_empty_finding_field(&unused_lines);

    let mut failed_subchecks = Vec::new();
    if proof_audit == Some(SubcheckStatus::Fail) {
        failed_subchecks.push("PROOF_AUDIT");
    }
    if check_audit == Some(SubcheckStatus::Fail) {
        failed_subchecks.push("CHECK_AUDIT");
    }
    if excerpt_coverage == Some(SubcheckStatus::Fail) {
        failed_subchecks.push("EXCERPT_COVERAGE");
    }

    let mut guard_note: Option<String> = None;
    if has_critical && verdict != RefereeVerdict::Fail {
        guard_note = Some(format!(
            "[autocrank guard: demoted {verdict} -> FAIL because CRITICAL_ERRORS is non-empty]"
        ));
        verdict = RefereeVerdict::Fail;
    } else if (has_gaps || !failed_subchecks.is_empty()) && verdict == RefereeVerdict::Pass {
        guard_note = Some(match (has_gaps, failed_subchecks.is_empty()) {
            (true, true) => {
                "[autocrank guard: demoted PASS -> GAP because GAPS is non-empty]".to_string()
            }
            (false, false) => format!(
                "[autocrank guard: demoted PASS -> GAP because sub-check(s) failed: {}]",
                failed_subchecks.join(", ")
            ),
            (true, false) => format!(
                "[autocrank guard: demoted PASS -> GAP because GAPS is non-empty and sub-check(s) failed: {}]",
                failed_subchecks.join(", ")
            ),
            (false, true) => unreachable!(),
        });
        verdict = RefereeVerdict::Gap;
    }

    let mut parts = Vec::new();
    if let Some(g) = guard_note {
        parts.push(g);
    }
    if !failed_subchecks.is_empty() {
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
    Ok((verdict, notes))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderFailureKind {
    QuotaExceeded,
    AuthError,
    BillingError,
    ModelError,
    Other,
}

impl ProviderFailureKind {
    /// True when the error indicates a provider/account/model-level problem that will affect
    /// every subsequent worker using the same driver/model (so the wave should halt immediately).
    pub fn is_provider_wide(self) -> bool {
        !matches!(self, Self::Other)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::QuotaExceeded => "Quota exhausted",
            Self::AuthError => "Auth error",
            Self::BillingError => "Billing error",
            Self::ModelError => "Invalid model",
            Self::Other => "Driver error",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderFailureSummary {
    pub kind: ProviderFailureKind,
    pub short_line: String,
    pub retry_after_secs: Option<u64>,
    pub affected_model: Option<String>,
}

pub fn format_duration_human(secs: u64) -> String {
    if secs >= 3600 {
        let h = secs / 3600;
        let m = (secs % 3600) / 60;
        if m > 0 {
            format!("{h}h {m}m")
        } else {
            format!("{h}h")
        }
    } else if secs >= 60 {
        let m = secs / 60;
        let s = secs % 60;
        if s > 0 && m < 10 {
            format!("{m}m {s}s")
        } else {
            format!("{m}m")
        }
    } else {
        format!("{secs}s")
    }
}

fn parse_retry_delay_secs(text: &str) -> Option<u64> {
    // Google RPC style: `retryDelay:22627s` or `retryDelay: 22627s`
    for marker in ["retryDelay:", "retry_delay:", "retry-after:"] {
        if let Some(pos) = text.to_ascii_lowercase().find(&marker.to_ascii_lowercase()) {
            let tail = text[pos + marker.len()..].trim_start();
            let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(n) = digits.parse::<u64>()
                && n > 0
            {
                return Some(n);
            }
        }
    }
    // Prose style: `Please retry in 6h17m7.39s` or `retry in 45s`
    let low = text.to_ascii_lowercase();
    if let Some(pos) = low.find("retry in ") {
        let tail = &low[pos + "retry in ".len()..];
        let token: String = tail
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '.')
            .collect();
        let mut total_secs = 0u64;
        let mut cur = String::new();
        let mut matched_any = false;
        for ch in token.chars() {
            if ch.is_ascii_digit() || ch == '.' {
                cur.push(ch);
            } else {
                if let Ok(v) = cur.parse::<f64>() {
                    match ch {
                        'h' => {
                            total_secs += (v * 3600.0) as u64;
                            matched_any = true;
                        }
                        'm' => {
                            total_secs += (v * 60.0) as u64;
                            matched_any = true;
                        }
                        's' => {
                            total_secs += v.ceil() as u64;
                            matched_any = true;
                        }
                        _ => break,
                    }
                }
                cur.clear();
            }
        }
        if matched_any && total_secs > 0 {
            return Some(total_secs);
        }
    }
    None
}

fn extract_affected_model_from_error(text: &str) -> Option<String> {
    for marker in ["model: ", "model:"] {
        if let Some(pos) = text.find(marker) {
            let tail = text[pos + marker.len()..].trim_start();
            let slug: String = tail
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | '/'))
                .collect();
            let slug = slug.trim_end_matches('.');
            if !slug.is_empty() && slug.len() <= 80 {
                return Some(slug.to_string());
            }
        }
    }
    None
}

/// Classify a raw CLI or HTTP driver error into a structured provider failure kind, retry delay,
/// affected model slug, and a concise 1-line human summary (stripping multi-KB `AGY_ERROR` blobs).
pub fn classify_driver_error(raw: &str) -> ProviderFailureSummary {
    // If `AGY_ERROR: {...}` JSON is present, prefer its `short_error` field for cleaner inspection
    let primary = if let Some(pos) = raw.find("AGY_ERROR:") {
        let json_part = raw[pos + "AGY_ERROR:".len()..].trim();
        serde_json::Deserializer::from_str(json_part)
            .into_iter::<serde_json::Value>()
            .next()
            .and_then(|r| r.ok())
            .and_then(|v| {
                v.get("short_error")
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string())
            })
            .unwrap_or_else(|| raw[..pos].trim().to_string())
    } else {
        raw.to_string()
    };

    let low = primary.to_ascii_lowercase();
    let retry_after_secs = parse_retry_delay_secs(&primary).or_else(|| parse_retry_delay_secs(raw));
    let affected_model = extract_affected_model_from_error(&primary)
        .or_else(|| extract_affected_model_from_error(raw));

    let kind = if low.contains("insufficient_quota")
        || low.contains("credit balance")
        || low.contains("payment required")
        || low.contains("http 402")
        || low.contains("billing")
    {
        if low.contains("429") || low.contains("resource_exhausted") || low.contains("rate limit") {
            ProviderFailureKind::QuotaExceeded
        } else {
            ProviderFailureKind::BillingError
        }
    } else if low.contains("429")
        || low.contains("resource_exhausted")
        || low.contains("quota exceeded")
        || low.contains("rate limit")
        || low.contains("rate_limit")
        || low.contains("generaterequestsperday")
        || low.contains("too many requests")
        || low.contains("overloaded_error")
        || low.contains("capacity exhausted")
        || low.contains("exhausted your capacity")
        || low.contains("quota will reset")
    {
        ProviderFailureKind::QuotaExceeded
    } else if low.contains("401")
        || low.contains("403")
        || low.contains("unauthenticated")
        || low.contains("invalid_api_key")
        || low.contains("invalid x-api-key")
        || low.contains("not logged in")
        || low.contains("auth required")
        || low.contains("login required")
        || low.contains("authentication failed")
        || low.contains("unauthorized")
        || low.contains("expired token")
    {
        ProviderFailureKind::AuthError
    } else if low.contains("model_not_found")
        || low.contains("model not found")
        || low.contains("unknown model")
        || low.contains("invalid model")
        || low.contains("invalid model selection")
        || low.contains("--effort is not supported")
        || low.contains("unsupported model")
        || (low.contains("model") && low.contains("does not exist"))
    {
        ProviderFailureKind::ModelError
    } else {
        ProviderFailureKind::Other
    };

    let short_line = match kind {
        ProviderFailureKind::QuotaExceeded => {
            let mut parts = vec!["Quota exhausted (429)".to_string()];
            if let Some(ref m) = affected_model {
                parts.push(m.clone());
            }
            if low.contains("per day") || low.contains("per_day") {
                parts.push("daily limit reached".into());
            }
            if let Some(secs) = retry_after_secs {
                parts.push(format!("retry in {}", format_duration_human(secs)));
            }
            parts.join(" · ")
        }
        ProviderFailureKind::AuthError
        | ProviderFailureKind::BillingError
        | ProviderFailureKind::ModelError => {
            let clean = primary
                .lines()
                .map(str::trim)
                .find(|l| {
                    !l.is_empty() && !l.starts_with("CLI driver `") && !l.starts_with("AGY_ERROR:")
                })
                .unwrap_or_else(|| primary.trim());
            format!("{}: {}", kind.label(), truncate_one_line(clean, 140))
        }
        ProviderFailureKind::Other => {
            let clean = primary
                .lines()
                .map(str::trim)
                .filter(|l| !l.is_empty() && !l.starts_with("AGY_ERROR:"))
                .take(2)
                .collect::<Vec<_>>()
                .join(" — ");
            if clean.is_empty() {
                truncate_one_line(raw, 160)
            } else {
                truncate_one_line(&clean, 160)
            }
        }
    };

    ProviderFailureSummary {
        kind,
        short_line,
        retry_after_secs,
        affected_model,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeAuthStatus {
    pub logged_in: bool,
    pub auth_method: String,
    pub api_provider: Option<String>,
}

/// Parse JSON output from `claude auth status --json`, ignoring any trailing terminal noise.
pub fn parse_claude_auth_status_json(raw: &str) -> Option<ClaudeAuthStatus> {
    let start = raw.find('{')?;
    let val = serde_json::Deserializer::from_str(&raw[start..])
        .into_iter::<serde_json::Value>()
        .next()?
        .ok()?;
    let logged_in = val.get("loggedIn")?.as_bool()?;
    let auth_method = val
        .get("authMethod")
        .and_then(|s| s.as_str())
        .unwrap_or("none")
        .to_string();
    let api_provider = val
        .get("apiProvider")
        .and_then(|s| s.as_str())
        .map(|s| s.to_string());
    Some(ClaudeAuthStatus {
        logged_in,
        auth_method,
        api_provider,
    })
}

/// Probe `claude auth status --json` with a tight timeout. Returns `None` if the binary is not
/// `claude` or if the probe times out / does not return valid JSON.
pub async fn probe_claude_cli_auth(bin: &str) -> Option<ClaudeAuthStatus> {
    if detect_cli_family(bin) != "claude" {
        return None;
    }
    let out = tokio::time::timeout(
        Duration::from_secs(2),
        Command::new(bin)
            .args(["auth", "status", "--json"])
            .stdin(Stdio::null())
            .output(),
    )
    .await
    .ok()?
    .ok()?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    parse_claude_auth_status_json(&stdout).or_else(|| parse_claude_auth_status_json(&stderr))
}

/// Parse `agy models` stdout lines (`<slug>\t<Display Name>`), skipping header banners.
pub fn parse_agy_models_output(raw: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for raw_line in raw.lines() {
        let line = raw_line.rsplit('\r').next().unwrap_or(raw_line);
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with("Fetching ")
            || trimmed.starts_with("Available ")
            || trimmed.starts_with("Error:")
        {
            continue;
        }
        let (id, label) = if let Some((l, r)) = trimmed.split_once('\t') {
            (l.trim(), r.trim())
        } else {
            let mut parts = trimmed.splitn(2, "  ");
            let l = parts.next().unwrap_or("").trim();
            let r = parts.next().unwrap_or("").trim();
            if l.is_empty() || l.contains(' ') {
                continue;
            }
            (l, if r.is_empty() { l } else { r })
        };
        if !id.is_empty() && !id.contains(' ') && seen.insert(id.to_string()) {
            out.push((
                id.to_string(),
                if label.is_empty() {
                    id.to_string()
                } else {
                    label.to_string()
                },
            ));
        }
    }
    out
}

#[derive(Debug, Clone, Serialize)]
pub struct DriverModelInfo {
    pub id: String,
    pub label: String,
    /// `"live" | "configured" | "preset" | "ledger"`
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier_note: Option<String>,
    pub effort_baked: bool,
    pub ledger_runs: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ledger_ok_rate: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ledger_avg_wall_s: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ledger_avg_tokens: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cooldown: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct DriverCatalogEntry {
    pub name: String,
    pub kind: String,
    pub family: String,
    pub runnable: bool,
    pub auth_ok: bool,
    pub auth_status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub billing_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    pub supports_effort: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unattended_flag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_cooldown: Option<String>,
    pub models: Vec<DriverModelInfo>,
}

#[derive(Default)]
struct LedgerModelAgg {
    runs: usize,
    ok_runs: usize,
    total_wall_ms: u64,
    total_in: u64,
    total_cached: u64,
    total_out: u64,
    usage_runs: usize,
}

fn model_matches_key(model_id: &str, key: &str) -> bool {
    if model_id.eq_ignore_ascii_case(key) {
        return true;
    }
    let m_low = model_id.to_ascii_lowercase();
    let k_low = key.to_ascii_lowercase();
    m_low.starts_with(&format!("{k_low}-")) || k_low.starts_with(&format!("{m_low}-"))
}

fn find_cooldown_for_model(
    driver_name: &str,
    model_id: &str,
    cooldowns: &BTreeMap<(String, String), String>,
) -> Option<String> {
    if let Some(msg) = cooldowns.get(&(driver_name.to_string(), "*".into())) {
        return Some(msg.clone());
    }
    if let Some(msg) = cooldowns.get(&(driver_name.to_string(), model_id.to_string())) {
        return Some(msg.clone());
    }
    for ((drv, mkey), msg) in cooldowns {
        if drv != driver_name {
            continue;
        }
        if !mkey.is_empty() && mkey != "*" && model_matches_key(model_id, mkey) {
            return Some(msg.clone());
        }
    }
    None
}

/// Refresh live cooldown strings on a cached `DriverCatalogEntry` slice.
pub fn apply_cooldowns_to_catalog(
    entries: &mut [DriverCatalogEntry],
    cooldowns: &BTreeMap<(String, String), String>,
) {
    for drv in entries {
        drv.default_cooldown = cooldowns
            .get(&(drv.name.clone(), "*".into()))
            .or_else(|| cooldowns.get(&(drv.name.clone(), String::new())))
            .cloned();
        for m in &mut drv.models {
            m.cooldown = find_cooldown_for_model(&drv.name, &m.id, cooldowns);
        }
    }
}

fn describe_agy_model_tier(id: &str) -> Option<String> {
    let low = id.to_ascii_lowercase();
    let effort = if low.ends_with("-xhigh") {
        Some("xhigh")
    } else if low.ends_with("-high") {
        Some("high")
    } else if low.ends_with("-medium") {
        Some("medium")
    } else if low.ends_with("-low") {
        Some("low")
    } else if low.ends_with("-max") {
        Some("max")
    } else {
        None
    };
    let family = if low.contains("flash") {
        Some("Fast / higher quota")
    } else if low.contains("neon") || low.contains("pro") {
        Some("Reasoning tier")
    } else {
        None
    };
    match (family, effort) {
        (Some(f), Some(e)) => Some(format!("{f} · effort baked ({e})")),
        (None, Some(e)) => Some(format!("Effort baked into slug ({e})")),
        (Some(f), None) => Some(f.to_string()),
        (None, None) => None,
    }
}

/// Probe configured drivers for live/preset model catalogs, auth/billing status, local `.ledger/`
/// telemetry, and any active provider cooldowns. Zero LLM generation tokens are spent.
pub async fn probe_driver_catalog(
    ws_root: &Path,
    drivers: &DriversFile,
    cooldowns: &BTreeMap<(String, String), String>,
) -> Vec<DriverCatalogEntry> {
    let ledger_entries = crate::ledger::load_run_ledger(ws_root, None);
    let mut agg_by_driver_model: BTreeMap<(String, String), LedgerModelAgg> = BTreeMap::new();
    for entry in &ledger_entries {
        let Some(ref m) = entry.model else {
            continue;
        };
        let m_clean = m.trim();
        if m_clean.is_empty() {
            continue;
        }
        let bucket = agg_by_driver_model
            .entry((entry.driver.clone(), m_clean.to_string()))
            .or_default();
        bucket.runs += 1;
        let out_low = entry.raw_outcome.to_ascii_lowercase();
        if matches!(out_low.as_str(), "ok" | "pass") {
            bucket.ok_runs += 1;
        }
        bucket.total_wall_ms += entry.wall_ms;
        if !entry.requests.is_empty() {
            bucket.usage_runs += 1;
            for req in &entry.requests {
                bucket.total_in += req.input_tokens;
                bucket.total_cached += req.cache_read_tokens;
                bucket.total_out += req.output_tokens;
            }
        }
    }

    let anthropic_key_set = std::env::var("ANTHROPIC_API_KEY").is_ok_and(|v| !v.trim().is_empty());

    let mut handles = Vec::new();
    for (name, cfg) in &drivers.drivers {
        let name = name.clone();
        let cfg = cfg.clone();
        let cooldowns_c = cooldowns.clone();
        handles.push(tokio::spawn(async move {
            let runnable = is_driver_runnable(&cfg);
            let default_cooldown = cooldowns_c
                .get(&(name.clone(), "*".into()))
                .or_else(|| cooldowns_c.get(&(name.clone(), String::new())))
                .cloned();
            let unattended_flag =
                dev_driver_unattended_flag_description(&cfg).map(|s| s.to_string());
            match cfg {
                DriverConfig::Cli { cmd, .. } => {
                    let bin = cmd.first().cloned().unwrap_or_default();
                    let family = detect_cli_family(&bin).to_string();
                    let configured_model = cli_flag_value(&cmd, "--model")
                        .or_else(|| cli_flag_value(&cmd, "-m"))
                        .map(|s| s.to_string());
                    let mut models: Vec<DriverModelInfo> = Vec::new();
                    let mut auth_ok = runnable;
                    let mut auth_status = if runnable {
                        format!("CLI ready (`{bin}`)")
                    } else {
                        format!("Missing binary `{bin}` on PATH")
                    };
                    let mut billing_note: Option<String> = None;
                    let supports_effort = matches!(
                        family.as_str(),
                        "claude" | "codex" | "agy"
                    );

                    if runnable {
                        match family.as_str() {
                            "agy" => {
                                match tokio::time::timeout(
                                    Duration::from_secs(4),
                                    Command::new(&bin)
                                        .arg("models")
                                        .stdin(Stdio::null())
                                        .output(),
                                )
                                .await
                                {
                                    Ok(Ok(out)) if out.status.success() => {
                                        let parsed = parse_agy_models_output(
                                            &String::from_utf8_lossy(&out.stdout),
                                        );
                                        if parsed.is_empty() {
                                            auth_status =
                                                "CLI ready (`agy models` returned empty list)"
                                                    .into();
                                        } else {
                                            auth_status = format!(
                                                "CLI ready · {} live models",
                                                parsed.len()
                                            );
                                            for (id, label) in parsed {
                                                let baked = agy_model_disallows_effort_flag(&id);
                                                let tier_note = describe_agy_model_tier(&id);
                                                models.push(DriverModelInfo {
                                                    id,
                                                    label,
                                                    source: "live".into(),
                                                    tier_note,
                                                    effort_baked: baked,
                                                    ledger_runs: 0,
                                                    ledger_ok_rate: None,
                                                    ledger_avg_wall_s: None,
                                                    ledger_avg_tokens: None,
                                                    cooldown: None,
                                                });
                                            }
                                        }
                                    }
                                    Ok(Ok(out)) => {
                                        let err = String::from_utf8_lossy(&out.stderr);
                                        let classified = classify_driver_error(&err);
                                        auth_ok = false;
                                        auth_status = format!(
                                            "`agy models` failed (exit {:?}): {}",
                                            out.status.code(),
                                            classified.short_line
                                        );
                                    }
                                    _ => {
                                        auth_status =
                                            "CLI ready (`agy models` timed out; type custom slug)"
                                                .into();
                                    }
                                }
                            }
                            "claude" => {
                                if let Some(st) = probe_claude_cli_auth(&bin).await {
                                    if st.logged_in {
                                        auth_ok = true;
                                        auth_status = format!("Logged in ({})", st.auth_method);
                                        if anthropic_key_set {
                                            billing_note = Some(
                                                "ANTHROPIC_API_KEY is exported — `claude` bills API instead of Pro/Max subscription."
                                                    .into(),
                                            );
                                        }
                                    } else if anthropic_key_set {
                                        auth_ok = true;
                                        auth_status = "API key (ANTHROPIC_API_KEY)".into();
                                        billing_note = Some(
                                            "Using metered ANTHROPIC_API_KEY (not logged into claude.ai)."
                                                .into(),
                                        );
                                    } else {
                                        auth_ok = false;
                                        auth_status =
                                            "Not logged in — run `claude auth login`".into();
                                    }
                                } else if anthropic_key_set {
                                    billing_note = Some(
                                        "ANTHROPIC_API_KEY is exported — `claude` bills API instead of Pro/Max subscription."
                                            .into(),
                                    );
                                }
                                for (id, label, note) in [
                                    (
                                        "opus",
                                        "Claude Opus (alias)",
                                        "Strongest reasoning · best for hard proofs & refereeing",
                                    ),
                                    (
                                        "sonnet",
                                        "Claude Sonnet (alias)",
                                        "Balanced speed & proof quality",
                                    ),
                                    (
                                        "haiku",
                                        "Claude Haiku (alias)",
                                        "Fast & low quota · best for mechanical fixes",
                                    ),
                                    ("claude-opus-4-6", "Claude Opus 4.6", "Pinned Opus slug"),
                                    (
                                        "claude-sonnet-4-6",
                                        "Claude Sonnet 4.6",
                                        "Pinned Sonnet slug",
                                    ),
                                    ("claude-haiku-4-5", "Claude Haiku 4.5", "Pinned Haiku slug"),
                                ] {
                                    models.push(DriverModelInfo {
                                        id: id.into(),
                                        label: label.into(),
                                        source: "preset".into(),
                                        tier_note: Some(note.into()),
                                        effort_baked: false,
                                        ledger_runs: 0,
                                        ledger_ok_rate: None,
                                        ledger_avg_wall_s: None,
                                        ledger_avg_tokens: None,
                                        cooldown: None,
                                    });
                                }
                            }
                            "codex" => {
                                if std::env::var("OPENAI_API_KEY")
                                    .is_ok_and(|v| !v.trim().is_empty())
                                {
                                    auth_status = "CLI ready (OPENAI_API_KEY set)".into();
                                }
                                for (id, label, note) in [
                                    ("gpt-5.4", "GPT-5.4", "Flagship reasoning"),
                                    ("gpt-5.3-codex", "GPT-5.3 Codex", "Coding & proof scripts"),
                                    ("o3", "o3", "Deep math reasoning"),
                                    ("o4-mini", "o4-mini", "Fast reasoning"),
                                ] {
                                    models.push(DriverModelInfo {
                                        id: id.into(),
                                        label: label.into(),
                                        source: "preset".into(),
                                        tier_note: Some(note.into()),
                                        effort_baked: false,
                                        ledger_runs: 0,
                                        ledger_ok_rate: None,
                                        ledger_avg_wall_s: None,
                                        ledger_avg_tokens: None,
                                        cooldown: None,
                                    });
                                }
                            }
                            "gemini" => {
                                for (id, label, note) in [
                                    ("gemini-2.5-pro", "Gemini 2.5 Pro", "Reasoning tier"),
                                    (
                                        "gemini-2.5-flash",
                                        "Gemini 2.5 Flash",
                                        "Fast / higher quota",
                                    ),
                                ] {
                                    models.push(DriverModelInfo {
                                        id: id.into(),
                                        label: label.into(),
                                        source: "preset".into(),
                                        tier_note: Some(note.into()),
                                        effort_baked: false,
                                        ledger_runs: 0,
                                        ledger_ok_rate: None,
                                        ledger_avg_wall_s: None,
                                        ledger_avg_tokens: None,
                                        cooldown: None,
                                    });
                                }
                            }
                            _ => {}
                        }
                    }

                    if let Some(ref cm) = configured_model
                        && !models.iter().any(|m| m.id == *cm)
                    {
                        models.insert(
                            0,
                            DriverModelInfo {
                                id: cm.clone(),
                                label: format!("{cm} (configured)"),
                                source: "configured".into(),
                                tier_note: Some("Pinned in drivers.toml".into()),
                                effort_baked: family == "agy" && agy_model_has_baked_effort(cm),
                                ledger_runs: 0,
                                ledger_ok_rate: None,
                                ledger_avg_wall_s: None,
                                ledger_avg_tokens: None,
                                cooldown: None,
                            },
                        );
                    }

                    DriverCatalogEntry {
                        name,
                        kind: "cli".into(),
                        family,
                        runnable,
                        auth_ok,
                        auth_status,
                        billing_note,
                        default_model: configured_model,
                        supports_effort,
                        unattended_flag,
                        default_cooldown,
                        models,
                    }
                }
                DriverConfig::OpenAiCompat {
                    base_url,
                    model,
                    api_key_env,
                    ..
                } => {
                    let is_local = url::Url::parse(&base_url)
                        .ok()
                        .and_then(|u| u.host_str().map(|h| matches!(h, "127.0.0.1" | "localhost" | "::1")))
                        .unwrap_or(false);
                    let auth_status = match api_key_env.as_deref().filter(|s| !s.trim().is_empty()) {
                        Some(k) if runnable => format!("API key set (`{k}`)"),
                        Some(k) => format!("Missing env `{k}`"),
                        None if runnable => format!("Local server reachable ({base_url})"),
                        None => format!("Local server unreachable ({base_url})"),
                    };
                    let mut models = vec![DriverModelInfo {
                        id: model.clone(),
                        label: format!("{model} (default)"),
                        source: "configured".into(),
                        tier_note: Some(if is_local {
                            "Local OpenAI-compat endpoint".into()
                        } else {
                            "Configured in drivers.toml".into()
                        }),
                        effort_baked: false,
                        ledger_runs: 0,
                        ledger_ok_rate: None,
                        ledger_avg_wall_s: None,
                        ledger_avg_tokens: None,
                        cooldown: None,
                    }];
                    if is_local && runnable {
                        let url = format!("{}/models", base_url.trim_end_matches('/'));
                        if let Ok(Ok(resp)) = tokio::time::timeout(
                            Duration::from_millis(1500),
                            reqwest::Client::new().get(&url).send(),
                        )
                        .await
                            && resp.status().is_success()
                            && let Ok(v) = resp.json::<serde_json::Value>().await
                            && let Some(arr) = v.get("data").and_then(|d| d.as_array())
                        {
                            for item in arr {
                                if let Some(id) = item.get("id").and_then(|s| s.as_str())
                                    && !models.iter().any(|m| m.id == id)
                                {
                                    models.push(DriverModelInfo {
                                        id: id.into(),
                                        label: id.into(),
                                        source: "live".into(),
                                        tier_note: Some("Loaded on local server".into()),
                                        effort_baked: false,
                                        ledger_runs: 0,
                                        ledger_ok_rate: None,
                                        ledger_avg_wall_s: None,
                                        ledger_avg_tokens: None,
                                        cooldown: None,
                                    });
                                }
                            }
                        }
                    }
                    let billing_note = if api_key_env.is_some() {
                        Some("Metered API endpoint".into())
                    } else {
                        Some("Local endpoint (no API billing)".into())
                    };
                    DriverCatalogEntry {
                        name,
                        kind: "openai_compat".into(),
                        family: "openai_compat".into(),
                        runnable,
                        auth_ok: runnable,
                        auth_status,
                        billing_note,
                        default_model: Some(model),
                        supports_effort: base_url.contains("api.openai.com"),
                        unattended_flag: None,
                        default_cooldown,
                        models,
                    }
                }
                DriverConfig::Anthropic {
                    model, api_key_env, ..
                } => {
                    let auth_status = if runnable {
                        format!("API key set (`{api_key_env}`)")
                    } else {
                        format!("Missing env `{api_key_env}`")
                    };
                    let mut models = vec![DriverModelInfo {
                        id: model.clone(),
                        label: format!("{model} (default)"),
                        source: "configured".into(),
                        tier_note: Some("Configured in drivers.toml".into()),
                        effort_baked: false,
                        ledger_runs: 0,
                        ledger_ok_rate: None,
                        ledger_avg_wall_s: None,
                        ledger_avg_tokens: None,
                        cooldown: None,
                    }];
                    for (id, label, note) in [
                        ("claude-opus-4-6", "Claude Opus 4.6", "Flagship reasoning"),
                        ("claude-sonnet-4-6", "Claude Sonnet 4.6", "Balanced reasoning"),
                        ("claude-haiku-4-5", "Claude Haiku 4.5", "Fast / low cost"),
                    ] {
                        if !models.iter().any(|m| m.id == id) {
                            models.push(DriverModelInfo {
                                id: id.into(),
                                label: label.into(),
                                source: "preset".into(),
                                tier_note: Some(note.into()),
                                effort_baked: false,
                                ledger_runs: 0,
                                ledger_ok_rate: None,
                                ledger_avg_wall_s: None,
                                ledger_avg_tokens: None,
                                cooldown: None,
                            });
                        }
                    }
                    DriverCatalogEntry {
                        name,
                        kind: "anthropic".into(),
                        family: "anthropic".into(),
                        runnable,
                        auth_ok: runnable,
                        auth_status,
                        billing_note: Some("Metered Anthropic API".into()),
                        default_model: Some(model),
                        supports_effort: true,
                        unattended_flag: None,
                        default_cooldown,
                        models,
                    }
                }
            }
        }));
    }

    let mut entries = Vec::with_capacity(handles.len());
    for h in handles {
        if let Ok(mut entry) = h.await {
            // Merge any historical models from `.ledger/` not already listed
            let ledger_models_for_drv: Vec<String> = agg_by_driver_model
                .keys()
                .filter(|(d, _)| d == &entry.name)
                .map(|(_, m)| m.clone())
                .collect();
            for lm in ledger_models_for_drv {
                if !entry.models.iter().any(|m| model_matches_key(&m.id, &lm)) {
                    entry.models.push(DriverModelInfo {
                        id: lm.clone(),
                        label: lm.clone(),
                        source: "ledger".into(),
                        tier_note: Some("Seen in local run ledger".into()),
                        effort_baked: entry.family == "agy" && agy_model_has_baked_effort(&lm),
                        ledger_runs: 0,
                        ledger_ok_rate: None,
                        ledger_avg_wall_s: None,
                        ledger_avg_tokens: None,
                        cooldown: None,
                    });
                }
            }

            // Enrich each model with matching ledger stats + active provider cooldowns
            for m in &mut entry.models {
                let mut total_runs = 0usize;
                let mut total_ok = 0usize;
                let mut total_wall = 0u64;
                let mut total_in = 0u64;
                let mut total_cached = 0u64;
                let mut total_out = 0u64;
                let mut usage_runs = 0usize;
                for ((d, lm), agg) in &agg_by_driver_model {
                    if d == &entry.name && model_matches_key(&m.id, lm) {
                        total_runs += agg.runs;
                        total_ok += agg.ok_runs;
                        total_wall += agg.total_wall_ms;
                        total_in += agg.total_in;
                        total_cached += agg.total_cached;
                        total_out += agg.total_out;
                        usage_runs += agg.usage_runs;
                    }
                }
                if total_runs > 0 {
                    m.ledger_runs = total_runs;
                    let pct = (total_ok * 100) / total_runs;
                    m.ledger_ok_rate = Some(format!("{pct}% ({total_ok}/{total_runs})"));
                    m.ledger_avg_wall_s =
                        Some(((total_wall as f64 / total_runs as f64) / 100.0).round() / 10.0);
                    if usage_runs > 0 {
                        let u = TokenUsage {
                            input_tokens: total_in / usage_runs as u64,
                            cache_write_tokens: 0,
                            cache_read_tokens: total_cached / usage_runs as u64,
                            output_tokens: total_out / usage_runs as u64,
                        };
                        m.ledger_avg_tokens = Some(format_usage_compact(&u));
                    }
                }
                m.cooldown = find_cooldown_for_model(&entry.name, &m.id, cooldowns);
            }
            entries.push(entry);
        }
    }
    entries.sort_by(|a, b| {
        b.runnable
            .cmp(&a.runnable)
            .then_with(|| a.name.cmp(&b.name))
    });
    entries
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
        assert!(rp.contains("1 | def check():"));
        assert!(rp.contains("2 |     assert 2 + 2 == 4"));
        assert!(rp.contains("`t1/base`"));
        assert!(rp.contains("[from thread `t1`] `alpha_c`"));
        assert!(rp.contains("T1-only cocycle normalization"));
    }

    #[test]
    fn parses_openai_compat_and_legacy_alias() {
        let toml_new = "[drivers.local]\nkind = \"openai_compat\"\nbase_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"qwen2.5:32b\"\n";
        let df: DriversFile = toml::from_str(toml_new).unwrap();
        assert!(matches!(
            df.drivers["local"],
            DriverConfig::OpenAiCompat { .. }
        ));

        let toml_old = "[drivers.local]\nkind = \"open_ai_compat\"\nbase_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"qwen2.5:32b\"\n";
        let df2: DriversFile = toml::from_str(toml_old).unwrap();
        assert!(matches!(
            df2.drivers["local"],
            DriverConfig::OpenAiCompat { .. }
        ));
    }

    #[test]
    fn detects_runnable_vs_unconfigured_drivers() {
        let missing_cli = DriverConfig::Cli {
            cmd: vec!["autocrank-definitely-nonexistent-binary-xyz".into()],
            stdin_prompt: true,
        };
        assert!(!is_driver_runnable(&missing_cli));

        let present_cli = DriverConfig::Cli {
            cmd: vec!["sh".into()],
            stdin_prompt: true,
        };
        assert!(is_driver_runnable(&present_cli));

        let missing_key = DriverConfig::Anthropic {
            model: "claude-sonnet-4-20250514".into(),
            api_key_env: "AUTOCRANK_DEFINITELY_UNSET_KEY_XYZ".into(),
            max_tokens: 4096,
        };
        assert!(!is_driver_runnable(&missing_key));

        let dead_local = DriverConfig::OpenAiCompat {
            base_url: "http://127.0.0.1:1/v1".into(),
            model: "local".into(),
            api_key_env: None,
            max_tokens: Some(1024),
        };
        assert!(!is_driver_runnable(&dead_local));
    }

    #[test]
    fn claude_referee_is_locked_down_and_uncached_while_dev_keeps_tools_and_cache() {
        let cmd = vec!["claude".into(), "-p".into()];

        // Referee mode: zero tools, strict MCP, no slash commands, empty setting sources,
        // short system prompt, json output, DISABLE_PROMPT_CACHING=1, NEVER --bare
        let ref_opts = InvokeOptions {
            role: DriverRole::Referee,
            model: Some("sonnet".into()),
            effort: Some(EffortLevel::High),
            no_session_persistence: true,
            cook_worker: false,
        };
        let prep_ref = prepare_cli_invocation(&cmd, true, &ref_opts, true).unwrap();
        assert_eq!(prep_ref.bin, "claude");
        assert!(prep_ref.args.windows(2).any(|w| w == ["--tools", ""]));
        assert!(prep_ref.args.contains(&"--strict-mcp-config".to_string()));
        assert!(
            prep_ref
                .args
                .contains(&"--disable-slash-commands".to_string())
        );
        assert!(
            prep_ref
                .args
                .windows(2)
                .any(|w| w == ["--setting-sources", ""])
        );
        assert!(
            prep_ref
                .args
                .windows(2)
                .any(|w| w == ["--output-format", "json"])
        );
        assert!(prep_ref.args.windows(2).any(|w| w == ["--model", "sonnet"]));
        assert!(prep_ref.args.windows(2).any(|w| w == ["--effort", "high"]));
        assert!(
            prep_ref
                .args
                .contains(&"--no-session-persistence".to_string())
        );
        assert!(!prep_ref.args.contains(&"--bare".to_string()));
        assert_eq!(
            prep_ref.env_overrides,
            vec![("DISABLE_PROMPT_CACHING".to_string(), "1".to_string())]
        );
        assert!(
            prep_ref
                .warnings
                .iter()
                .any(|w| w.contains("ANTHROPIC_API_KEY")),
            "must warn when ANTHROPIC_API_KEY overrides Pro/Max subscription"
        );

        // Dev mode: keeps tools + prompt caching ON, strips stray user MCPs
        let dev_opts = InvokeOptions {
            role: DriverRole::Dev,
            model: None,
            effort: Some(EffortLevel::Medium),
            no_session_persistence: false,
            cook_worker: false,
        };
        let prep_dev = prepare_cli_invocation(&cmd, true, &dev_opts, false).unwrap();
        assert!(prep_dev.args.contains(&"--strict-mcp-config".to_string()));
        assert!(!prep_dev.args.contains(&"--tools".to_string()));
        assert!(prep_dev.env_overrides.is_empty());
        assert!(prep_dev.warnings.is_empty());
        assert!(
            prep_dev
                .args
                .windows(2)
                .any(|w| w == ["--effort", "medium"])
        );

        // Codex CLI inserts flags before trailing stdin `-`
        let codex_cmd = vec!["codex".into(), "exec".into(), "-".into()];
        let prep_codex = prepare_cli_invocation(&codex_cmd, true, &ref_opts, false).unwrap();
        assert_eq!(prep_codex.args.last().map(String::as_str), Some("-"));
        assert!(
            prep_codex
                .args
                .windows(2)
                .any(|w| w == ["--sandbox", "read-only"])
        );
        assert!(prep_codex.args.iter().any(|a| a == "--skip-git-repo-check"));
        assert!(prep_codex.args.windows(2).any(|w| w == ["-m", "sonnet"]));
        assert!(
            prep_codex
                .args
                .iter()
                .any(|a| a == "model_reasoning_effort=\"high\"")
        );
    }

    #[test]
    fn blind_referee_runs_in_empty_isolated_tempdir_and_resolves_relative_bin() {
        let ws_dir = tempdir().unwrap();
        fs::write(ws_dir.path().join("secret-notes.txt"), "do not read").unwrap();
        let script_dir = ws_dir.path().join("bin");
        fs::create_dir_all(&script_dir).unwrap();
        let script = script_dir.join("ref_cwd_probe.sh");
        fs::write(
            &script,
            "#!/bin/sh\ncat >/dev/null\nif [ -f secret-notes.txt ]; then\n  echo LEAKED\nelse\n  pwd\nfi\n",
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
            cmd: vec!["./bin/ref_cwd_probe.sh".into()],
            stdin_prompt: true,
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ref_opts = InvokeOptions {
            role: DriverRole::Referee,
            model: None,
            effort: None,
            no_session_persistence: true,
            cook_worker: true,
        };
        let inv = rt
            .block_on(invoke_driver_with_options(
                &drv,
                "audit prompt",
                ws_dir.path(),
                &ref_opts,
            ))
            .unwrap();
        let out = inv.text.trim();
        assert_ne!(out, "LEAKED", "blind referee must not see workspace files");
        assert_ne!(
            Path::new(out),
            ws_dir.path(),
            "blind referee cwd must be an isolated tempdir"
        );
        assert!(
            !Path::new(out).exists(),
            "isolated referee tempdir should be cleaned up on drop"
        );
    }

    #[test]
    fn context_prompt_includes_notes_used_by_check_stderr_scoped_routes_and_caps_proof_file() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        crate::workspace::create_card(root, "t1", "def1", "Base Def", CardKind::Definition)
            .unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Target Lemma", CardKind::Claim).unwrap();
        crate::workspace::create_card(root, "t1", "c2", "Downstream", CardKind::Claim).unwrap();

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
                        ran_at: chrono::Utc::now(),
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
    fn parses_claude_and_gemini_json_output_with_plain_fallback() {
        let claude_json = r#"{"type":"result","subtype":"success","is_error":false,"result":"```autocrank-verdict\nVERDICT: PASS\nSUMMARY: Solid.\n```","usage":{"input_tokens":1500,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":320},"modelUsage":{"claude-opus-4-6":{"inputTokens":1500,"outputTokens":320}}}"#;
        let p = parse_cli_json_output(claude_json).unwrap();
        assert!(p.text.contains("VERDICT: PASS"));
        assert_eq!(p.model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(
            p.usage,
            Some(TokenUsage {
                input_tokens: 1500,
                cache_write_tokens: 0,
                cache_read_tokens: 0,
                output_tokens: 320,
            })
        );

        let err_json = r#"{"type":"result","is_error":true,"result":"quota exceeded"}"#;
        assert!(parse_cli_json_output(err_json).is_err());

        let plain = "```autocrank-verdict\nVERDICT: GAP\nGAPS: Missing edge case.\n```";
        let p_plain = parse_cli_json_output(plain).unwrap();
        assert_eq!(p_plain.text, plain);
        assert!(p_plain.usage.is_none());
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
        };
        let opts = InvokeOptions {
            role: DriverRole::Referee,
            model: None,
            effort: Some(EffortLevel::High),
            no_session_persistence: false,
            cook_worker: false,
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let (v, notes, inv) = rt
            .block_on(invoke_referee_with_retry(
                &drv,
                "audit this",
                dir.path(),
                &opts,
            ))
            .unwrap();
        assert_eq!(v, RefereeVerdict::Pass);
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
            effort: Some("high".into()),
            notes: "Gaps: Check script is tautological.".into(),
            recorded_at: chrono::Utc::now(),
            check_file_hashes: BTreeMap::new(),
        });
        ev.record_referee_pass(RefereeRecord {
            verdict: RefereeVerdict::Gap,
            claim_hash: h,
            reviewer: "driver:codex-cli".into(),
            driver: Some("codex-cli".into()),
            model: Some("o3".into()),
            effort: Some("high".into()),
            notes: "Gaps: Boundary case p=2 missing.".into(),
            recorded_at: chrono::Utc::now() + chrono::Duration::seconds(5),
            check_file_hashes: BTreeMap::new(),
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
    fn agy_cli_prepares_stream_json_roles_effort_legacy_dash_p_and_parses_ndjson() {
        // Legacy `["agy", "-p"]` with stdin_prompt=true strips `-p` and upgrades to stream-json.
        let legacy_cmd = vec!["agy".to_string(), "-p".to_string()];
        let ref_opts = InvokeOptions {
            role: DriverRole::Referee,
            model: Some("gemini-3-pro".into()),
            effort: Some(EffortLevel::High),
            no_session_persistence: true,
            cook_worker: false,
        };
        let prep_ref = prepare_cli_invocation(&legacy_cmd, true, &ref_opts, false).unwrap();
        assert_eq!(prep_ref.harness, "cli:agy");
        assert!(prep_ref.stdin_stream_json);
        assert!(!prep_ref.args.contains(&"-p".to_string()));
        assert!(
            prep_ref
                .args
                .windows(2)
                .any(|w| w == ["--input-format", "stream-json"])
        );
        assert!(
            prep_ref
                .args
                .windows(2)
                .any(|w| w == ["--output-format", "stream-json"])
        );
        assert!(
            prep_ref
                .args
                .contains(&"--disable-slash-commands".to_string())
        );
        assert!(
            prep_ref
                .args
                .windows(2)
                .any(|w| w == ["--model", "gemini-3-pro"])
        );
        assert!(prep_ref.args.windows(2).any(|w| w == ["--effort", "high"]));

        // Dev role gets --dangerously-skip-permissions for headless worktree edits/checks.
        let def = DriversFile::default();
        let DriverConfig::Cli { cmd, stdin_prompt } = &def.drivers["agy-cli"] else {
            panic!("expected agy-cli to be Cli");
        };
        let dev_opts = InvokeOptions {
            role: DriverRole::Dev,
            model: None,
            effort: Some(EffortLevel::Medium),
            no_session_persistence: false,
            cook_worker: false,
        };
        let prep_dev = prepare_cli_invocation(cmd, *stdin_prompt, &dev_opts, false).unwrap();
        assert!(prep_dev.stdin_stream_json);
        assert!(
            prep_dev
                .args
                .contains(&"--dangerously-skip-permissions".to_string())
        );
        assert!(
            prep_dev
                .args
                .windows(2)
                .any(|w| w == ["--effort", "medium"])
        );

        // NDJSON stream-json parsing extracts response, model from init, and usage (+ thinking).
        let ndjson = concat!(
            r#"{"event":"init","conversation_id":"c1","init":{"model":"gemini-3-pro","cwd":"/tmp"}}"#,
            "\n",
            r#"{"event":"step_update","step_update":{"step_index":1,"state":"DONE"}}"#,
            "\n",
            r#"{"event":"result","result":{"conversation_id":"c1","status":"SUCCESS","response":"PASS: clean proof.","usage":{"input_tokens":2000,"output_tokens":400,"thinking_tokens":200,"cache_read_tokens":8000}}}"#,
            "\n"
        );
        let parsed = parse_cli_json_output(ndjson).unwrap();
        assert_eq!(parsed.text, "PASS: clean proof.");
        assert_eq!(parsed.model.as_deref(), Some("gemini-3-pro"));
        let u = parsed.usage.unwrap();
        assert_eq!(u.input_tokens, 2000);
        assert_eq!(u.cache_read_tokens, 8000);
        assert_eq!(u.output_tokens, 400);

        // Non-SUCCESS status fails cleanly instead of returning empty text.
        let err_ndjson =
            r#"{"event":"result","result":{"status":"ERROR","error":"auth required"}}"#;
        let err = parse_cli_json_output(err_ndjson).unwrap_err();
        assert!(err.to_string().contains("auth required"));
    }

    #[test]
    fn stream_summarizer_formats_agy_claude_plain_and_stderr_lines() {
        let mut s = StreamSummarizer::default();

        // agy init
        let init_lines = s.summarize_stdout_line(
            "agy",
            r#"{"event":"init","conversation_id":"05dac2ea-1234-5678","init":{"model":"gemini-3.1-pro","cwd":"/tmp"}}"#,
        );
        assert_eq!(
            init_lines,
            vec!["[agy] init · model=gemini-3.1-pro · conv=05dac2ea"]
        );

        // agy tool ACTIVE deduplicates repeated ACTIVE events on same step_index
        let active1 = s.summarize_stdout_line(
            "agy",
            r#"{"event":"step_update","step_update":{"step_index":7,"state":"ACTIVE","step_type":"tool","tool_name":"edit_file","tool_info":{"name":"edit_file","parameters":{"Path":"threads/kott/cards/c1.md"}}}}"#,
        );
        assert_eq!(
            active1,
            vec!["[agy] #7 tool edit_file: threads/kott/cards/c1.md"]
        );
        let active_dup = s.summarize_stdout_line(
            "agy",
            r#"{"event":"step_update","step_update":{"step_index":7,"state":"ACTIVE","step_type":"tool","tool_name":"edit_file","tool_info":{"name":"edit_file","parameters":{"Path":"threads/kott/cards/c1.md"}}}}"#,
        );
        assert!(active_dup.is_empty());

        // Fast DONE after ACTIVE is quiet; slow DONE (>= 1.0s) or ERROR emits cleanly
        let fast_done = s.summarize_stdout_line(
            "agy",
            r#"{"event":"step_update","step_update":{"step_index":7,"state":"DONE","step_type":"tool","tool_name":"edit_file","duration_seconds":0.08,"tool_info":{"name":"edit_file","output":"ok"}}}"#,
        );
        assert!(fast_done.is_empty());

        let slow_active = s.summarize_stdout_line(
            "agy",
            r#"{"event":"step_update","step_update":{"step_index":8,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"python3 checks/test.py"}}}}"#,
        );
        assert_eq!(
            slow_active,
            vec!["[agy] #8 tool run_command: python3 checks/test.py"]
        );
        let slow_done = s.summarize_stdout_line(
            "agy",
            r#"{"event":"step_update","step_update":{"step_index":8,"state":"DONE","step_type":"tool","tool_name":"run_command","duration_seconds":2.3,"tool_info":{"name":"run_command","output":"Command exited with code 1\nAssertionError"}}}"#,
        );
        assert_eq!(slow_done, vec!["[agy] #8 tool run_command (exit 1, 2.3s)"]);

        let err_done = s.summarize_stdout_line(
            "agy",
            r#"{"event":"step_update","step_update":{"step_index":9,"state":"DONE","step_type":"tool","tool_name":"read_file","duration_seconds":0.1,"tool_info":{"name":"read_file","error":{"type":"not_found","message":"missing.md"}}}}"#,
        );
        assert_eq!(
            err_done,
            vec!["[agy] #9 tool read_file ERROR (0.1s): not_found: missing.md"]
        );

        // agy agent_response buffers ACTIVE text_delta without spamming and emits first line on DONE
        let delta1 = s.summarize_stdout_line(
            "agy",
            r#"{"event":"step_update","step_update":{"step_index":10,"state":"ACTIVE","step_type":"agent_response","text_delta":"Updated proof "}}"#,
        );
        assert!(delta1.is_empty());
        let delta2 = s.summarize_stdout_line(
            "agy",
            r#"{"event":"step_update","step_update":{"step_index":10,"state":"ACTIVE","step_type":"agent_response","text_delta":"and check.\nMore details."}}"#,
        );
        assert!(delta2.is_empty());
        let reply = s.summarize_stdout_line(
            "agy",
            r#"{"event":"step_update","step_update":{"step_index":10,"state":"DONE","step_type":"agent_response","text_delta":"\n","duration_seconds":4.2,"usage":{"input_tokens":1200,"cache_read_tokens":4000,"output_tokens":210}}}"#,
        );
        assert_eq!(
            reply,
            vec!["[agy] #10 reply (4.2s, in=1.2k cached=4.0k out=210): Updated proof and check."]
        );

        // agy result
        let res = s.summarize_stdout_line(
            "agy",
            r#"{"event":"result","result":{"status":"SUCCESS","duration_seconds":12.4,"num_turns":3,"usage":{"input_tokens":2000,"cache_read_tokens":7000,"output_tokens":500}}}"#,
        );
        assert_eq!(
            res,
            vec!["[agy] result SUCCESS (12.4s, 3 turns, in=2.0k cached=7.0k out=500)"]
        );

        // claude stream-json events
        let mut sc = StreamSummarizer::default();
        assert_eq!(
            sc.summarize_stdout_line(
                "claude",
                r#"{"type":"system","subtype":"init","model":"claude-sonnet-4-6","session_id":"abcdef123456"}"#,
            ),
            vec!["[claude] init · model=claude-sonnet-4-6 · session=abcdef12"]
        );
        assert_eq!(
            sc.summarize_stdout_line(
                "claude",
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Inspecting card."},{"type":"tool_use","name":"Edit","input":{"file_path":"threads/t1/cards/c1.md"}}]}}"#,
            ),
            vec![
                "[claude] Inspecting card.",
                "[claude] tool Edit: threads/t1/cards/c1.md",
            ]
        );
        assert_eq!(
            sc.summarize_stdout_line(
                "claude",
                r#"{"type":"user","message":{"content":[{"type":"tool_result","is_error":true,"content":"permission denied"}]}}"#,
            ),
            vec!["[claude] tool ERROR: permission denied"]
        );
        assert_eq!(
            sc.summarize_stdout_line(
                "claude",
                r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":3500,"num_turns":2,"usage":{"input_tokens":1500,"cache_creation_input_tokens":0,"cache_read_input_tokens":500,"output_tokens":200}}"#,
            ),
            vec!["[claude] result success (3.5s, 2 turns, in=1.5k cached=500 out=200)"]
        );

        // Plain stdout & stderr lines
        assert_eq!(
            sc.summarize_stdout_line("codex", "Applying patch to c1.md"),
            vec!["[codex] Applying patch to c1.md"]
        );
        assert_eq!(
            StreamSummarizer::summarize_stderr_line("  Error 429: rate limit exceeded  "),
            Some("[stderr] Error 429: rate limit exceeded".into())
        );
    }

    #[test]
    fn claude_dev_stream_json_cook_worker_env_and_path_prepend() {
        let cmd = vec!["claude".into(), "-p".into()];
        let opts = InvokeOptions {
            role: DriverRole::Dev,
            model: None,
            effort: Some(EffortLevel::High),
            no_session_persistence: false,
            cook_worker: true,
        };
        let prep = prepare_cli_invocation(&cmd, true, &opts, false).unwrap();
        assert!(
            prep.args
                .contains(&"--dangerously-skip-permissions".to_string()),
            "claude Dev workers must receive --dangerously-skip-permissions so non-interactive Edit/Write/Bash are allowed: {:?}",
            prep.args
        );
        assert!(
            prep.args
                .windows(2)
                .any(|w| w == ["--output-format", "stream-json"])
        );
        assert!(prep.args.contains(&"--verbose".to_string()));
        assert!(
            prep.env_overrides
                .contains(&(COOK_WORKER_ENV.to_string(), "1".to_string()))
        );

        // Respect explicit user permission flags without injecting a duplicate flag
        let custom_perm_cmd = vec![
            "claude".into(),
            "-p".into(),
            "--permission-mode".into(),
            "acceptEdits".into(),
        ];
        let prep_custom = prepare_cli_invocation(&custom_perm_cmd, true, &opts, false).unwrap();
        assert!(
            !prep_custom
                .args
                .contains(&"--dangerously-skip-permissions".to_string())
        );

        // Codex and Gemini Dev modes also unlock non-interactive workspace edits/checks
        let codex_dev = prepare_cli_invocation(
            &["codex".into(), "exec".into(), "-".into()],
            true,
            &opts,
            false,
        )
        .unwrap();
        assert_eq!(codex_dev.args.last().map(String::as_str), Some("-"));
        assert!(
            codex_dev
                .args
                .windows(2)
                .any(|w| w == ["--sandbox", "workspace-write"]),
            "codex Dev should pass --sandbox workspace-write before `-`: {:?}",
            codex_dev.args
        );
        let gemini_dev = prepare_cli_invocation(
            &["gemini".into(), "-p".into(), String::new()],
            true,
            &opts,
            false,
        )
        .unwrap();
        assert!(
            gemini_dev
                .args
                .windows(2)
                .any(|w| w == ["--approval-mode", "yolo"]),
            "gemini Dev should pass --approval-mode yolo: {:?}",
            gemini_dev.args
        );

        // Consent helper identifies auto-injected Dev permission flags and respects explicit overrides
        let def = DriversFile::default();
        assert_eq!(
            dev_driver_unattended_flag_description(&def.drivers["claude-code"]),
            Some("claude --dangerously-skip-permissions")
        );
        assert_eq!(
            dev_driver_unattended_flag_description(&def.drivers["agy-cli"]),
            Some("agy --dangerously-skip-permissions")
        );
        assert_eq!(
            dev_driver_unattended_flag_description(&def.drivers["codex-cli"]),
            Some("codex --sandbox workspace-write")
        );
        assert_eq!(
            dev_driver_unattended_flag_description(&def.drivers["gemini-cli"]),
            Some("gemini --approval-mode yolo")
        );
        assert_eq!(
            dev_driver_unattended_flag_description(&def.drivers["openai-api"]),
            None
        );
        assert_eq!(
            dev_driver_unattended_flag_description(&DriverConfig::Cli {
                cmd: custom_perm_cmd,
                stdin_prompt: true,
            }),
            None
        );
        assert_eq!(
            dev_driver_unattended_flag_description(&DriverConfig::Cli {
                cmd: vec!["/bin/sh".into(), "worker.sh".into()],
                stdin_prompt: true,
            }),
            None
        );

        // Claude multi-line stream-json parsing falls back to init model when modelUsage is absent
        let claude_stream = concat!(
            r#"{"type":"system","subtype":"init","model":"claude-sonnet-4-6","session_id":"s1"}"#,
            "\n",
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Working..."}]}}"#,
            "\n",
            r#"{"type":"result","subtype":"success","is_error":false,"result":"Done.","usage":{"input_tokens":300,"cache_creation_input_tokens":0,"cache_read_input_tokens":100,"output_tokens":50}}"#,
            "\n"
        );
        let parsed = parse_cli_json_output(claude_stream).unwrap();
        assert_eq!(parsed.text, "Done.");
        assert_eq!(parsed.model.as_deref(), Some("claude-sonnet-4-6"));
        assert_eq!(parsed.usage.unwrap().output_tokens, 50);

        // PATH prepending adds exe_dir once and avoids duplicates
        let dir_a = PathBuf::from("/opt/autocrank/bin");
        let dir_b = PathBuf::from("/usr/bin");
        let base_path = std::env::join_paths([&dir_b]).unwrap();
        let prepended = child_path_with_current_exe(Some(base_path.as_os_str()), Some(&dir_a))
            .expect("should prepend missing exe_dir");
        let parts: Vec<PathBuf> = std::env::split_paths(&prepended).collect();
        assert_eq!(parts[0], dir_a);
        assert_eq!(parts[1], dir_b);
        assert!(
            child_path_with_current_exe(Some(prepended.as_os_str()), Some(&dir_a)).is_none(),
            "should not duplicate exe_dir already on PATH"
        );
    }

    #[test]
    fn streaming_driver_emits_live_logs_and_cancel_kills_inflight_child() {
        let dir = tempdir().unwrap();
        let stream_script = dir.path().join("mock_stream_agy.sh");
        fs::write(
            &stream_script,
            concat!(
                "#!/bin/sh\n",
                "cat >/dev/null\n",
                "echo '{\"event\":\"init\",\"conversation_id\":\"abc12345-ff\",\"init\":{\"model\":\"gemini-test\"}}'\n",
                "echo \"worker_env=$AUTOCRANK_COOK_WORKER\" >&2\n",
                "echo '{\"event\":\"step_update\",\"step_update\":{\"step_index\":1,\"state\":\"ACTIVE\",\"step_type\":\"tool\",\"tool_name\":\"edit_file\",\"tool_info\":{\"name\":\"edit_file\",\"parameters\":{\"Path\":\"c1.md\"}}}}'\n",
                "echo '{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",\"response\":\"all good\",\"duration_seconds\":0.2,\"num_turns\":1,\"usage\":{\"input_tokens\":100,\"output_tokens\":20}}}'\n",
            ),
        )
        .unwrap();
        let sleep_script = dir.path().join("mock_sleep.sh");
        fs::write(&sleep_script, "#!/bin/sh\ncat >/dev/null\nsleep 30\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&stream_script, &sleep_script] {
                let mut perms = fs::metadata(p).unwrap().permissions();
                perms.set_mode(0o755);
                fs::set_permissions(p, perms).unwrap();
            }
        }

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            let drv = DriverConfig::Cli {
                cmd: vec![stream_script.to_string_lossy().to_string()],
                stdin_prompt: true,
            };
            let opts = InvokeOptions {
                role: DriverRole::Dev,
                model: None,
                effort: None,
                no_session_persistence: false,
                cook_worker: true,
            };
            let (tx, mut rx) = broadcast::channel::<String>(32);
            let inv = invoke_driver_with_options_streaming(
                &drv,
                "hello",
                dir.path(),
                &opts,
                Some(&tx),
                None,
            )
            .await
            .unwrap();
            assert_eq!(inv.text, "all good");
            assert_eq!(inv.model.as_deref(), Some("gemini-test"));

            let mut received = Vec::new();
            while let Ok(line) = rx.try_recv() {
                received.push(line);
            }
            assert!(
                received
                    .iter()
                    .any(|l| l.contains("[agy] init · model=gemini-test · conv=abc12345")),
                "missing init summary in {received:?}"
            );
            assert!(
                received.iter().any(|l| l.contains("[stderr] worker_env=1")),
                "missing AUTOCRANK_COOK_WORKER=1 stderr line in {received:?}"
            );
            assert!(
                received
                    .iter()
                    .any(|l| l.contains("[agy] #1 tool edit_file: c1.md")),
                "missing tool summary in {received:?}"
            );
            assert!(
                received.iter().any(|l| l.contains("[agy] result SUCCESS")),
                "missing result summary in {received:?}"
            );

            // Cancel terminates an in-flight child promptly instead of waiting 30s
            let sleep_drv = DriverConfig::Cli {
                cmd: vec![sleep_script.to_string_lossy().to_string()],
                stdin_prompt: true,
            };
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let started = Instant::now();
            let cancel_trigger = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(80)).await;
                let _ = cancel_tx.send(true);
            });
            let res = invoke_driver_with_options_streaming(
                &sleep_drv,
                "wait",
                dir.path(),
                &opts,
                Some(&tx),
                Some(cancel_rx),
            )
            .await;
            let _ = cancel_trigger.await;
            assert!(res.is_err(), "cancelled child must return Err");
            assert!(
                started.elapsed() < Duration::from_secs(5),
                "cancel took too long: {:?}",
                started.elapsed()
            );
        });
    }

    #[test]
    fn classifies_quota_auth_billing_model_and_agy_json_errors_cleanly() {
        let agy_429 = concat!(
            "CLI driver `agy` exited Some(3):\n",
            "error: agent executor error: Error 429, Message: You exceeded your current quota.\n",
            "* Quota exceeded for metric: generativelanguage.googleapis.com/generate_requests_per_model_per_day, limit: 250, model: gemini-3.1-pro.\n",
            "Please retry in 6h17m7.39s., Status: RESOURCE_EXHAUSTED, retryDelay:22627s\n",
            "AGY_ERROR: {\"short_error\":\"Error 429 RESOURCE_EXHAUSTED model: gemini-3.1-pro generate_requests_per_model_per_day retryDelay:22627s\",\"error_code\":429}\n",
        );
        let q = classify_driver_error(agy_429);
        assert_eq!(q.kind, ProviderFailureKind::QuotaExceeded);
        assert!(q.kind.is_provider_wide());
        assert_eq!(q.affected_model.as_deref(), Some("gemini-3.1-pro"));
        assert_eq!(q.retry_after_secs, Some(22627));
        assert!(q.short_line.contains("Quota exhausted (429)"));
        assert!(q.short_line.contains("gemini-3.1-pro"));
        assert!(q.short_line.contains("6h 17m"));
        assert!(
            !q.short_line.contains("AGY_ERROR"),
            "must strip raw AGY_ERROR JSON from summary: {}",
            q.short_line
        );

        let auth = classify_driver_error(
            "CLI driver `claude` exited Some(1):\nError 401 UNAUTHENTICATED: not logged in",
        );
        assert_eq!(auth.kind, ProviderFailureKind::AuthError);
        assert!(auth.kind.is_provider_wide());
        assert!(auth.short_line.starts_with("Auth error:"));

        let billing =
            classify_driver_error("HTTP 402: Your credit balance is too low to access the API");
        assert_eq!(billing.kind, ProviderFailureKind::BillingError);
        assert!(billing.kind.is_provider_wide());

        let model_err =
            classify_driver_error("HTTP 404: model_not_found: `gpt-nonexistent` does not exist");
        assert_eq!(model_err.kind, ProviderFailureKind::ModelError);
        assert!(model_err.kind.is_provider_wide());

        let normal = classify_driver_error("check failed: AssertionError on line 14");
        assert_eq!(normal.kind, ProviderFailureKind::Other);
        assert!(!normal.kind.is_provider_wide());
    }

    #[test]
    fn parses_agy_models_claude_auth_and_skips_effort_for_baked_agy_slugs() {
        let raw_agy = "Fetching available models...\ngemini-4-neon-xhigh\tGemini 4 Neon (XHigh)\ngemini-3.1-pro-high\tGemini 3.1 Pro (High)\n";
        let parsed = parse_agy_models_output(raw_agy);
        assert_eq!(
            parsed,
            vec![
                (
                    "gemini-4-neon-xhigh".to_string(),
                    "Gemini 4 Neon (XHigh)".to_string()
                ),
                (
                    "gemini-3.1-pro-high".to_string(),
                    "Gemini 3.1 Pro (High)".to_string()
                ),
            ]
        );

        let raw_claude_auth = "{\n\"loggedIn\": false,\n\"authMethod\": \"none\",\n\"apiProvider\": \"firstParty\"\n}\nB";
        let st = parse_claude_auth_status_json(raw_claude_auth).unwrap();
        assert!(!st.logged_in);
        assert_eq!(st.auth_method, "none");

        // agy model ending in -xhigh skips redundant --effort flag
        let cmd = vec![
            "agy".into(),
            "--input-format".into(),
            "stream-json".into(),
            "--output-format".into(),
            "stream-json".into(),
        ];
        let baked_opts = InvokeOptions {
            role: DriverRole::Dev,
            model: Some("gemini-4-neon-xhigh".into()),
            effort: Some(EffortLevel::High),
            no_session_persistence: false,
            cook_worker: true,
        };
        let prep = prepare_cli_invocation(&cmd, true, &baked_opts, false).unwrap();
        assert!(
            prep.args
                .windows(2)
                .any(|w| w == ["--model", "gemini-4-neon-xhigh"])
        );
        assert!(
            !prep.args.contains(&"--effort".to_string()),
            "must not pass --effort when agy model slug already bakes tier: {:?}",
            prep.args
        );
    }

    fn fixtures_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests")
            .join("fixtures")
    }

    #[cfg(unix)]
    fn make_scenario_shim_wrapper(
        dir: &Path,
        cli_name: &str,
        real_shim: &Path,
        scenario: &str,
        log_path: Option<&Path>,
    ) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let wrapper = dir.join(cli_name);
        let log_export = match log_path {
            Some(p) => format!("export AUTOCRANK_SHIM_LOG=\"{}\"\n", p.display()),
            None => String::new(),
        };
        let body = format!(
            "#!/bin/sh\nexport AUTOCRANK_SHIM_SCENARIO=\"{scenario}\"\n{log_export}exec \"{}\" \"$@\"\n",
            real_shim.display()
        );
        std::fs::write(&wrapper, body).unwrap();
        let mut perms = std::fs::metadata(&wrapper).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&wrapper, perms).unwrap();
        wrapper
    }

    #[test]
    fn cassettes_replay_claude_and_agy_wire_traces() {
        let dir = fixtures_dir().join("cli-cassettes");

        // 1. claude auth status --json
        let claude_auth_raw =
            std::fs::read_to_string(dir.join("claude-auth-logged-in.json")).unwrap();
        let claude_auth = parse_claude_auth_status_json(&claude_auth_raw).unwrap();
        assert!(claude_auth.logged_in);
        assert!(!claude_auth.auth_method.is_empty());

        // 2. agy models
        let agy_models_raw = std::fs::read_to_string(dir.join("agy-models.txt")).unwrap();
        let agy_models = parse_agy_models_output(&agy_models_raw);
        assert!(
            agy_models.len() >= 3,
            "expected >=3 models in agy-models.txt cassette, got {:?}",
            agy_models
        );
        assert!(
            agy_models
                .iter()
                .any(|(id, _)| agy_model_has_baked_effort(id)),
            "expected at least one baked-effort slug in agy-models.txt"
        );

        // 3. claude referee JSON cassette
        let claude_ref_raw = std::fs::read_to_string(dir.join("claude-referee.json")).unwrap();
        let claude_ref = parse_cli_json_output(&claude_ref_raw).unwrap();
        let (verdict, _) = parse_referee_output(&claude_ref.text).unwrap();
        assert_eq!(verdict, RefereeVerdict::Pass);
        let cr_usage = claude_ref
            .usage
            .expect("claude-referee.json should carry token usage");
        assert!(cr_usage.input_tokens + cr_usage.cache_read_tokens > 0);
        assert!(cr_usage.output_tokens > 0);

        // 4. claude dev stream-json NDJSON cassette
        let claude_dev_raw = std::fs::read_to_string(dir.join("claude-dev.ndjson")).unwrap();
        let claude_dev = parse_cli_json_output(&claude_dev_raw).unwrap();
        assert!(!claude_dev.text.trim().is_empty());
        let cd_usage = claude_dev
            .usage
            .expect("claude-dev.ndjson should carry token usage");
        assert!(cd_usage.input_tokens + cd_usage.cache_read_tokens > 0);
        assert!(cd_usage.output_tokens > 0);
        let mut sc = StreamSummarizer::default();
        let claude_logs: Vec<String> = claude_dev_raw
            .lines()
            .flat_map(|ln| sc.summarize_stdout_line("claude", ln))
            .collect();
        assert!(
            claude_logs.iter().any(|l| l.starts_with("[claude] init")),
            "expected init line in claude-dev summary: {claude_logs:?}"
        );
        assert!(
            claude_logs.iter().any(|l| l.starts_with("[claude] result")),
            "expected result line in claude-dev summary: {claude_logs:?}"
        );

        // 5. agy referee stream-json NDJSON cassette
        let agy_ref_raw = std::fs::read_to_string(dir.join("agy-referee.ndjson")).unwrap();
        let agy_ref = parse_cli_json_output(&agy_ref_raw).unwrap();
        let (agy_verdict, _) = parse_referee_output(&agy_ref.text).unwrap();
        assert_eq!(agy_verdict, RefereeVerdict::Pass);
        let ar_usage = agy_ref
            .usage
            .expect("agy-referee.ndjson should carry token usage");
        assert!(ar_usage.input_tokens + ar_usage.cache_read_tokens > 0);
        assert!(ar_usage.output_tokens > 0);
        let mut sa_ref = StreamSummarizer::default();
        let agy_ref_logs: Vec<String> = agy_ref_raw
            .lines()
            .flat_map(|ln| sa_ref.summarize_stdout_line("agy", ln))
            .collect();
        assert!(
            agy_ref_logs.iter().any(|l| l.starts_with("[agy] init")),
            "expected init line in agy-referee summary: {agy_ref_logs:?}"
        );
        assert!(
            agy_ref_logs
                .iter()
                .any(|l| l.starts_with("[agy] result SUCCESS")),
            "expected result SUCCESS in agy-referee summary: {agy_ref_logs:?}"
        );

        // 6. agy dev stream-json NDJSON cassette
        let agy_dev_raw = std::fs::read_to_string(dir.join("agy-dev.ndjson")).unwrap();
        let agy_dev = parse_cli_json_output(&agy_dev_raw).unwrap();
        assert!(!agy_dev.text.trim().is_empty());
        let ad_usage = agy_dev
            .usage
            .expect("agy-dev.ndjson should carry token usage");
        assert!(ad_usage.input_tokens + ad_usage.cache_read_tokens > 0);
        assert!(ad_usage.output_tokens > 0);
        let mut sa_dev = StreamSummarizer::default();
        let agy_dev_logs: Vec<String> = agy_dev_raw
            .lines()
            .flat_map(|ln| sa_dev.summarize_stdout_line("agy", ln))
            .collect();
        assert!(
            agy_dev_logs.iter().any(|l| l.starts_with("[agy] init")),
            "expected init line in agy-dev summary: {agy_dev_logs:?}"
        );
        assert!(
            agy_dev_logs
                .iter()
                .any(|l| l.starts_with("[agy] result SUCCESS")),
            "expected result SUCCESS in agy-dev summary: {agy_dev_logs:?}"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shims_execute_claude_and_agy_streaming_errors_and_cancel() {
        let shim_dir = fixtures_dir().join("cli-shims");
        let claude_shim = shim_dir.join("claude");
        let agy_shim = shim_dir.join("agy");
        let tmp = tempfile::tempdir().unwrap();
        let log_file = tmp.path().join("shim.log");

        // 1. claude referee + dev through POSIX shim (enforces -p, --verbose on stream-json, etc.)
        let claude_ok_dir = tmp.path().join("claude-ok");
        std::fs::create_dir_all(&claude_ok_dir).unwrap();
        let claude_ok = make_scenario_shim_wrapper(
            &claude_ok_dir,
            "claude",
            &claude_shim,
            "ok",
            Some(&log_file),
        );
        let claude_cfg = DriverConfig::Cli {
            cmd: vec![claude_ok.to_string_lossy().to_string(), "-p".into()],
            stdin_prompt: true,
        };
        let ref_opts = InvokeOptions {
            role: DriverRole::Referee,
            model: Some("sonnet".into()),
            effort: Some(EffortLevel::High),
            no_session_persistence: true,
            cook_worker: false,
        };
        let claude_ref_inv = invoke_driver_with_options_streaming(
            &claude_cfg,
            "audit this claim",
            tmp.path(),
            &ref_opts,
            None,
            None,
        )
        .await
        .expect("claude shim referee invocation must succeed");
        let (v, _) = parse_referee_output(&claude_ref_inv.text).unwrap();
        assert_eq!(v, RefereeVerdict::Pass);
        assert_eq!(claude_ref_inv.requests.len(), 1);

        let (tx, mut rx) = tokio::sync::broadcast::channel::<String>(64);
        let dev_opts = InvokeOptions {
            role: DriverRole::Dev,
            model: Some("sonnet".into()),
            effort: Some(EffortLevel::Medium),
            no_session_persistence: false,
            cook_worker: true,
        };
        let claude_dev_inv = invoke_driver_with_options_streaming(
            &claude_cfg,
            "develop proof",
            tmp.path(),
            &dev_opts,
            Some(&tx),
            None,
        )
        .await
        .expect("claude shim dev invocation must succeed");
        assert!(!claude_dev_inv.text.trim().is_empty());
        let mut dev_logs = Vec::new();
        while let Ok(line) = rx.try_recv() {
            dev_logs.push(line);
        }
        assert!(
            dev_logs.iter().any(|l| l.starts_with("[claude] init")),
            "expected live claude stream logs: {dev_logs:?}"
        );

        // 2. agy referee (with baked-effort slug guard!) + dev through POSIX shim
        let agy_ok_dir = tmp.path().join("agy-ok");
        std::fs::create_dir_all(&agy_ok_dir).unwrap();
        let agy_ok =
            make_scenario_shim_wrapper(&agy_ok_dir, "agy", &agy_shim, "ok", Some(&log_file));
        let agy_cfg = DriverConfig::Cli {
            cmd: vec![
                agy_ok.to_string_lossy().to_string(),
                "--input-format".into(),
                "stream-json".into(),
                "--output-format".into(),
                "stream-json".into(),
            ],
            stdin_prompt: true,
        };
        let agy_ref_opts = InvokeOptions {
            role: DriverRole::Referee,
            model: Some("gemini-3.1-pro-high".into()),
            effort: Some(EffortLevel::High),
            no_session_persistence: true,
            cook_worker: false,
        };
        let agy_ref_inv = invoke_driver_with_options_streaming(
            &agy_cfg,
            "audit this claim",
            tmp.path(),
            &agy_ref_opts,
            None,
            None,
        )
        .await
        .expect("agy shim referee with baked-effort slug must succeed");
        let (av, _) = parse_referee_output(&agy_ref_inv.text).unwrap();
        assert_eq!(av, RefereeVerdict::Pass);

        let (atx, mut arx) = tokio::sync::broadcast::channel::<String>(64);
        let agy_dev_opts = InvokeOptions {
            role: DriverRole::Dev,
            model: Some("claude-sonnet-4-6".into()),
            effort: Some(EffortLevel::Medium),
            no_session_persistence: false,
            cook_worker: true,
        };
        let agy_dev_inv = invoke_driver_with_options_streaming(
            &agy_cfg,
            "develop proof",
            tmp.path(),
            &agy_dev_opts,
            Some(&atx),
            None,
        )
        .await
        .expect("agy shim dev invocation must succeed");
        assert!(!agy_dev_inv.text.trim().is_empty());
        let mut agy_logs = Vec::new();
        while let Ok(line) = arx.try_recv() {
            agy_logs.push(line);
        }
        assert!(
            agy_logs.iter().any(|l| l.starts_with("[agy] init")),
            "expected live agy stream logs: {agy_logs:?}"
        );

        let log_txt = std::fs::read_to_string(&log_file).unwrap();
        assert!(log_txt.contains("DISABLE_PROMPT_CACHING=1"));
        assert!(log_txt.contains("AUTOCRANK_COOK_WORKER=1"));
        assert!(log_txt.contains("STDIN_NDJSON_OK=1"));
        assert!(log_txt.contains("MODEL=gemini-3.1-pro-high\nHAS_EFFORT=0"));

        // 3. Quota / JSON error classification through shims
        let agy_quota_dir = tmp.path().join("agy-quota");
        std::fs::create_dir_all(&agy_quota_dir).unwrap();
        let agy_quota = make_scenario_shim_wrapper(&agy_quota_dir, "agy", &agy_shim, "quota", None);
        let quota_err = invoke_driver_with_options_streaming(
            &DriverConfig::Cli {
                cmd: vec![agy_quota.to_string_lossy().to_string()],
                stdin_prompt: true,
            },
            "test",
            tmp.path(),
            &agy_dev_opts,
            None,
            None,
        )
        .await
        .unwrap_err();
        let classified = classify_driver_error(&format!("{quota_err:#}"));
        assert_eq!(classified.kind, ProviderFailureKind::QuotaExceeded);

        let claude_err_dir = tmp.path().join("claude-err-json");
        std::fs::create_dir_all(&claude_err_dir).unwrap();
        let claude_err =
            make_scenario_shim_wrapper(&claude_err_dir, "claude", &claude_shim, "error_json", None);
        let json_err = invoke_driver_with_options_streaming(
            &DriverConfig::Cli {
                cmd: vec![claude_err.to_string_lossy().to_string(), "-p".into()],
                stdin_prompt: true,
            },
            "test",
            tmp.path(),
            &ref_opts,
            None,
            None,
        )
        .await
        .unwrap_err();
        assert!(
            format!("{json_err:#}").contains("rate_limit_error"),
            "expected JSON error payload to surface: {json_err:#}"
        );

        // 4. Hang + cancel kills shim promptly
        let agy_hang_dir = tmp.path().join("agy-hang");
        std::fs::create_dir_all(&agy_hang_dir).unwrap();
        let agy_hang = make_scenario_shim_wrapper(&agy_hang_dir, "agy", &agy_shim, "hang", None);
        let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
        let cancel_handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            let _ = cancel_tx.send(true);
        });
        let t0 = Instant::now();
        let hang_err = invoke_driver_with_options_streaming(
            &DriverConfig::Cli {
                cmd: vec![agy_hang.to_string_lossy().to_string()],
                stdin_prompt: true,
            },
            "test",
            tmp.path(),
            &agy_dev_opts,
            None,
            Some(cancel_rx),
        )
        .await
        .unwrap_err();
        let _ = cancel_handle.await;
        assert!(
            format!("{hang_err:#}")
                .to_ascii_lowercase()
                .contains("cancel"),
            "expected cancel error: {hang_err:#}"
        );
        assert!(
            t0.elapsed() < Duration::from_secs(3),
            "hung shim should be killed immediately on cancel (took {:?})",
            t0.elapsed()
        );

        // 5. probe_driver_catalog resolves both shims cleanly with models & auth
        let mut drivers = DriversFile {
            drivers: BTreeMap::new(),
        };
        drivers.drivers.insert("claude-code".into(), claude_cfg);
        drivers.drivers.insert("agy-cli".into(), agy_cfg);
        let catalog = probe_driver_catalog(tmp.path(), &drivers, &BTreeMap::new()).await;
        let c_entry = catalog.iter().find(|e| e.name == "claude-code").unwrap();
        assert!(
            c_entry.auth_ok,
            "claude shim catalog auth_ok failed: {c_entry:?}"
        );
        assert!(c_entry.auth_status.contains("Logged in"));
        assert!(!c_entry.models.is_empty());

        let a_entry = catalog.iter().find(|e| e.name == "agy-cli").unwrap();
        assert!(
            a_entry.auth_ok,
            "agy shim catalog auth_ok failed: {a_entry:?}"
        );
        assert!(
            a_entry.models.len() >= 3,
            "expected live models from agy shim: {a_entry:?}"
        );
    }

    fn selected_contract_drivers() -> (bool, bool, bool) {
        match std::env::var("AUTOCRANK_CONTRACT_DRIVERS") {
            Ok(raw) if !raw.trim().is_empty() => {
                let items: Vec<String> = raw
                    .split(',')
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .collect();
                let want_claude = items.iter().any(|s| s == "claude" || s == "claude-code");
                let want_agy = items.iter().any(|s| s == "agy" || s == "agy-cli");
                (want_claude, want_agy, true)
            }
            _ => (true, true, false),
        }
    }

    fn emitted_flags_for(cfg: &DriverConfig, role: DriverRole, model: &str) -> Vec<String> {
        let DriverConfig::Cli { cmd, stdin_prompt } = cfg else {
            panic!("expected Cli driver");
        };
        let opts = InvokeOptions {
            role,
            model: Some(model.into()),
            effort: Some(EffortLevel::Medium),
            no_session_persistence: role == DriverRole::Referee,
            cook_worker: role == DriverRole::Dev,
        };
        let prep = prepare_cli_invocation(cmd, *stdin_prompt, &opts, false).unwrap();
        prep.args
            .into_iter()
            .filter(|a| a.starts_with('-') && a != "-")
            .collect()
    }

    fn redact_json_value(v: &mut serde_json::Value, scrub_paths: &[String]) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, val) in map.iter_mut() {
                    if matches!(
                        k.as_str(),
                        "session_id" | "conversation_id" | "uuid" | "request_id" | "message_id"
                    ) && val.is_string()
                    {
                        *val = serde_json::Value::String(
                            "00000000-0000-0000-0000-000000000000".into(),
                        );
                    } else if k == "cwd" && val.is_string() {
                        *val = serde_json::Value::String("/workspace".into());
                    } else {
                        redact_json_value(val, scrub_paths);
                    }
                }
            }
            serde_json::Value::Array(arr) => {
                for item in arr.iter_mut() {
                    redact_json_value(item, scrub_paths);
                }
            }
            serde_json::Value::String(s) => {
                for p in scrub_paths {
                    if !p.is_empty() && s.contains(p.as_str()) {
                        *s = s.replace(p.as_str(), "/workspace");
                    }
                }
            }
            _ => {}
        }
    }

    fn redact_wire_trace(raw: &str, pretty_single: bool, scrub_paths: &[String]) -> String {
        let trimmed = raw.trim();
        if pretty_single && let Ok(mut v) = serde_json::from_str::<serde_json::Value>(trimmed) {
            redact_json_value(&mut v, scrub_paths);
            return format!("{}\n", serde_json::to_string_pretty(&v).unwrap());
        }
        let mut out = String::new();
        for line in trimmed.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(t) {
                redact_json_value(&mut v, scrub_paths);
                out.push_str(&serde_json::to_string(&v).unwrap());
                out.push('\n');
            }
        }
        out
    }

    /// Tier 2 (0 tokens): verify every flag emitted by `prepare_cli_invocation` exists in the
    /// real installed `claude --help` / `agy --help`, and verify `claude auth status --json`
    /// and `agy models` parse cleanly with autocrank's real parsers.
    #[ignore]
    #[tokio::test]
    async fn live_cli_contract_zero_token() {
        let (want_claude, want_agy, explicit) = selected_contract_drivers();
        let def = DriversFile::default();
        let record = std::env::var("AUTOCRANK_RECORD_CASSETTES").as_deref() == Ok("1");
        let cassette_dir = fixtures_dir().join("cli-cassettes");
        let mut checked = 0usize;

        if want_claude {
            let cfg = &def.drivers["claude-code"];
            if is_driver_runnable(cfg) {
                let ver = Command::new("claude")
                    .arg("--version")
                    .output()
                    .await
                    .unwrap();
                assert!(ver.status.success(), "claude --version failed");
                let help = Command::new("claude").arg("--help").output().await.unwrap();
                assert!(help.status.success(), "claude --help failed");
                let help_txt = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&help.stdout),
                    String::from_utf8_lossy(&help.stderr)
                );
                let mut flags = emitted_flags_for(cfg, DriverRole::Referee, "sonnet");
                flags.extend(emitted_flags_for(cfg, DriverRole::Dev, "sonnet"));
                flags.sort();
                flags.dedup();
                for flag in &flags {
                    assert!(
                        help_txt.contains(flag.as_str()),
                        "claude --help is missing emitted flag `{flag}` (version: {})",
                        String::from_utf8_lossy(&ver.stdout).trim()
                    );
                }

                let auth_out = Command::new("claude")
                    .args(["auth", "status", "--json"])
                    .stdin(Stdio::null())
                    .output()
                    .await
                    .unwrap();
                let auth_raw = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&auth_out.stdout),
                    String::from_utf8_lossy(&auth_out.stderr)
                );
                let st = parse_claude_auth_status_json(&auth_raw).unwrap_or_else(|| {
                    panic!("failed to parse `claude auth status --json` output:\n{auth_raw}")
                });
                if record && st.logged_in {
                    let scrub: Vec<String> = std::env::var("HOME").into_iter().collect();
                    let redacted = redact_wire_trace(&auth_raw, true, &scrub);
                    std::fs::write(cassette_dir.join("claude-auth-logged-in.json"), redacted)
                        .unwrap();
                }
                eprintln!(
                    "[PASS] claude zero-token contract ({}, {} flags verified, logged_in={}, method={})",
                    String::from_utf8_lossy(&ver.stdout).trim(),
                    flags.len(),
                    st.logged_in,
                    st.auth_method
                );
                checked += 1;
            } else if explicit {
                panic!("`claude` binary not found on PATH");
            } else {
                eprintln!("[SKIP] claude not found on PATH");
            }
        }

        if want_agy {
            let cfg = &def.drivers["agy-cli"];
            if is_driver_runnable(cfg) {
                let ver = Command::new("agy").arg("--version").output().await.unwrap();
                assert!(ver.status.success(), "agy --version failed");
                let help = Command::new("agy").arg("--help").output().await.unwrap();
                assert!(help.status.success(), "agy --help failed");
                let help_txt = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&help.stdout),
                    String::from_utf8_lossy(&help.stderr)
                );
                let mut flags = emitted_flags_for(cfg, DriverRole::Referee, "claude-sonnet-4-6");
                flags.extend(emitted_flags_for(cfg, DriverRole::Dev, "claude-sonnet-4-6"));
                flags.sort();
                flags.dedup();
                for flag in &flags {
                    assert!(
                        help_txt.contains(flag.as_str()),
                        "agy --help is missing emitted flag `{flag}` (version: {})",
                        String::from_utf8_lossy(&ver.stdout).trim()
                    );
                }

                let models_out = Command::new("agy")
                    .arg("models")
                    .stdin(Stdio::null())
                    .output()
                    .await
                    .unwrap();
                assert!(
                    models_out.status.success(),
                    "`agy models` failed (exit {:?}):\n{}",
                    models_out.status.code(),
                    String::from_utf8_lossy(&models_out.stderr)
                );
                let models_raw = String::from_utf8_lossy(&models_out.stdout).to_string();
                let parsed_models = parse_agy_models_output(&models_raw);
                assert!(
                    !parsed_models.is_empty(),
                    "`agy models` returned 0 parseable models:\n{models_raw}"
                );
                if record {
                    std::fs::write(cassette_dir.join("agy-models.txt"), &models_raw).unwrap();
                }
                eprintln!(
                    "[PASS] agy zero-token contract ({}, {} flags verified, {} live models parsed)",
                    String::from_utf8_lossy(&ver.stdout).trim(),
                    flags.len(),
                    parsed_models.len()
                );
                checked += 1;
            } else if explicit {
                panic!("`agy` binary not found on PATH");
            } else {
                eprintln!("[SKIP] agy not found on PATH");
            }
        }

        assert!(
            checked > 0,
            "neither `claude` nor `agy` was found on PATH to verify"
        );
    }

    /// Tier 3 (opt-in ~50-100 tokens): run a minimal 1-turn canary through autocrank's real
    /// streaming driver invoker against installed `claude` / `agy`, and optionally record
    /// redacted golden cassettes into `tests/fixtures/cli-cassettes/` (`AUTOCRANK_RECORD_CASSETTES=1`).
    #[ignore]
    #[tokio::test]
    async fn live_cli_canary_one_turn() {
        assert_eq!(
            std::env::var("AUTOCRANK_LIVE_CLI_TEST").as_deref(),
            Ok("1"),
            "Set AUTOCRANK_LIVE_CLI_TEST=1 (or run ./scripts/cli-contract-check.sh --live) to spend ~50-100 tokens on the live CLI canary."
        );
        let (want_claude, want_agy, explicit) = selected_contract_drivers();
        let record = std::env::var("AUTOCRANK_RECORD_CASSETTES").as_deref() == Ok("1");
        let cassette_dir = fixtures_dir().join("cli-cassettes");
        let def = DriversFile::default();
        let tmp = tempfile::tempdir().unwrap();
        let mut scrub_paths = vec![tmp.path().to_string_lossy().to_string()];
        if let Ok(home) = std::env::var("HOME") {
            scrub_paths.push(home);
        }

        let referee_prompt = "Do not use any tools. Reply with ONLY this exact fenced block:\n\
            ```autocrank-verdict\n\
            VERDICT: PASS\n\
            PROOF_AUDIT: OK\n\
            CHECK_AUDIT: NA\n\
            EXCERPT_COVERAGE: OK\n\
            CRITICAL_ERRORS: None\n\
            GAPS: None\n\
            UNUSED_HYPOTHESES: None\n\
            SUMMARY: Live canary check passed.\n\
            ```";
        let dev_prompt = "Do not use any tools or edit any files. Reply with exactly: OK";
        let mut ran = 0usize;

        if want_claude {
            let cfg = &def.drivers["claude-code"];
            let anthropic_key =
                std::env::var("ANTHROPIC_API_KEY").is_ok_and(|v| !v.trim().is_empty());
            let authed = is_driver_runnable(cfg)
                && (anthropic_key
                    || probe_claude_cli_auth("claude")
                        .await
                        .is_some_and(|s| s.logged_in));
            if authed {
                let model = std::env::var("AUTOCRANK_LIVE_CLAUDE_MODEL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "haiku".into());

                let ref_opts = InvokeOptions {
                    role: DriverRole::Referee,
                    model: Some(model.clone()),
                    effort: Some(EffortLevel::Low),
                    no_session_persistence: true,
                    cook_worker: false,
                };
                let ref_inv = invoke_driver_with_options_streaming(
                    cfg,
                    referee_prompt,
                    tmp.path(),
                    &ref_opts,
                    None,
                    None,
                )
                .await
                .expect("live claude referee canary failed");
                let (v, _) = parse_referee_output(&ref_inv.text).unwrap_or_else(|e| {
                    panic!(
                        "live claude referee output failed verdict parse: {e}\n{}",
                        ref_inv.text
                    )
                });
                assert_eq!(v, RefereeVerdict::Pass);
                assert!(
                    !ref_inv.requests.is_empty(),
                    "live claude referee canary returned no token usage"
                );
                if record && let Some(raw) = LAST_TEST_RAW_STDOUT.lock().unwrap().take() {
                    let redacted = redact_wire_trace(&raw, true, &scrub_paths);
                    std::fs::write(cassette_dir.join("claude-referee.json"), redacted).unwrap();
                }

                let (tx, mut rx) = tokio::sync::broadcast::channel::<String>(128);
                let dev_opts = InvokeOptions {
                    role: DriverRole::Dev,
                    model: Some(model.clone()),
                    effort: Some(EffortLevel::Low),
                    no_session_persistence: false,
                    cook_worker: true,
                };
                let dev_inv = invoke_driver_with_options_streaming(
                    cfg,
                    dev_prompt,
                    tmp.path(),
                    &dev_opts,
                    Some(&tx),
                    None,
                )
                .await
                .expect("live claude dev canary failed");
                assert!(
                    dev_inv.text.to_ascii_uppercase().contains("OK"),
                    "live claude dev canary unexpected reply: {:?}",
                    dev_inv.text
                );
                let mut logs = Vec::new();
                while let Ok(l) = rx.try_recv() {
                    logs.push(l);
                }
                assert!(
                    !logs.is_empty(),
                    "live claude dev canary produced no StreamSummarizer log lines"
                );
                if record && let Some(raw) = LAST_TEST_RAW_STDOUT.lock().unwrap().take() {
                    let redacted = redact_wire_trace(&raw, false, &scrub_paths);
                    std::fs::write(cassette_dir.join("claude-dev.ndjson"), redacted).unwrap();
                }
                eprintln!(
                    "[PASS] claude live 1-turn canary (model={}, ref_ms={}, dev_ms={}, logs={})",
                    model,
                    ref_inv.wall_ms,
                    dev_inv.wall_ms,
                    logs.len()
                );
                ran += 1;
            } else if explicit {
                panic!("`claude` is not installed or not logged in (run `claude auth login`)");
            } else {
                eprintln!("[SKIP] claude live canary (not installed or not logged in)");
            }
        }

        if want_agy {
            let cfg = &def.drivers["agy-cli"];
            if is_driver_runnable(cfg) {
                let model = match std::env::var("AUTOCRANK_LIVE_AGY_MODEL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
                {
                    Some(m) => m,
                    None => {
                        let out = Command::new("agy")
                            .arg("models")
                            .stdin(Stdio::null())
                            .output()
                            .await
                            .unwrap();
                        let parsed = parse_agy_models_output(&String::from_utf8_lossy(&out.stdout));
                        parsed
                            .iter()
                            .find(|(id, _)| id.ends_with("-flash"))
                            .or_else(|| {
                                parsed.iter().find(|(id, _)| {
                                    id.contains("hydrogen-low")
                                        || id.contains("carbon-low")
                                        || id.ends_with("-low")
                                })
                            })
                            .or_else(|| parsed.first())
                            .map(|(id, _)| id.clone())
                            .unwrap_or_else(|| "gemini-3-flash".into())
                    }
                };

                let (rtx, mut rrx) = tokio::sync::broadcast::channel::<String>(128);
                let ref_opts = InvokeOptions {
                    role: DriverRole::Referee,
                    model: Some(model.clone()),
                    effort: Some(EffortLevel::Low),
                    no_session_persistence: true,
                    cook_worker: false,
                };
                let ref_inv = invoke_driver_with_options_streaming(
                    cfg,
                    referee_prompt,
                    tmp.path(),
                    &ref_opts,
                    Some(&rtx),
                    None,
                )
                .await
                .expect("live agy referee canary failed");
                let (v, _) = parse_referee_output(&ref_inv.text).unwrap_or_else(|e| {
                    panic!(
                        "live agy referee output failed verdict parse: {e}\n{}",
                        ref_inv.text
                    )
                });
                assert_eq!(v, RefereeVerdict::Pass);
                assert!(
                    !ref_inv.requests.is_empty(),
                    "live agy referee canary returned no token usage"
                );
                let mut ref_logs = Vec::new();
                while let Ok(l) = rrx.try_recv() {
                    ref_logs.push(l);
                }
                assert!(
                    !ref_logs.is_empty(),
                    "live agy referee canary produced no StreamSummarizer log lines"
                );
                if record && let Some(raw) = LAST_TEST_RAW_STDOUT.lock().unwrap().take() {
                    let redacted = redact_wire_trace(&raw, false, &scrub_paths);
                    std::fs::write(cassette_dir.join("agy-referee.ndjson"), redacted).unwrap();
                }

                let (dtx, mut drx) = tokio::sync::broadcast::channel::<String>(128);
                let dev_opts = InvokeOptions {
                    role: DriverRole::Dev,
                    model: Some(model.clone()),
                    effort: Some(EffortLevel::Low),
                    no_session_persistence: false,
                    cook_worker: true,
                };
                let dev_inv = invoke_driver_with_options_streaming(
                    cfg,
                    dev_prompt,
                    tmp.path(),
                    &dev_opts,
                    Some(&dtx),
                    None,
                )
                .await
                .expect("live agy dev canary failed");
                assert!(
                    dev_inv.text.to_ascii_uppercase().contains("OK"),
                    "live agy dev canary unexpected reply: {:?}",
                    dev_inv.text
                );
                let mut dev_logs = Vec::new();
                while let Ok(l) = drx.try_recv() {
                    dev_logs.push(l);
                }
                assert!(
                    !dev_logs.is_empty(),
                    "live agy dev canary produced no StreamSummarizer log lines"
                );
                if record && let Some(raw) = LAST_TEST_RAW_STDOUT.lock().unwrap().take() {
                    let redacted = redact_wire_trace(&raw, false, &scrub_paths);
                    std::fs::write(cassette_dir.join("agy-dev.ndjson"), redacted).unwrap();
                }
                eprintln!(
                    "[PASS] agy live 1-turn canary (model={}, ref_ms={}, dev_ms={}, logs={}/{})",
                    model,
                    ref_inv.wall_ms,
                    dev_inv.wall_ms,
                    ref_logs.len(),
                    dev_logs.len()
                );
                ran += 1;
            } else if explicit {
                panic!("`agy` binary not found on PATH");
            } else {
                eprintln!("[SKIP] agy live canary (binary not found on PATH)");
            }
        }

        assert!(
            ran > 0,
            "no live CLI canary ran (neither `claude` nor `agy` was runnable/authenticated)"
        );
    }
}
