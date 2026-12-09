use crate::library::{parse_source_ref, resolve_excerpt_context_ref};
use crate::merkle::{CardKey, compute_next_frontier, evaluate_workspace, parse_card_ref};
use crate::model::*;
use crate::prechecks::run_referee_prechecks;
use crate::workspace::{Workspace, find_executable, safe_join};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const MAX_INLINED_CHECK_BYTES: usize = 20_480;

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
                    if !has_cli_flag(&args, "--strict-mcp-config") {
                        args.push("--strict-mcp-config".into());
                        policy_flags.push("strict_mcp".into());
                    }
                    if !has_cli_flag(&args, "--output-format") {
                        args.push("--output-format".into());
                        args.push("json".into());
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
            if opts.role == DriverRole::Referee
                && !has_cli_flag(&args, "--sandbox")
                && !has_cli_flag(&args, "-s")
            {
                insert_before_trailing_dash(&mut args, &["--sandbox".into(), "read-only".into()]);
                policy_flags.push("sandbox_read_only".into());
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
            }
        }
        _ => {}
    }

    Ok(PreparedCli {
        bin: bin.clone(),
        args,
        env_overrides,
        harness: format!("cli:{family}"),
        warnings,
        policy_flags,
        stdin_prompt,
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

/// Parse structured JSON stdout from `claude -p --output-format json` or `gemini --output-format json`,
/// falling back seamlessly to plain raw stdout for other CLIs or custom mock scripts.
pub fn parse_cli_json_output(raw: &str) -> Result<ParsedCliOutput> {
    let trimmed = raw.trim();
    let candidate = serde_json::from_str::<serde_json::Value>(trimmed)
        .ok()
        .or_else(|| {
            trimmed
                .lines()
                .rev()
                .filter_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
                .find(|v| v.get("result").is_some() || v.get("response").is_some())
        });

    if let Some(v) = candidate {
        if v.get("is_error").and_then(|x| x.as_bool()) == Some(true) {
            let msg = v
                .get("result")
                .and_then(|x| x.as_str())
                .unwrap_or("unknown CLI JSON error");
            bail!("CLI driver returned error: {msg}");
        }
        if let Some(res_text) = v.get("result").and_then(|x| x.as_str()) {
            let model = v
                .get("modelUsage")
                .and_then(|x| x.as_object())
                .and_then(|m| m.keys().next().cloned());
            let usage = extract_claude_usage(&v);
            return Ok(ParsedCliOutput {
                text: res_text.to_string(),
                usage,
                model,
            });
        }
        if let Some(resp_text) = v.get("response").and_then(|x| x.as_str()) {
            let (usage, model) = extract_gemini_usage(&v);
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
                cmd: vec!["agy".into(), "-p".into()],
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
    Scout,
    Falsify,
    Develop,
    Fix,
    Referee,
}

impl PromptRole {
    pub fn from_str(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "scout" => Ok(Self::Scout),
            "falsify" => Ok(Self::Falsify),
            "develop" => Ok(Self::Develop),
            "fix" | "fixer" => Ok(Self::Fix),
            "referee" => Ok(Self::Referee),
            _ => bail!("unknown role `{s}` (expected scout | falsify | develop | fix | referee)"),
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

    let mut out = String::new();
    out.push_str(&format!(
        "# autocrank task: {:?} on thread `{}`\n\n",
        role, thread.slug
    ));
    out.push_str(&format!(
        "**Thread question:** {}\n",
        thread.config.question
    ));
    out.push_str(&format!(
        "**Verification mode:** {}\n\n",
        thread.config.mode
    ));

    if role == PromptRole::Fix && claim_id.is_none() {
        bail!("prompt role `fix` requires a target `<claim>` id");
    }

    let eff_convs = ws.effective_conventions(thread_slug);
    let linked_convs: Option<BTreeSet<&str>> = if role == PromptRole::Fix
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
    // (keep the referee blind to search-history bias) and omit frontier bloat for scoped Fix runs.
    if !matches!(role, PromptRole::Referee | PromptRole::Fix) {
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
        out.push_str("## Thread routes & dead ends (do not repeat refuted paths)\n");
        for (rid, r) in &thread.routes.routes {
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
            out.push_str(&format!("**Active taints:** {}\n\n", st.taints.join("; ")));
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
            out.push_str(&format!(
                "### External proof file (`{pf}`)\n```latex\n{}\n```\n\n",
                tex.trim()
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
                if matches!(role, PromptRole::Referee | PromptRole::Fix) {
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

        // Inject prior referee bug report(s) into Fix/Develop/Falsify prompts so revisions address all findings.
        if let Some(ev) = ev_opt
            && matches!(
                role,
                PromptRole::Fix | PromptRole::Develop | PromptRole::Falsify
            )
        {
            let non_pass: Vec<&RefereeRecord> = ev
                .all_referee_passes()
                .into_iter()
                .filter(|r| r.verdict != RefereeVerdict::Pass)
                .collect();
            for r in non_pass {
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
                 Do not touch `.evidence/`. Exit non-zero if a counterexample is found.\n",
            );
        }
        PromptRole::Develop => {
            out.push_str(
                "## Instructions (Develop)\n\
                 Develop the proof of ONLY this claim (or its `proof_file` / Lean target if formal/hybrid).\n\
                 - Never edit `.evidence/` (state is derived by autocrank).\n\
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
                 - Do NOT create stray draft, scratch, or summary files under `notes/` or elsewhere in the repository.\n\
                 - Never edit `.evidence/` and never run `autocrank source verify-excerpt` or set `status = \"verified\"` in `library/excerpts/`. \
                 If fixing a gap requires an unverified or missing excerpt, add/update it as `draft` and state clearly that repository owner verification is required.\n\
                 - Fix every genuine mathematical error, gap, or weak/tautological check script. If a referee item misunderstood a valid step, add an explicit justification right where the confusion arose.\n\
                 - Before finishing, run `autocrank run-check {t} {cid}` (if checks are bound) and `autocrank referee precheck {t} {cid}` to verify zero mechanical blockers.\n",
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

/// Invoke a configured driver with role-aware options (effort, model override, locked-down referee flags,
/// usage capture, and subscription billing warnings).
pub async fn invoke_driver_with_options(
    driver: &DriverConfig,
    prompt: &str,
    cwd: &Path,
    opts: &InvokeOptions,
) -> Result<DriverInvocation> {
    let started = Instant::now();
    match driver {
        DriverConfig::Cli { cmd, stdin_prompt } => {
            let anthropic_key_set =
                std::env::var("ANTHROPIC_API_KEY").is_ok_and(|v| !v.trim().is_empty());
            let prep = prepare_cli_invocation(cmd, *stdin_prompt, opts, anthropic_key_set)?;
            let mut command = Command::new(&prep.bin);
            command.args(&prep.args).current_dir(cwd);
            for (k, v) in &prep.env_overrides {
                command.env(k, v);
            }
            let output = if prep.stdin_prompt {
                command
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let mut child = command
                    .spawn()
                    .with_context(|| format!("failed to spawn CLI driver `{}`", prep.bin))?;
                if let Some(mut stdin) = child.stdin.take() {
                    stdin.write_all(prompt.as_bytes()).await?;
                }
                child.wait_with_output().await?
            } else {
                command.arg(prompt);
                command
                    .output()
                    .await
                    .with_context(|| format!("failed to run CLI driver `{}`", prep.bin))?
            };
            if !output.status.success() {
                bail!(
                    "CLI driver `{}` exited {:?}:\n{}",
                    prep.bin,
                    output.status.code(),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
            let raw_stdout = String::from_utf8_lossy(&output.stdout).to_string();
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
    let mut inv = invoke_driver_with_options(driver, prompt, cwd, opts).await?;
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
    if let Ok(retry_inv) = invoke_driver_with_options(driver, &repair_prompt, cwd, opts).await {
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
        assert!(prep_codex.args.windows(2).any(|w| w == ["-m", "sonnet"]));
        assert!(
            prep_codex
                .args
                .iter()
                .any(|a| a == "model_reasoning_effort=\"high\"")
        );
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
}
