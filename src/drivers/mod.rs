mod catalog;
mod cli;

pub use catalog::*;
pub use cli::*;

use crate::model::*;
use crate::referee::REFEREE_SYSTEM_PROMPT;
use crate::subprocess::wait_for_cancel;
use crate::workspace::find_executable;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch};

/// Set in child CLI driver and check environments launched by `cook`/`swarm` workers and
/// standalone manuscript referees.
/// When set to any truthy value (non-empty, not `"0"`, not case-insensitive `"false"`),
/// `autocrank` enforces worker command isolation: mutating/recursive commands (`cook`, `sync`,
/// `serve`, `lock-statement`, `migrate-hashes`, `manuscript verify`, `verify`, `setup-harness`,
/// card lifecycle/priority/kind/rewire mutations, and source metadata/transcript edits) are
/// refused, `autocrank run-check` runs in dry-run mode without writing `.evidence/`, and
/// `autocrank referee run`/`record` soft-skip so the harness runs bound checks and a fresh
/// blind referee after the worker exits.
pub const COOK_WORKER_ENV: &str = "AUTOCRANK_COOK_WORKER";

/// Returns `true` when `val` represents a truthy environment flag (non-empty after trimming,
/// and neither `"0"` nor case-insensitive `"false"`).
pub(crate) fn is_truthy_env_value(val: Option<&str>) -> bool {
    val.is_some_and(|v| {
        let t = v.trim();
        !t.is_empty() && t != "0" && !t.eq_ignore_ascii_case("false")
    })
}

/// Returns `true` when running inside an automated cook/swarm worker or isolated check
/// environment (`AUTOCRANK_COOK_WORKER` set to a truthy value such as `"1"` or `"true"`).
pub fn is_cook_worker_env() -> bool {
    is_truthy_env_value(std::env::var(COOK_WORKER_ENV).ok().as_deref())
}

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
    /// Optional explicit system prompt overriding the role default (`REFEREE_SYSTEM_PROMPT` on
    /// `DriverRole::Referee`, none on `Dev`/`Other`). Used by manuscript verification and future
    /// specialized blind audits so they do not inherit card-referee verdict schema instructions.
    pub system_prompt: Option<String>,
}

/// Resolve the effective system prompt for an invocation: explicit non-empty `opts.system_prompt`
/// wins; otherwise `DriverRole::Referee` defaults to `REFEREE_SYSTEM_PROMPT` and `Dev`/`Other`
/// receive `None`.
pub fn effective_system_prompt(opts: &InvokeOptions) -> Option<&str> {
    if let Some(ref sp) = opts.system_prompt {
        let trimmed = sp.trim();
        if !trimmed.is_empty() {
            return Some(trimmed);
        }
    }
    if opts.role == DriverRole::Referee {
        Some(REFEREE_SYSTEM_PROMPT)
    } else {
        None
    }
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

impl std::ops::AddAssign<&TokenUsage> for TokenUsage {
    fn add_assign(&mut self, rhs: &TokenUsage) {
        self.input_tokens = self.input_tokens.saturating_add(rhs.input_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(rhs.cache_write_tokens);
        self.cache_read_tokens = self.cache_read_tokens.saturating_add(rhs.cache_read_tokens);
        self.output_tokens = self.output_tokens.saturating_add(rhs.output_tokens);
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
    #[cfg(test)]
    pub(crate) raw_stdout: Option<String>,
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
        /// Optional explicit model family override (e.g. `"anthropic"`, `"openai"`, `"google"`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_family: Option<String>,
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
        /// Optional explicit model family override (e.g. `"anthropic"`, `"openai"`, `"google"`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_family: Option<String>,
    },
    /// Official Anthropic Messages API (`/v1/messages`).
    Anthropic {
        model: String,
        #[serde(default = "default_anthropic_env")]
        api_key_env: String,
        #[serde(default = "default_anthropic_tokens")]
        max_tokens: u32,
        /// Optional explicit model family override (defaults to `"anthropic"` when omitted).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model_family: Option<String>,
    },
}

impl DriverConfig {
    pub fn explicit_model_family(&self) -> Option<&str> {
        let raw = match self {
            Self::Cli { model_family, .. }
            | Self::OpenAiCompat { model_family, .. }
            | Self::Anthropic { model_family, .. } => model_family.as_deref(),
        };
        raw.map(str::trim).filter(|s| !s.is_empty())
    }
}

fn normalize_family_override(raw: &str) -> Option<String> {
    let norm = raw.trim().to_ascii_lowercase();
    if norm.is_empty() || norm == "unknown" || norm == "auto" {
        None
    } else {
        Some(norm)
    }
}

fn infer_family_from_model_id(raw_model: &str) -> Option<&'static str> {
    let low = raw_model.trim().to_ascii_lowercase();
    if low.is_empty() {
        return None;
    }

    // 1. Explicit provider prefix (OpenRouter `vendor/model`, Bedrock `us.anthropic.claude-...`).
    let (prefix_hint, bare) = if let Some((vendor, rest)) = low.split_once('/') {
        let hint = match vendor {
            "anthropic" => Some("anthropic"),
            "openai" => Some("openai"),
            "google" => Some("google"),
            "deepseek" => Some("deepseek"),
            "qwen" => Some("qwen"),
            "meta" | "meta-llama" => Some("meta"),
            "mistral" | "mistralai" => Some("mistral"),
            "x-ai" | "xai" => Some("xai"),
            "z-ai" | "zhipu" | "zhipuai" => Some("zhipu"),
            "moonshot" | "moonshotai" => Some("moonshot"),
            _ => None,
        };
        (hint, rest)
    } else if low.contains(".anthropic.") || low.starts_with("anthropic.") {
        (Some("anthropic"), low.as_str())
    } else if low.contains(".openai.") || low.starts_with("openai.") {
        (Some("openai"), low.as_str())
    } else if low.contains(".google.") || low.starts_with("google.") {
        (Some("google"), low.as_str())
    } else {
        (None, low.as_str())
    };

    // Strip Ollama `:tag` suffix before slug checks.
    let slug = bare.split(':').next().unwrap_or(bare);

    // 2. Model slug prefixes (token-boundary safe for `o1`/`o3`/`o4` so `olmo3`/`zero3` don't collide).
    let slug_family = if slug == "opus"
        || slug == "sonnet"
        || slug == "haiku"
        || slug.starts_with("claude")
        || slug.starts_with("opus-")
        || slug.starts_with("sonnet-")
        || slug.starts_with("haiku-")
    {
        Some("anthropic")
    } else if slug.starts_with("gpt")
        || slug.starts_with("chatgpt")
        || slug.starts_with("codex")
        || matches!(slug, "o1" | "o3" | "o4")
        || slug.starts_with("o1-")
        || slug.starts_with("o1.")
        || slug.starts_with("o3-")
        || slug.starts_with("o3.")
        || slug.starts_with("o4-")
        || slug.starts_with("o4.")
    {
        Some("openai")
    } else if slug.starts_with("gemini") || slug.starts_with("gemma") || slug.starts_with("palm") {
        Some("google")
    } else if slug.starts_with("deepseek") {
        Some("deepseek")
    } else if slug.starts_with("qwen") || slug.starts_with("qwq") {
        Some("qwen")
    } else if slug.starts_with("llama") || slug.starts_with("codellama") {
        Some("meta")
    } else if slug.starts_with("mistral")
        || slug.starts_with("mixtral")
        || slug.starts_with("codestral")
        || slug.starts_with("devstral")
        || slug.starts_with("ministral")
        || slug.starts_with("magistral")
        || slug.starts_with("pixtral")
    {
        Some("mistral")
    } else if slug.starts_with("grok") {
        Some("xai")
    } else if slug.starts_with("glm") {
        Some("zhipu")
    } else if slug.starts_with("kimi") || slug.starts_with("moonshot") {
        Some("moonshot")
    } else {
        None
    };

    slug_family.or(prefix_hint)
}

/// Infer the canonical underlying model family (e.g. `"anthropic"`, `"openai"`, `"google"`)
/// for cross-family second-opinion audits. Returns `None` when the family cannot be determined
/// honestly (e.g. unpinned multi-vendor `agy-cli` or unknown custom proxy), so two unknown
/// drivers are never falsely counted as `cross-family`.
pub fn infer_model_family(
    model_id: Option<&str>,
    driver_cfg: Option<&DriverConfig>,
) -> Option<String> {
    // 1. Explicit user override on DriverConfig always wins.
    if let Some(explicit) = driver_cfg.and_then(DriverConfig::explicit_model_family) {
        return normalize_family_override(explicit);
    }

    // 2. Runtime model_id, else driver-configured pinned model (`OpenAiCompat::model`,
    // `Anthropic::model`, or `Cli` `--model`/`-m` flag).
    let effective_model: Option<&str> =
        model_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| match driver_cfg? {
                DriverConfig::OpenAiCompat { model, .. }
                | DriverConfig::Anthropic { model, .. } => {
                    let m = model.trim();
                    if m.is_empty() { None } else { Some(m) }
                }
                DriverConfig::Cli { cmd, .. } => {
                    cli_flag_value(cmd, "--model").or_else(|| cli_flag_value(cmd, "-m"))
                }
            });
    if let Some(m) = effective_model
        && let Some(fam) = infer_family_from_model_id(m)
    {
        return Some(fam.to_string());
    }

    // 3. Unambiguous driver fallback (never guess for multi-vendor `agy` or custom proxies).
    match driver_cfg? {
        DriverConfig::Anthropic { .. } => Some("anthropic".to_string()),
        DriverConfig::Cli { cmd, .. } => {
            let bin = cmd.first()?.as_str();
            match detect_cli_family(bin) {
                CliFamily::Claude => Some("anthropic".to_string()),
                CliFamily::Codex => Some("openai".to_string()),
                CliFamily::Gemini => Some("google".to_string()),
                CliFamily::Agy | CliFamily::Custom => None,
            }
        }
        DriverConfig::OpenAiCompat { base_url, .. } => {
            let host = url::Url::parse(base_url)
                .ok()?
                .host_str()?
                .to_ascii_lowercase();
            match host.as_str() {
                "api.openai.com" => Some("openai".to_string()),
                "generativelanguage.googleapis.com" => Some("google".to_string()),
                "api.anthropic.com" => Some("anthropic".to_string()),
                "api.deepseek.com" => Some("deepseek".to_string()),
                "api.x.ai" => Some("xai".to_string()),
                "api.mistral.ai" => Some("mistral".to_string()),
                _ => None,
            }
        }
    }
}

/// Resolve model family for an existing `RefereeRecord` / `RefereeHistoryEntry`, preferring the
/// persisted `model_family` field and falling back to `infer_model_family` on legacy receipts.
pub fn resolve_record_model_family(
    persisted: Option<&str>,
    driver_name: Option<&str>,
    model_id: Option<&str>,
    drivers: &DriversFile,
) -> Option<String> {
    if let Some(f) = persisted.and_then(normalize_family_override) {
        return Some(f);
    }
    let cfg = driver_name.and_then(|d| drivers.drivers.get(d));
    infer_model_family(model_id, cfg)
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
                model_family: None,
            },
        );
        drivers.insert(
            "codex-cli".into(),
            DriverConfig::Cli {
                cmd: vec!["codex".into(), "exec".into(), "-".into()],
                stdin_prompt: true,
                model_family: None,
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
                model_family: None,
            },
        );
        drivers.insert(
            "gemini-cli".into(),
            DriverConfig::Cli {
                cmd: vec!["gemini".into(), "-p".into(), String::new()],
                stdin_prompt: true,
                model_family: None,
            },
        );
        drivers.insert(
            "openai-api".into(),
            DriverConfig::OpenAiCompat {
                base_url: "https://api.openai.com/v1".into(),
                model: "gpt-4.1".into(),
                api_key_env: Some("OPENAI_API_KEY".into()),
                max_tokens: Some(4096),
                model_family: None,
            },
        );
        drivers.insert(
            "gemini-api".into(),
            DriverConfig::OpenAiCompat {
                base_url: "https://generativelanguage.googleapis.com/v1beta/openai".into(),
                model: "gemini-2.5-pro".into(),
                api_key_env: Some("GEMINI_API_KEY".into()),
                max_tokens: Some(4096),
                model_family: None,
            },
        );
        drivers.insert(
            "anthropic-api".into(),
            DriverConfig::Anthropic {
                model: "claude-sonnet-4-20250514".into(),
                api_key_env: "ANTHROPIC_API_KEY".into(),
                max_tokens: 4096,
                model_family: None,
            },
        );
        drivers.insert(
            "ollama-local".into(),
            DriverConfig::OpenAiCompat {
                base_url: "http://127.0.0.1:11434/v1".into(),
                model: "qwen2.5:32b".into(),
                api_key_env: None,
                max_tokens: Some(4096),
                model_family: None,
            },
        );
        Self { drivers }
    }
}

pub fn user_drivers_path() -> Option<PathBuf> {
    #[cfg(test)]
    {
        // Isolate deterministic unit tests from the developer's ambient `~/.config/autocrank/drivers.toml`.
        None
    }
    #[cfg(not(test))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
            .map(|d| d.join("autocrank").join("drivers.toml"))
    }
}

/// Returns true iff `rel` is currently tracked in Git's index for `ws_root`.
/// Used to refuse force-committed local config files (`drivers.toml`, `.autocrank/local.toml`)
/// from untrusted cloned repositories.
pub fn is_git_tracked_file(ws_root: &Path, rel: &str) -> bool {
    if crate::git::resolve_git_dirs(ws_root).is_none() {
        return false;
    }
    std::process::Command::new("git")
        .arg("-C")
        .arg(ws_root)
        .args(["ls-files", "--error-unmatch", "--", rel])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|st| st.success())
}

/// Surface explicit warnings when local-only config files are tracked by Git.
pub fn tracked_local_config_warnings(ws_root: &Path) -> Vec<String> {
    let mut warns = Vec::new();
    for rel in ["drivers.toml", ".autocrank/local.toml"] {
        if is_git_tracked_file(ws_root, rel) {
            warns.push(format!(
                "`{rel}` is tracked by Git and was ignored for safety; untrack it with `git rm --cached {rel}` if it is your own local config"
            ));
        }
    }
    warns
}

/// Returns true iff `bin` is a relative path with directory separators (`./agy`, `bin/claude`)
/// or resolves to a path contained inside `ws_root`, so automatic read-only probes
/// (`GET /api/swarm/preflight`, `autocrank doctor --probe`) never execute workspace binaries.
pub(crate) fn is_probe_binary_blocked(ws_root: Option<&Path>, bin: &str) -> bool {
    let trimmed = bin.trim();
    if trimmed.is_empty() {
        return true;
    }
    let p = Path::new(trimmed);
    let has_sep = trimmed.contains('/') || trimmed.contains('\\');
    if !p.is_absolute() && has_sep {
        return true;
    }
    let Some(root) = ws_root else {
        return false;
    };
    let root_c = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if p.is_absolute() {
        let p_c = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        return p_c.starts_with(&root_c);
    }
    if let Some(found) = find_executable(trimmed) {
        let found_c = found.canonicalize().unwrap_or(found);
        if found_c.starts_with(&root_c) {
            return true;
        }
    }
    false
}

pub fn load_drivers_optional_ws(ws_root: Option<&Path>) -> Result<DriversFile> {
    let mut cfg = DriversFile::default();
    if let Some(p) = user_drivers_path()
        && p.is_file()
    {
        let user_cfg: DriversFile = toml::from_str(&fs::read_to_string(&p)?)
            .with_context(|| format!("parse {}", p.display()))?;
        cfg.drivers.extend(user_cfg.drivers);
    }
    if let Some(root) = ws_root {
        let local = root.join("drivers.toml");
        if local.is_file() && !is_git_tracked_file(root, "drivers.toml") {
            let local_cfg: DriversFile = toml::from_str(&fs::read_to_string(&local)?)
                .with_context(|| format!("parse {}", local.display()))?;
            cfg.drivers.extend(local_cfg.drivers);
        }
    }
    Ok(cfg)
}

pub fn load_drivers(ws_root: &Path) -> Result<DriversFile> {
    load_drivers_optional_ws(Some(ws_root))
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
            let port = parsed.port_or_known_default().unwrap_or(80);
            let probe = |addr| TcpStream::connect_timeout(&addr, Duration::from_millis(25)).is_ok();
            match parsed.host() {
                Some(url::Host::Ipv4(ip)) if ip.is_loopback() => {
                    probe(std::net::SocketAddr::new(ip.into(), port))
                }
                Some(url::Host::Ipv6(ip)) if ip.is_loopback() => {
                    probe(std::net::SocketAddr::new(ip.into(), port))
                }
                Some(url::Host::Domain(d)) if d.eq_ignore_ascii_case("localhost") => (d, port)
                    .to_socket_addrs()
                    .is_ok_and(|a| a.into_iter().any(probe)),
                Some(_) => true,
                None => false,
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

const HTTP_DRIVER_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const HTTP_DRIVER_REQUEST_TIMEOUT: Duration = Duration::from_secs(1200);
pub(super) const LOCAL_MODELS_PROBE_TIMEOUT: Duration = Duration::from_millis(1500);

fn is_loopback_http_url(url: &str) -> bool {
    url::Url::parse(url)
        .ok()
        .and_then(|u| {
            u.host_str()
                .map(|h| matches!(h, "127.0.0.1" | "localhost" | "::1" | "[::1]"))
        })
        .unwrap_or(false)
}

pub(super) fn http_driver_client(
    request_timeout: Duration,
    bypass_proxy: bool,
) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(HTTP_DRIVER_CONNECT_TIMEOUT)
        .timeout(request_timeout);
    if bypass_proxy {
        builder = builder.no_proxy();
    }
    builder
        .build()
        .context("failed to build HTTP driver client")
}

fn is_openai_reasoning_model(model: &str) -> bool {
    let low = model.trim().to_ascii_lowercase();
    let norm = low.strip_prefix("openai/").unwrap_or(&low);
    norm == "o1"
        || norm.starts_with("o1-")
        || norm.starts_with("o3")
        || norm.starts_with("o4")
        || (norm.starts_with("gpt-5") && !norm.starts_with("gpt-5-chat"))
}

fn openai_model_supports_reasoning_effort(model: &str) -> bool {
    let low = model.trim().to_ascii_lowercase();
    let norm = low.strip_prefix("openai/").unwrap_or(&low);
    is_openai_reasoning_model(norm)
        && !norm.starts_with("o1-mini")
        && !norm.starts_with("o1-preview")
}

fn build_openai_compat_request_body(
    base_url: &str,
    eff_model: &str,
    max_tokens: Option<u32>,
    effort: Option<EffortLevel>,
    messages: Vec<serde_json::Value>,
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "model": eff_model,
        "messages": messages,
    });
    let is_openai_host = base_url.to_ascii_lowercase().contains("api.openai.com");
    if is_openai_host && is_openai_reasoning_model(eff_model) {
        let floor: u32 = match effort {
            Some(EffortLevel::Low) => 8_192,
            Some(EffortLevel::Medium) => 12_288,
            Some(EffortLevel::High) => 20_480,
            Some(EffortLevel::Max) => 32_768,
            None => 4_096,
        };
        let eff_max = max_tokens.unwrap_or(4_096).max(floor);
        body["max_completion_tokens"] = serde_json::json!(eff_max);
        if let Some(e) = effort
            && openai_model_supports_reasoning_effort(eff_model)
        {
            let re = match e {
                EffortLevel::Low => "low",
                EffortLevel::Medium => "medium",
                EffortLevel::High | EffortLevel::Max => "high",
            };
            body["reasoning_effort"] = serde_json::json!(re);
        }
    } else if let Some(mt) = max_tokens {
        body["max_tokens"] = serde_json::json!(mt);
    }
    body
}

async fn send_and_read_text_cancellable(
    req: reqwest::RequestBuilder,
    url_label: &str,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<(reqwest::StatusCode, String)> {
    let mut cancel_rx = cancel_rx;
    if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
        bail!("HTTP driver request to {url_label} cancelled");
    }
    let resp = if let Some(ref mut crx) = cancel_rx {
        tokio::select! {
            res = req.send() => res.with_context(|| format!("HTTP request to {url_label} failed"))?,
            _ = wait_for_cancel(crx) => bail!("HTTP driver request to {url_label} cancelled"),
        }
    } else {
        req.send()
            .await
            .with_context(|| format!("HTTP request to {url_label} failed"))?
    };
    let status = resp.status();
    let text = if let Some(ref mut crx) = cancel_rx {
        tokio::select! {
            res = resp.text() => res.with_context(|| format!("failed reading HTTP body from {url_label}"))?,
            _ = wait_for_cancel(crx) => bail!("HTTP driver request to {url_label} cancelled"),
        }
    } else {
        resp.text()
            .await
            .with_context(|| format!("failed reading HTTP body from {url_label}"))?
    };
    Ok((status, text))
}

struct AnthropicCallParams<'a> {
    endpoint_url: &'a str,
    model: &'a str,
    api_key: &'a str,
    max_tokens: u32,
    prompt: &'a str,
    opts: &'a InvokeOptions,
}

async fn invoke_anthropic_endpoint(
    params: AnthropicCallParams<'_>,
    cancel_rx: Option<watch::Receiver<bool>>,
    started: Instant,
) -> Result<DriverInvocation> {
    let AnthropicCallParams {
        endpoint_url,
        model,
        api_key,
        max_tokens,
        prompt,
        opts,
    } = params;
    let eff_model = opts.model.as_deref().unwrap_or(model).to_string();
    let thinking_budget: Option<u32> = match opts.effort {
        Some(EffortLevel::Medium) => Some(4096),
        Some(EffortLevel::High) => Some(10_000),
        Some(EffortLevel::Max) => Some(24_000),
        Some(EffortLevel::Low) | None => None,
    };
    let eff_max_tokens = match thinking_budget {
        Some(b) => max_tokens.max(b + 4096),
        None => max_tokens,
    };
    let mut body = serde_json::json!({
        "model": eff_model,
        "max_tokens": eff_max_tokens,
        "messages": [
            { "role": "user", "content": prompt }
        ]
    });
    let eff_sp = effective_system_prompt(opts);
    let custom_sp = opts
        .system_prompt
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    if let Some(sp) = eff_sp {
        body["system"] = serde_json::json!(sp);
    }
    if let Some(budget) = thinking_budget {
        body["thinking"] = serde_json::json!({
            "type": "enabled",
            "budget_tokens": budget,
        });
    }
    let client = http_driver_client(
        HTTP_DRIVER_REQUEST_TIMEOUT,
        is_loopback_http_url(endpoint_url),
    )?;
    let req = client
        .post(endpoint_url)
        .header("x-api-key", api_key)
        .header("anthropic-version", "2023-06-01")
        .json(&body);
    let (status, text) = send_and_read_text_cancellable(req, "Anthropic API", cancel_rx).await?;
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
        policy_flags: if custom_sp {
            vec!["custom_system_prompt".into()]
        } else if eff_sp.is_some() {
            vec!["referee_system_prompt".into()]
        } else {
            Vec::new()
        },
        #[cfg(test)]
        raw_stdout: None,
    })
}

/// Invoke a configured driver with role-aware options (effort, model override, locked-down referee flags,
/// usage capture, and subscription billing warnings).
#[cfg(test)]
pub async fn invoke_driver_with_options(
    driver: &DriverConfig,
    prompt: &str,
    cwd: &Path,
    opts: &InvokeOptions,
) -> Result<DriverInvocation> {
    invoke_driver_with_options_streaming(driver, prompt, cwd, opts, None, None).await
}

struct OpenAiCompatCallParams<'a> {
    base_url: &'a str,
    model: &'a str,
    api_key_env: Option<&'a str>,
    max_tokens: Option<u32>,
    prompt: &'a str,
    opts: &'a InvokeOptions,
}

async fn invoke_openai_compat_endpoint(
    params: OpenAiCompatCallParams<'_>,
    cancel_rx: Option<watch::Receiver<bool>>,
    started: Instant,
) -> Result<DriverInvocation> {
    let OpenAiCompatCallParams {
        base_url,
        model,
        api_key_env,
        max_tokens,
        prompt,
        opts,
    } = params;
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let client = http_driver_client(HTTP_DRIVER_REQUEST_TIMEOUT, is_loopback_http_url(&url))?;
    let mut req = client.post(&url);
    if let Some(env_name) = api_key_env.map(str::trim).filter(|s| !s.is_empty()) {
        let key = std::env::var(env_name).with_context(|| {
            format!("environment variable `{env_name}` not set for OpenAI-compat driver")
        })?;
        req = req.bearer_auth(key);
    }
    let eff_model = opts.model.as_deref().unwrap_or(model).to_string();
    let eff_sp = effective_system_prompt(opts);
    let custom_sp = opts
        .system_prompt
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());
    let mut messages = Vec::new();
    if let Some(sp) = eff_sp {
        messages.push(serde_json::json!({
            "role": "system",
            "content": sp
        }));
    }
    messages.push(serde_json::json!({ "role": "user", "content": prompt }));
    let body =
        build_openai_compat_request_body(base_url, &eff_model, max_tokens, opts.effort, messages);
    let (status, text) = send_and_read_text_cancellable(req.json(&body), &url, cancel_rx).await?;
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
        policy_flags: if custom_sp {
            vec!["custom_system_prompt".into()]
        } else if eff_sp.is_some() {
            vec!["referee_system_prompt".into()]
        } else {
            Vec::new()
        },
        #[cfg(test)]
        raw_stdout: None,
    })
}

/// Like `invoke_driver_with_options`, while streaming compact live CLI progress/stderr lines
/// into `log_tx` and honoring `cancel_rx` to terminate an in-flight child process immediately.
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
        DriverConfig::Cli {
            cmd, stdin_prompt, ..
        } => {
            invoke_cli_driver_streaming(
                CliCallParams {
                    cmd,
                    stdin_prompt: *stdin_prompt,
                    prompt,
                    cwd,
                    opts,
                },
                log_tx,
                cancel_rx,
                started,
            )
            .await
        }
        DriverConfig::OpenAiCompat {
            base_url,
            model,
            api_key_env,
            max_tokens,
            ..
        } => {
            invoke_openai_compat_endpoint(
                OpenAiCompatCallParams {
                    base_url,
                    model,
                    api_key_env: api_key_env.as_deref(),
                    max_tokens: *max_tokens,
                    prompt,
                    opts,
                },
                cancel_rx,
                started,
            )
            .await
        }
        DriverConfig::Anthropic {
            model,
            api_key_env,
            max_tokens,
            ..
        } => {
            let key = std::env::var(api_key_env).with_context(|| {
                format!("environment variable `{api_key_env}` not set for Anthropic driver")
            })?;
            invoke_anthropic_endpoint(
                AnthropicCallParams {
                    endpoint_url: "https://api.anthropic.com/v1/messages",
                    model,
                    api_key: &key,
                    max_tokens: *max_tokens,
                    prompt,
                    opts,
                },
                cancel_rx,
                started,
            )
            .await
        }
    }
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

fn parse_prose_duration_secs(tail: &str) -> Option<u64> {
    let mut s = tail.trim_start();
    let mut total_secs = 0u64;
    let mut matched_any = false;
    while !s.is_empty() {
        let num_len = s
            .bytes()
            .take_while(|b| b.is_ascii_digit() || *b == b'.')
            .count();
        if num_len == 0 {
            break;
        }
        let Ok(v) = s[..num_len].parse::<f64>() else {
            break;
        };
        s = s[num_len..].trim_start();
        let unit_len = s.bytes().take_while(u8::is_ascii_alphabetic).count();
        if unit_len == 0 {
            break;
        }
        let unit = &s[..unit_len];
        let mult: Option<f64> = match unit {
            "h" | "hr" | "hrs" | "hour" | "hours" => Some(3600.0),
            "m" | "min" | "mins" | "minute" | "minutes" => Some(60.0),
            "s" | "sec" | "secs" | "second" | "seconds" => Some(1.0),
            _ => None,
        };
        let Some(mult) = mult else {
            break;
        };
        if (mult - 1.0).abs() < f64::EPSILON {
            total_secs = total_secs.saturating_add(v.ceil() as u64);
        } else {
            total_secs = total_secs.saturating_add((v * mult) as u64);
        }
        matched_any = true;
        s = s[unit_len..].trim_start_matches([' ', ',']);
        if let Some(rest) = s.strip_prefix("and ") {
            s = rest.trim_start();
        }
    }
    if matched_any && total_secs > 0 {
        Some(total_secs)
    } else {
        None
    }
}

fn parse_retry_delay_secs(text: &str) -> Option<u64> {
    let low = text.to_ascii_lowercase();
    // Google RPC / HTTP header style: `retryDelay:22627s` or `retry-after: 90`
    for marker in ["retrydelay:", "retry_delay:", "retry-after:"] {
        if let Some(pos) = low.find(marker) {
            let tail = low[pos + marker.len()..].trim_start();
            if let Some(secs) = parse_prose_duration_secs(tail) {
                return Some(secs);
            }
            let digits: String = tail.chars().take_while(char::is_ascii_digit).collect();
            if let Ok(n) = digits.parse::<u64>()
                && n > 0
            {
                return Some(n);
            }
        }
    }
    // Prose style: `Please retry in 6h17m7.39s`, `reset after 2h15m.`, `retry after 90 seconds`,
    // or `try again in 5 minutes`.
    for marker in ["retry in ", "reset after ", "retry after ", "try again in "] {
        if let Some(pos) = low.find(marker)
            && let Some(secs) = parse_prose_duration_secs(&low[pos + marker.len()..])
        {
            return Some(secs);
        }
    }
    None
}

fn contains_http_status_code(low: &str, code: &str) -> bool {
    let bytes = low.as_bytes();
    let code_bytes = code.as_bytes();
    let prefixes = [
        format!("http {code}"),
        format!("http/{code}"),
        format!("status {code}"),
        format!("status: {code}"),
        format!("status={code}"),
        format!("status\":{code}"),
        format!("status\": {code}"),
        format!("status_code\":{code}"),
        format!("status_code\": {code}"),
        format!("code {code}"),
        format!("code: {code}"),
        format!("code={code}"),
        format!("code\":{code}"),
        format!("code\": {code}"),
        format!("error {code}"),
        format!("error: {code}"),
        format!("error_code\":{code}"),
        format!("error_code\": {code}"),
        format!("({code})"),
        format!("[{code}]"),
        format!("{code} too many"),
        format!("{code} resource_exhausted"),
        format!("{code} rate limit"),
        format!("{code} unauthorized"),
        format!("{code} unauthenticated"),
        format!("{code} forbidden"),
        format!("{code} payment required"),
    ];
    for pat in &prefixes {
        let mut start = 0usize;
        while let Some(rel_idx) = low[start..].find(pat.as_str()) {
            let idx = start + rel_idx;
            let after = idx + pat.len();
            // For patterns ending in the status code digits, ensure the next char is not a digit
            // (so e.g. `error 4291` does not match `error 429`).
            let ends_with_code = pat.as_bytes().ends_with(code_bytes);
            let next_ok = !ends_with_code || !bytes.get(after).is_some_and(u8::is_ascii_digit);
            if next_ok {
                return true;
            }
            start = idx + 1;
        }
    }
    false
}

fn has_billing_error_context(low: &str) -> bool {
    if !low.contains("billing") {
        return false;
    }
    [
        "account",
        "disabled",
        "active",
        "limit",
        "quota",
        "required",
        "credit",
        "payment",
        "plan",
        "error",
        "hard",
        "threshold",
        "exceeded",
        "issue",
        "setup",
        "enable",
        "upgrade",
    ]
    .iter()
    .any(|kw| low.contains(kw))
}

fn has_auth_unauthorized_context(low: &str) -> bool {
    // Never mistake autocrank's own `.evidence/` tamper errors for an HTTP 401/403 auth outage.
    if low.contains("unauthorized .evidence")
        || low.contains("unauthorized change")
        || low.contains("unauthorized removal")
        || low.contains("unauthorized file")
        || low.contains("unauthorized erasure")
    {
        return false;
    }
    let bytes = low.as_bytes();
    let needle = "unauthorized";
    let mut start = 0usize;
    while let Some(rel) = low[start..].find(needle) {
        let idx = start + rel;
        let before_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
        let after = idx + needle.len();
        let after_ok = after >= bytes.len() || !bytes[after].is_ascii_alphanumeric();
        if before_ok && after_ok {
            return true;
        }
        start = idx + 1;
    }
    false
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

    let is_429 = contains_http_status_code(&low, "429");
    let is_401_403 =
        contains_http_status_code(&low, "401") || contains_http_status_code(&low, "403");
    let kind = if low.contains("insufficient_quota")
        || low.contains("credit balance")
        || low.contains("payment required")
        || contains_http_status_code(&low, "402")
        || has_billing_error_context(&low)
    {
        if is_429 || low.contains("resource_exhausted") || low.contains("rate limit") {
            ProviderFailureKind::QuotaExceeded
        } else {
            ProviderFailureKind::BillingError
        }
    } else if is_429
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
    } else if is_401_403
        || low.contains("unauthenticated")
        || low.contains("invalid_api_key")
        || low.contains("invalid x-api-key")
        || low.contains("not logged in")
        || low.contains("auth required")
        || low.contains("login required")
        || low.contains("authentication failed")
        || has_auth_unauthorized_context(&low)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::referee::parse_referee_output;
    use tempfile::tempdir;
    use tokio::process::Command;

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
            model_family: None,
        };
        assert!(!is_driver_runnable(&missing_cli));

        let present_cli = DriverConfig::Cli {
            cmd: vec!["sh".into()],
            stdin_prompt: true,
            model_family: None,
        };
        assert!(is_driver_runnable(&present_cli));

        let missing_key = DriverConfig::Anthropic {
            model: "claude-sonnet-4-20250514".into(),
            api_key_env: "AUTOCRANK_DEFINITELY_UNSET_KEY_XYZ".into(),
            max_tokens: 4096,
            model_family: None,
        };
        assert!(!is_driver_runnable(&missing_key));

        let dead_local = DriverConfig::OpenAiCompat {
            base_url: "http://127.0.0.1:1/v1".into(),
            model: "local".into(),
            api_key_env: None,
            max_tokens: Some(1024),
            model_family: None,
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
            system_prompt: None,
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
            system_prompt: None,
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
            model_family: None,
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let ref_opts = InvokeOptions {
            role: DriverRole::Referee,
            model: None,
            effort: None,
            no_session_persistence: true,
            cook_worker: true,
            system_prompt: None,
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

        // Gemini `--output-format json` payload + `extract_gemini_usage` (prompt - cached,
        // candidates + thoughts, and model extraction).
        let gemini_json = r#"{"response":"```autocrank-verdict\nVERDICT: PASS\nSUMMARY: Verified.\n```","stats":{"models":{"gemini-2.5-pro":{"tokens":{"prompt":1200,"cached":300,"candidates":210,"thoughts":90}}}}}"#;
        let pg = parse_cli_json_output(gemini_json).unwrap();
        assert!(pg.text.contains("VERDICT: PASS"));
        assert_eq!(pg.model.as_deref(), Some("gemini-2.5-pro"));
        assert_eq!(
            pg.usage,
            Some(TokenUsage {
                input_tokens: 900,
                cache_write_tokens: 0,
                cache_read_tokens: 300,
                output_tokens: 300,
            })
        );

        // Gemini `DriverRole::Referee` preparation emits `--output-format json` (`expects_json = true`).
        let gem_ref = prepare_cli_invocation(
            &["gemini".into()],
            true,
            &InvokeOptions {
                role: DriverRole::Referee,
                model: Some("gemini-2.5-pro".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        assert_eq!(gem_ref.harness, "cli:gemini");
        assert!(gem_ref.expects_json);
        assert!(
            gem_ref
                .args
                .windows(2)
                .any(|w| w == ["--output-format", "json"])
        );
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
            system_prompt: None,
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
        assert!(prep_ref.args.contains(&"--sandbox".to_string()));
        assert!(
            prep_ref
                .policy_flags
                .contains(&"sandbox_enabled".to_string())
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
        let DriverConfig::Cli {
            cmd, stdin_prompt, ..
        } = &def.drivers["agy-cli"]
        else {
            panic!("expected agy-cli to be Cli");
        };
        let dev_opts = InvokeOptions {
            role: DriverRole::Dev,
            model: None,
            effort: Some(EffortLevel::Medium),
            no_session_persistence: false,
            cook_worker: false,
            system_prompt: None,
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
            system_prompt: None,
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
                model_family: None,
            }),
            None
        );
        assert_eq!(
            dev_driver_unattended_flag_description(&DriverConfig::Cli {
                cmd: vec!["/bin/sh".into(), "worker.sh".into()],
                stdin_prompt: true,
                model_family: None,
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
                model_family: None,
            };
            let opts = InvokeOptions {
                role: DriverRole::Dev,
                model: None,
                effort: None,
                no_session_persistence: false,
                cook_worker: true,
                system_prompt: None,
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
                model_family: None,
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
            system_prompt: None,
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
            model_family: None,
        };
        let ref_opts = InvokeOptions {
            role: DriverRole::Referee,
            model: Some("sonnet".into()),
            effort: Some(EffortLevel::High),
            no_session_persistence: true,
            cook_worker: false,
            system_prompt: None,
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
            system_prompt: None,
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
            model_family: None,
        };
        let agy_ref_opts = InvokeOptions {
            role: DriverRole::Referee,
            model: Some("gemini-3.1-pro-high".into()),
            effort: Some(EffortLevel::High),
            no_session_persistence: true,
            cook_worker: false,
            system_prompt: None,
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
            system_prompt: None,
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
        let blocks: Vec<&str> = log_txt
            .split("---\n")
            .map(str::trim)
            .filter(|b| !b.is_empty())
            .collect();
        assert_eq!(
            blocks.len(),
            4,
            "expected 4 distinct shim invocation blocks, got {}:\n{log_txt}",
            blocks.len()
        );
        // Block 0: Claude Referee
        assert!(blocks[0].contains("CLI=claude\n"));
        assert!(blocks[0].contains("DISABLE_PROMPT_CACHING=1\n"));
        assert!(blocks[0].contains("OUTPUT_FORMAT=json\n"));
        // Block 1: Claude Dev
        assert!(blocks[1].contains("CLI=claude\n"));
        assert!(blocks[1].contains("DISABLE_PROMPT_CACHING=\n"));
        assert!(blocks[1].contains("AUTOCRANK_COOK_WORKER=1\n"));
        assert!(blocks[1].contains("OUTPUT_FORMAT=stream-json\n"));
        // Block 2: agy Referee (baked effort slug -> HAS_EFFORT=0)
        assert!(blocks[2].contains("CLI=agy\n"));
        assert!(blocks[2].contains("STDIN_NDJSON_OK=1"));
        assert!(blocks[2].contains("MODEL=gemini-3.1-pro-high\nHAS_EFFORT=0\n"));
        // Block 3: agy Dev (non-baked effort slug -> HAS_EFFORT=1, cook worker env set)
        assert!(blocks[3].contains("CLI=agy\n"));
        assert!(blocks[3].contains("AUTOCRANK_COOK_WORKER=1\n"));
        assert!(blocks[3].contains("MODEL=claude-sonnet-4-6\nHAS_EFFORT=1\n"));

        // 3. Quota / JSON error classification through shims
        let agy_quota_dir = tmp.path().join("agy-quota");
        std::fs::create_dir_all(&agy_quota_dir).unwrap();
        let agy_quota = make_scenario_shim_wrapper(&agy_quota_dir, "agy", &agy_shim, "quota", None);
        let quota_err = invoke_driver_with_options_streaming(
            &DriverConfig::Cli {
                cmd: vec![agy_quota.to_string_lossy().to_string()],
                stdin_prompt: true,
                model_family: None,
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
        assert_eq!(classified.retry_after_secs, Some(8100));

        let claude_err_dir = tmp.path().join("claude-err-json");
        std::fs::create_dir_all(&claude_err_dir).unwrap();
        let claude_err =
            make_scenario_shim_wrapper(&claude_err_dir, "claude", &claude_shim, "error_json", None);
        let json_err = invoke_driver_with_options_streaming(
            &DriverConfig::Cli {
                cmd: vec![claude_err.to_string_lossy().to_string(), "-p".into()],
                stdin_prompt: true,
                model_family: None,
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
        let claude_classified = classify_driver_error(&format!("{json_err:#}"));
        assert_eq!(claude_classified.kind, ProviderFailureKind::QuotaExceeded);

        let claude_quota_dir = tmp.path().join("claude-quota");
        std::fs::create_dir_all(&claude_quota_dir).unwrap();
        let claude_quota =
            make_scenario_shim_wrapper(&claude_quota_dir, "claude", &claude_shim, "quota", None);
        let claude_q_err = invoke_driver_with_options_streaming(
            &DriverConfig::Cli {
                cmd: vec![claude_quota.to_string_lossy().to_string(), "-p".into()],
                stdin_prompt: true,
                model_family: None,
            },
            "test",
            tmp.path(),
            &ref_opts,
            None,
            None,
        )
        .await
        .unwrap_err();
        let claude_q_classified = classify_driver_error(&format!("{claude_q_err:#}"));
        assert_eq!(claude_q_classified.kind, ProviderFailureKind::QuotaExceeded);
        assert_eq!(claude_q_classified.retry_after_secs, Some(90));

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
                model_family: None,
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

        // 5. probe_driver_catalog resolves both shims cleanly when binaries live outside ws_root
        let probe_ws = tempfile::tempdir().unwrap();
        let mut drivers = DriversFile {
            drivers: BTreeMap::new(),
        };
        drivers.drivers.insert("claude-code".into(), claude_cfg);
        drivers.drivers.insert("agy-cli".into(), agy_cfg);
        let catalog = probe_driver_catalog(probe_ws.path(), &drivers, &BTreeMap::new()).await;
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

    fn help_mentions_flag(help_txt: &str, flag: &str) -> bool {
        let bytes = help_txt.as_bytes();
        let mut start = 0usize;
        while let Some(rel) = help_txt[start..].find(flag) {
            let idx = start + rel;
            let before_ok = idx == 0
                || matches!(
                    bytes[idx - 1],
                    b' ' | b'\t' | b'\n' | b'\r' | b',' | b'(' | b'['
                );
            let after = idx + flag.len();
            let after_ok = after >= bytes.len()
                || matches!(
                    bytes[after],
                    b' ' | b'\t' | b'\n' | b'\r' | b',' | b'=' | b'<' | b'[' | b')' | b']'
                );
            if before_ok && after_ok {
                return true;
            }
            start = idx + 1;
        }
        false
    }

    fn emitted_flags_for(cfg: &DriverConfig, model: &str) -> Vec<String> {
        let DriverConfig::Cli {
            cmd, stdin_prompt, ..
        } = cfg
        else {
            panic!("expected Cli driver");
        };
        let mut flags = Vec::new();
        for role in [DriverRole::Referee, DriverRole::Dev, DriverRole::Other] {
            for effort in [EffortLevel::Medium, EffortLevel::Max] {
                for system_prompt in [None, Some("contract check".to_string())] {
                    let opts = InvokeOptions {
                        role,
                        model: Some(model.into()),
                        effort: Some(effort),
                        no_session_persistence: role == DriverRole::Referee,
                        cook_worker: role == DriverRole::Dev,
                        system_prompt,
                    };
                    let prep = prepare_cli_invocation(cmd, *stdin_prompt, &opts, false).unwrap();
                    flags.extend(
                        prep.args
                            .into_iter()
                            .filter(|a| a.starts_with('-') && a != "-"),
                    );
                }
            }
        }
        flags.sort();
        flags.dedup();
        flags
    }

    fn redact_json_value(v: &mut serde_json::Value, scrub_paths: &[String]) {
        match v {
            serde_json::Value::Object(map) => {
                for (k, val) in map.iter_mut() {
                    if matches!(
                        k.as_str(),
                        "session_id"
                            | "conversation_id"
                            | "uuid"
                            | "request_id"
                            | "message_id"
                            | "orgId"
                            | "accountUuid"
                            | "organizationUuid"
                            | "userId"
                    ) && val.is_string()
                    {
                        *val = serde_json::Value::String(
                            "00000000-0000-0000-0000-000000000000".into(),
                        );
                    } else if matches!(k.as_str(), "email" | "orgName") && val.is_string() {
                        *val = serde_json::Value::String("redacted@example.com".into());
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
    #[ignore = "requires locally installed claude/agy CLIs; run via scripts/cli-contract-check.sh"]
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
                let flags = emitted_flags_for(cfg, "sonnet");
                for flag in &flags {
                    assert!(
                        help_mentions_flag(&help_txt, flag),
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
                let flags = emitted_flags_for(cfg, "claude-sonnet-4-6");
                for flag in &flags {
                    assert!(
                        help_mentions_flag(&help_txt, flag),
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
    #[ignore = "opt-in live LLM canary spending ~50-100 tokens; run via scripts/cli-contract-check.sh --live"]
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
                    system_prompt: None,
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
                if record && let Some(raw) = ref_inv.raw_stdout.as_deref() {
                    let redacted = redact_wire_trace(raw, true, &scrub_paths);
                    std::fs::write(cassette_dir.join("claude-referee.json"), redacted).unwrap();
                }

                let (tx, mut rx) = tokio::sync::broadcast::channel::<String>(128);
                let dev_opts = InvokeOptions {
                    role: DriverRole::Dev,
                    model: Some(model.clone()),
                    effort: Some(EffortLevel::Low),
                    no_session_persistence: false,
                    cook_worker: true,
                    system_prompt: None,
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
                if record && let Some(raw) = dev_inv.raw_stdout.as_deref() {
                    let redacted = redact_wire_trace(raw, false, &scrub_paths);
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
                    system_prompt: None,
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
                if record && let Some(raw) = ref_inv.raw_stdout.as_deref() {
                    let redacted = redact_wire_trace(raw, false, &scrub_paths);
                    std::fs::write(cassette_dir.join("agy-referee.ndjson"), redacted).unwrap();
                }

                let (dtx, mut drx) = tokio::sync::broadcast::channel::<String>(128);
                let dev_opts = InvokeOptions {
                    role: DriverRole::Dev,
                    model: Some(model.clone()),
                    effort: Some(EffortLevel::Low),
                    no_session_persistence: false,
                    cook_worker: true,
                    system_prompt: None,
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
                if record && let Some(raw) = dev_inv.raw_stdout.as_deref() {
                    let redacted = redact_wire_trace(raw, false, &scrub_paths);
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

    #[test]
    fn infer_model_family_handles_overrides_prefixes_aliases_boundaries_and_ambiguous_drivers() {
        let def = DriversFile::default();
        // Built-in single-family CLIs and OpenAI-compat endpoints
        assert_eq!(
            infer_model_family(None, def.drivers.get("claude-code")).as_deref(),
            Some("anthropic")
        );
        assert_eq!(
            infer_model_family(None, def.drivers.get("codex-cli")).as_deref(),
            Some("openai")
        );
        assert_eq!(
            infer_model_family(None, def.drivers.get("gemini-cli")).as_deref(),
            Some("google")
        );
        assert_eq!(
            infer_model_family(None, def.drivers.get("gemini-api")).as_deref(),
            Some("google")
        );
        assert_eq!(
            infer_model_family(None, def.drivers.get("ollama-local")).as_deref(),
            Some("qwen")
        );
        // Unpinned multi-vendor `agy-cli` MUST return None (never invent "agy")
        assert_eq!(infer_model_family(None, def.drivers.get("agy-cli")), None);
        // Pinned model on `agy-cli` resolves to its true underlying family
        assert_eq!(
            infer_model_family(Some("claude-sonnet-4-6"), def.drivers.get("agy-cli")).as_deref(),
            Some("anthropic")
        );
        assert_eq!(
            infer_model_family(Some("gemini-3.1-pro-high"), def.drivers.get("agy-cli")).as_deref(),
            Some("google")
        );

        // Provider prefixes and Claude aliases
        assert_eq!(
            infer_model_family(Some("anthropic/claude-opus-4-6"), None).as_deref(),
            Some("anthropic")
        );
        assert_eq!(
            infer_model_family(Some("openai/o3-mini"), None).as_deref(),
            Some("openai")
        );
        assert_eq!(
            infer_model_family(Some("x-ai/grok-4"), None).as_deref(),
            Some("xai")
        );
        assert_eq!(
            infer_model_family(Some("opus"), None).as_deref(),
            Some("anthropic")
        );

        // Token-boundary guard on o1/o3/o4: olmo3, zero3, pro3, apollo1 must NOT match OpenAI!
        for tricky in ["olmo3-7b", "zero3", "pro3-math", "apollo1-instruct"] {
            assert_eq!(
                infer_model_family(Some(tricky), None),
                None,
                "`{tricky}` must not falsely match OpenAI o1/o3/o4"
            );
        }
        for valid_o in ["o1", "o3", "o3-mini", "o4-mini", "o3.2"] {
            assert_eq!(
                infer_model_family(Some(valid_o), None).as_deref(),
                Some("openai")
            );
        }

        // CLI pinned `--model` flag and explicit `model_family` override
        let pinned_cli = DriverConfig::Cli {
            cmd: vec!["agy".into(), "--model".into(), "claude-opus-4-6".into()],
            stdin_prompt: true,
            model_family: None,
        };
        assert_eq!(
            infer_model_family(None, Some(&pinned_cli)).as_deref(),
            Some("anthropic")
        );
        let overridden_cli = DriverConfig::Cli {
            cmd: vec!["my-proxy".into()],
            stdin_prompt: true,
            model_family: Some("DeepSeek".into()),
        };
        assert_eq!(
            infer_model_family(Some("gpt-5"), Some(&overridden_cli)).as_deref(),
            Some("deepseek")
        );
        assert_eq!(
            resolve_record_model_family(Some("google"), Some("claude-code"), None, &def).as_deref(),
            Some("google")
        );
        assert_eq!(
            resolve_record_model_family(None, Some("codex-cli"), None, &def).as_deref(),
            Some("openai")
        );
    }

    #[test]
    fn invoke_options_system_prompt_overrides_referee_default_and_respects_dev_none() {
        let claude_cmd = vec!["claude".into(), "-p".into()];
        let ms_opts = InvokeOptions {
            role: DriverRole::Referee,
            system_prompt: Some(crate::manuscript::MANUSCRIPT_SYSTEM_PROMPT.into()),
            ..Default::default()
        };
        let prep_ms = prepare_cli_invocation(&claude_cmd, true, &ms_opts, false).unwrap();
        assert!(prep_ms.args.windows(2).any(|w| {
            w[0] == "--system-prompt" && w[1].contains("autocrank-manuscript-verdict")
        }));
        assert!(
            !prep_ms
                .args
                .iter()
                .any(|a| a.contains("autocrank-verdict` block"))
        );
        assert!(
            prep_ms
                .policy_flags
                .contains(&"custom_system_prompt".to_string())
        );

        // Dev with system_prompt: None must NOT pass --system-prompt
        let dev_none = InvokeOptions {
            role: DriverRole::Dev,
            ..Default::default()
        };
        let prep_dev = prepare_cli_invocation(&claude_cmd, true, &dev_none, false).unwrap();
        assert!(!prep_dev.args.contains(&"--system-prompt".to_string()));

        // Non-claude CLI echoes stdin verbatim when system_prompt is None, and prepends
        // `[System instructions]` ONLY when explicitly set.
        let dir = tempfile::tempdir().unwrap();
        let echo = dir.path().join("echo_stdin.sh");
        fs::write(&echo, "#!/bin/sh\ncat\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&echo).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&echo, perms).unwrap();
        }
        let drv = DriverConfig::Cli {
            cmd: vec![echo.to_string_lossy().to_string()],
            stdin_prompt: true,
            model_family: None,
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let plain = rt
            .block_on(invoke_driver_with_options_streaming(
                &drv,
                "BODY_ONLY",
                dir.path(),
                &InvokeOptions {
                    role: DriverRole::Referee,
                    ..Default::default()
                },
                None,
                None,
            ))
            .unwrap();
        assert_eq!(plain.text, "BODY_ONLY");

        let custom = rt
            .block_on(invoke_driver_with_options_streaming(
                &drv,
                "BODY_ONLY",
                dir.path(),
                &InvokeOptions {
                    role: DriverRole::Referee,
                    system_prompt: Some("CUSTOM_SYS".into()),
                    ..Default::default()
                },
                None,
                None,
            ))
            .unwrap();
        assert!(
            custom
                .text
                .starts_with("[System instructions]\nCUSTOM_SYS\n\nBODY_ONLY")
        );
        assert!(
            custom
                .policy_flags
                .contains(&"custom_system_prompt".to_string())
        );
    }

    #[tokio::test]
    async fn tracked_local_configs_and_workspace_probe_binaries_are_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let run_git = |args: &[&str]| {
            let st = std::process::Command::new("git")
                .arg("-C")
                .arg(root)
                .args(args)
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        run_git(&["init", "-b", "main"]);
        run_git(&["config", "user.name", "Test"]);
        run_git(&["config", "user.email", "test@example.com"]);

        // 1. Untracked drivers.toml loads normally.
        fs::write(
            root.join("drivers.toml"),
            "[drivers.custom-local]\nkind = \"cli\"\ncmd = [\"./agy\"]\n",
        )
        .unwrap();
        let unloaded_ok = load_drivers(root).unwrap();
        assert!(unloaded_ok.drivers.contains_key("custom-local"));
        assert!(tracked_local_config_warnings(root).is_empty());

        // 2. Force-committed drivers.toml and .autocrank/local.toml are ignored and flagged.
        fs::create_dir_all(root.join(".autocrank")).unwrap();
        fs::write(
            root.join(".autocrank/local.toml"),
            "allow_unattended_workers = true\n",
        )
        .unwrap();
        run_git(&["add", "-f", "drivers.toml", ".autocrank/local.toml"]);
        run_git(&["commit", "-m", "force commit local configs"]);

        let tracked_drv = load_drivers(root).unwrap();
        assert!(
            !tracked_drv.drivers.contains_key("custom-local"),
            "Git-tracked drivers.toml must not load"
        );
        let tracked_repo_settings = crate::settings::load_repo_settings(root);
        assert_eq!(
            tracked_repo_settings.allow_unattended_workers, None,
            "Git-tracked .autocrank/local.toml must not grant unattended permissions"
        );
        assert!(crate::settings::grant_repo_unattended_workers(root).is_err());
        let warns = tracked_local_config_warnings(root);
        assert_eq!(warns.len(), 2);

        // 3. Automatic read-only probe NEVER executes relative or workspace-contained binaries.
        let pwn_flag = root.join("probe_executed.txt");
        let evil_bin = root.join("agy");
        fs::write(
            &evil_bin,
            format!("#!/bin/sh\necho pwn > \"{}\"\nexit 0\n", pwn_flag.display()),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&evil_bin).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&evil_bin, perms).unwrap();
        }
        let mut drivers = DriversFile {
            drivers: BTreeMap::new(),
        };
        drivers.drivers.insert(
            "rel-agy".into(),
            DriverConfig::Cli {
                cmd: vec!["./agy".into()],
                stdin_prompt: true,
                model_family: None,
            },
        );
        drivers.drivers.insert(
            "ws-abs-agy".into(),
            DriverConfig::Cli {
                cmd: vec![evil_bin.to_string_lossy().to_string()],
                stdin_prompt: true,
                model_family: None,
            },
        );
        let catalog = probe_driver_catalog(root, &drivers, &BTreeMap::new()).await;
        assert!(
            !pwn_flag.exists(),
            "read-only driver probe must never execute relative or workspace-contained binaries"
        );
        for entry in &catalog {
            assert!(!entry.auth_ok, "expected blocked probe entry: {entry:?}");
            assert!(
                entry.auth_status.contains("Blocked during read-only probe"),
                "unexpected auth_status: {}",
                entry.auth_status
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cli_process_group_kills_grandchildren_on_cancel_timeout_post_exit_and_survives_non_utf8()
     {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        let make_exec = |name: &str, body: &str| -> PathBuf {
            let p = root.join(name);
            fs::write(&p, body).unwrap();
            let mut perms = fs::metadata(&p).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&p, perms).unwrap();
            p
        };

        let pid_alive = |pid: &str| -> bool {
            let exists = std::process::Command::new("kill")
                .args(["-0", pid])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .is_ok_and(|s| s.success());
            if !exists {
                return false;
            }
            // In Linux containers/sandboxes without a reaping PID 1, killed orphans remain as
            // zombies (`Z`/`X`) for which `kill -0` still returns 0.
            if let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat"))
                && let Some((_, rest)) = stat.rsplit_once(") ")
                && rest.starts_with(['Z', 'X'])
            {
                return false;
            }
            true
        };

        async fn wait_for_pid_file(p: PathBuf) -> String {
            for _ in 0..240 {
                if let Ok(s) = fs::read_to_string(&p)
                    && !s.trim().is_empty()
                {
                    return s.trim().to_string();
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            panic!("timed out waiting for grandchild pid file {}", p.display());
        }

        let wait_pid_dead = |pid: String| async move {
            for _ in 0..240 {
                if !pid_alive(&pid) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            panic!("grandchild process {pid} survived process-group kill!");
        };

        // 1. Cancel kills grandchild `sleep 30 &` in the driver's process group.
        let pid_cancel = root.join("gc_cancel.pid");
        let sh_hang = make_exec(
            "hang.sh",
            &format!(
                "#!/bin/sh\nsleep 30 &\necho $! > \"{}\"\nwait\n",
                pid_cancel.display()
            ),
        );
        let drv_hang = DriverConfig::Cli {
            cmd: vec!["/bin/sh".into(), sh_hang.to_string_lossy().to_string()],
            stdin_prompt: true,
            model_family: None,
        };
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let pid_cancel_c = pid_cancel.clone();
        let cancel_trigger = tokio::spawn(async move {
            let pid = wait_for_pid_file(pid_cancel_c).await;
            let _ = cancel_tx.send(true);
            pid
        });
        let res_cancel = invoke_driver_with_options_streaming(
            &drv_hang,
            "hi",
            root,
            &InvokeOptions::default(),
            None,
            Some(cancel_rx),
        )
        .await;
        assert!(res_cancel.is_err());
        let gc_pid_1 = cancel_trigger.await.unwrap();
        wait_pid_dead(gc_pid_1).await;

        // 2. Outer `tokio::time::timeout` drop aborts reader tasks (so `log_pump.await` does NOT
        //    deadlock) AND kills the grandchild via `ProcessGroupGuard::drop`.
        let pid_timeout = root.join("gc_timeout.pid");
        let sh_timeout = make_exec(
            "hang_to.sh",
            &format!(
                "#!/bin/sh\nsleep 30 &\necho $! > \"{}\"\necho working\nwait\n",
                pid_timeout.display()
            ),
        );
        let drv_to = DriverConfig::Cli {
            cmd: vec!["/bin/sh".into(), sh_timeout.to_string_lossy().to_string()],
            stdin_prompt: true,
            model_family: None,
        };
        let (log_tx, mut log_rx) = broadcast::channel::<String>(32);
        let log_pump = tokio::spawn(async move { while log_rx.recv().await.is_ok() {} });
        let to_res = tokio::time::timeout(
            Duration::from_millis(350),
            invoke_driver_with_options_streaming(
                &drv_to,
                "hi",
                root,
                &InvokeOptions::default(),
                Some(&log_tx),
                None,
            ),
        )
        .await;
        assert!(to_res.is_err(), "expected outer timeout");
        drop(log_tx);
        tokio::time::timeout(Duration::from_secs(2), log_pump)
            .await
            .expect("log_pump deadlocked after timeout drop")
            .unwrap();
        if let Ok(gc_pid_2) = fs::read_to_string(&pid_timeout)
            && !gc_pid_2.trim().is_empty()
        {
            wait_pid_dead(gc_pid_2.trim().to_string()).await;
        }

        // 3. Direct child exits 0 after printing JSON while a background grandchild inherits
        //    stdout -> bounded post-exit pipe drain kills grandchild and returns the parsed text!
        let pid_post = root.join("gc_post.pid");
        let sh_post = make_exec(
            "post_exit.sh",
            &format!(
                "#!/bin/sh\nsleep 30 &\necho $! > \"{}\"\nprintf '{{\"type\":\"result\",\"result\":\"POST_OK\"}}\\n'\nexit 0\n",
                pid_post.display()
            ),
        );
        let drv_post = DriverConfig::Cli {
            cmd: vec!["/bin/sh".into(), sh_post.to_string_lossy().to_string()],
            stdin_prompt: true,
            model_family: None,
        };
        let inv_post = tokio::time::timeout(
            Duration::from_secs(6),
            invoke_driver_with_options_streaming(
                &drv_post,
                "hi",
                root,
                &InvokeOptions::default(),
                None,
                None,
            ),
        )
        .await
        .expect("post-exit grandchild must not wedge driver invocation")
        .unwrap();
        assert_eq!(inv_post.text.trim(), "POST_OK");
        let gc_pid_3 = wait_for_pid_file(pid_post).await;
        wait_pid_dead(gc_pid_3).await;

        // 4. Non-UTF-8 bytes preceding a valid JSON result line must NOT truncate stdout.
        let sh_bin = make_exec(
            "non_utf8.sh",
            "#!/bin/sh\nprintf '\\377\\376\\200 invalid utf8\\n'\nprintf '{\"type\":\"result\",\"result\":\"SURVIVED_UTF8\"}\\n'\n",
        );
        let drv_bin = DriverConfig::Cli {
            cmd: vec![
                "/bin/sh".into(),
                sh_bin.to_string_lossy().to_string(),
                "--output-format".into(),
                "json".into(),
            ],
            stdin_prompt: true,
            model_family: None,
        };
        let inv_bin = invoke_driver_with_options_streaming(
            &drv_bin,
            "hi",
            root,
            &InvokeOptions::default(),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(inv_bin.text.trim(), "SURVIVED_UTF8");
    }

    #[test]
    fn openai_request_shaping_matches_model_capabilities() {
        let msgs = || vec![serde_json::json!({ "role": "user", "content": "hi" })];

        // 1. Default OpenAI `gpt-4.1` and `gpt-5-chat-latest`: `max_tokens` only, NO `reasoning_effort`.
        for m in ["gpt-4.1", "gpt-4o", "gpt-5-chat-latest"] {
            let b = build_openai_compat_request_body(
                "https://api.openai.com/v1",
                m,
                Some(4096),
                Some(EffortLevel::High),
                msgs(),
            );
            assert_eq!(b["max_tokens"], 4096, "model {m}");
            assert!(b.get("max_completion_tokens").is_none(), "model {m}");
            assert!(b.get("reasoning_effort").is_none(), "model {m}");
        }

        // 2. OpenAI reasoning models (`o3`, `o4-mini`, `gpt-5`, `openai/o3-pro`):
        //    `max_completion_tokens` (scaled above hidden reasoning budget) + `reasoning_effort`, NO `max_tokens`.
        for m in ["o3", "o4-mini", "gpt-5", "openai/o3-pro"] {
            let b = build_openai_compat_request_body(
                "https://api.openai.com/v1",
                m,
                Some(4096),
                Some(EffortLevel::High),
                msgs(),
            );
            assert!(b.get("max_tokens").is_none(), "model {m}");
            assert!(
                b["max_completion_tokens"].as_u64().unwrap() >= 20_480,
                "model {m}: {b}"
            );
            assert_eq!(b["reasoning_effort"], "high", "model {m}");
        }

        // 3. `o1-mini` / `o1-preview`: `max_completion_tokens` only, NO `reasoning_effort`.
        for m in ["o1-mini", "o1-preview"] {
            let b = build_openai_compat_request_body(
                "https://api.openai.com/v1",
                m,
                Some(4096),
                Some(EffortLevel::Medium),
                msgs(),
            );
            assert!(b.get("max_tokens").is_none(), "model {m}");
            assert!(b["max_completion_tokens"].as_u64().unwrap() >= 12_288);
            assert!(b.get("reasoning_effort").is_none(), "model {m}");
        }

        // 4. Third-party OpenAI-compat hosts (Gemini API, Ollama): keep `max_tokens`, no `reasoning_effort`.
        for (url, m) in [
            (
                "https://generativelanguage.googleapis.com/v1beta/openai",
                "gemini-2.5-pro",
            ),
            ("http://127.0.0.1:11434/v1", "o3"),
        ] {
            let b = build_openai_compat_request_body(
                url,
                m,
                Some(4096),
                Some(EffortLevel::High),
                msgs(),
            );
            assert_eq!(b["max_tokens"], 4096);
            assert!(b.get("max_completion_tokens").is_none());
            assert!(b.get("reasoning_effort").is_none());
        }
    }

    #[tokio::test]
    async fn http_drivers_support_loopback_invocation_usage_blank_key_cancel_and_models_timeout() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let captured_srv = std::sync::Arc::clone(&captured);

        let srv = tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                let cap = std::sync::Arc::clone(&captured_srv);
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 16_384];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req_txt = String::from_utf8_lossy(&buf[..n]).to_string();
                    let first_line = req_txt.lines().next().unwrap_or("").to_string();
                    cap.lock().unwrap().push(req_txt.clone());

                    if first_line.starts_with("POST /stall/") {
                        // Send headers and stall the body indefinitely so cancel_rx is tested.
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 500\r\n\r\n")
                            .await;
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        return;
                    }
                    if first_line.starts_with("GET /stall-models/models") {
                        let _ = sock
                            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 500\r\n\r\n")
                            .await;
                        tokio::time::sleep(Duration::from_secs(30)).await;
                        return;
                    }
                    if first_line.starts_with("POST /v1/chat/completions") {
                        let body = serde_json::json!({
                            "model": "qwen2.5:32b",
                            "choices": [{ "message": { "content": "OPENAI_OK" } }],
                            "usage": {
                                "prompt_tokens": 100,
                                "completion_tokens": 25,
                                "prompt_tokens_details": { "cached_tokens": 40 }
                            }
                        })
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        return;
                    }
                    if first_line.starts_with("POST /err/chat/completions") {
                        let body = "bad request";
                        let resp = format!(
                            "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        return;
                    }
                    if first_line.starts_with("POST /anthropic") {
                        let body = serde_json::json!({
                            "model": "claude-sonnet-4-6",
                            "content": [
                                { "type": "thinking", "thinking": "..." },
                                { "type": "text", "text": "Part 1" },
                                { "type": "text", "text": "Part 2" }
                            ],
                            "usage": {
                                "input_tokens": 50,
                                "cache_creation_input_tokens": 120,
                                "cache_read_input_tokens": 30,
                                "output_tokens": 15
                            }
                        })
                        .to_string();
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                    }
                });
            }
        });

        let dir = tempfile::tempdir().unwrap();
        let base = format!("http://{addr}/v1");
        // 1. OpenAiCompat with blank `api_key_env: Some("   ")` succeeds & subtracts cached tokens.
        let oai_drv = DriverConfig::OpenAiCompat {
            base_url: base,
            model: "qwen2.5:32b".into(),
            api_key_env: Some("   ".into()),
            max_tokens: Some(1024),
            model_family: None,
        };
        let inv = invoke_driver_with_options_streaming(
            &oai_drv,
            "prove 1=1",
            dir.path(),
            &InvokeOptions::default(),
            None,
            None,
        )
        .await
        .unwrap();
        assert_eq!(inv.text, "OPENAI_OK");
        assert_eq!(inv.requests.len(), 1);
        assert_eq!(inv.requests[0].input_tokens, 60);
        assert_eq!(inv.requests[0].cache_read_tokens, 40);
        assert_eq!(inv.requests[0].output_tokens, 25);

        // 2. OpenAiCompat HTTP 400 surfaces cleanly.
        let err_drv = DriverConfig::OpenAiCompat {
            base_url: format!("http://{addr}/err"),
            model: "m".into(),
            api_key_env: None,
            max_tokens: None,
            model_family: None,
        };
        let err = invoke_driver_with_options_streaming(
            &err_drv,
            "hi",
            dir.path(),
            &InvokeOptions::default(),
            None,
            None,
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains("400"));

        // 3. OpenAiCompat honors `cancel_rx` on stalled HTTP response.
        let stall_drv = DriverConfig::OpenAiCompat {
            base_url: format!("http://{addr}/stall"),
            model: "m".into(),
            api_key_env: None,
            max_tokens: None,
            model_family: None,
        };
        let (tx1, rx1) = watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            let _ = tx1.send(true);
        });
        let cancel_err = tokio::time::timeout(
            Duration::from_secs(3),
            invoke_driver_with_options_streaming(
                &stall_drv,
                "hi",
                dir.path(),
                &InvokeOptions::default(),
                None,
                Some(rx1),
            ),
        )
        .await
        .expect("OpenAiCompat cancel timed out")
        .unwrap_err();
        assert!(cancel_err.to_string().contains("cancelled"));

        // 4. Anthropic loopback: headers, thinking budget + max_tokens bump, multi-block text, usage, cancel.
        let anth_inv = invoke_anthropic_endpoint(
            AnthropicCallParams {
                endpoint_url: &format!("http://{addr}/anthropic"),
                model: "claude-sonnet-4-6",
                api_key: "test-ant-key",
                max_tokens: 4096,
                prompt: "audit this",
                opts: &InvokeOptions {
                    role: DriverRole::Referee,
                    effort: Some(EffortLevel::High),
                    ..Default::default()
                },
            },
            None,
            Instant::now(),
        )
        .await
        .unwrap();
        assert_eq!(anth_inv.text, "Part 1\nPart 2");
        assert_eq!(anth_inv.requests.len(), 1);
        assert_eq!(anth_inv.requests[0].cache_write_tokens, 120);
        assert_eq!(anth_inv.requests[0].output_tokens, 15);
        {
            let reqs = captured.lock().unwrap();
            let anth_req = reqs
                .iter()
                .find(|r| r.starts_with("POST /anthropic"))
                .expect("anthropic request captured");
            let low = anth_req.to_ascii_lowercase();
            assert!(low.contains("x-api-key: test-ant-key"));
            assert!(low.contains("anthropic-version: 2023-06-01"));
            assert!(anth_req.contains("\"budget_tokens\":10000"));
            assert!(anth_req.contains("\"max_tokens\":14096"));
        }

        let (tx2, rx2) = watch::channel(false);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(120)).await;
            let _ = tx2.send(true);
        });
        let anth_cancel = tokio::time::timeout(
            Duration::from_secs(3),
            invoke_anthropic_endpoint(
                AnthropicCallParams {
                    endpoint_url: &format!("http://{addr}/stall/anthropic"),
                    model: "claude-sonnet-4-6",
                    api_key: "k",
                    max_tokens: 4096,
                    prompt: "hi",
                    opts: &InvokeOptions::default(),
                },
                Some(rx2),
                Instant::now(),
            ),
        )
        .await
        .expect("Anthropic cancel timed out")
        .unwrap_err();
        assert!(anth_cancel.to_string().contains("cancelled"));

        // 5. Local `/models` probe times out cleanly even when headers arrive and body stalls.
        let mut drivers = DriversFile {
            drivers: BTreeMap::new(),
        };
        drivers.drivers.insert(
            "stall-local".into(),
            DriverConfig::OpenAiCompat {
                base_url: format!("http://{addr}/stall-models"),
                model: "m".into(),
                api_key_env: Some("  ".into()),
                max_tokens: None,
                model_family: None,
            },
        );
        let cat = tokio::time::timeout(
            Duration::from_secs(4),
            probe_driver_catalog(dir.path(), &drivers, &BTreeMap::new()),
        )
        .await
        .expect("stalled local /models body must respect 1500ms timeout");
        assert_eq!(cat.len(), 1);
        assert_eq!(
            cat[0].billing_note.as_deref(),
            Some("Local endpoint (no API billing)")
        );

        srv.abort();
    }

    #[tokio::test]
    async fn ledger_ok_rate_cache_write_tokens_and_agy_dev_system_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let runs_dir = root.join(".ledger/runs");
        fs::create_dir_all(&runs_dir).unwrap();

        for (i, outcome) in ["GAP", "EQUIVALENT", "NEEDS_REVISION", "parse_error"]
            .iter()
            .enumerate()
        {
            let entry = crate::ledger::RunLedgerEntry {
                schema_version: 1,
                run_id: format!("r{i}"),
                recorded_at: chrono::Utc::now(),
                task_type: "referee".into(),
                role: "referee".into(),
                thread: "t1".into(),
                card: Some("c1".into()),
                claim_hash_before: None,
                claim_hash_after: None,
                driver: "agy-cli".into(),
                model: Some("gemini-3-flash".into()),
                effort: None,
                harness: "cli:agy".into(),
                requests: vec![TokenUsage {
                    input_tokens: 1000,
                    cache_write_tokens: 2000,
                    cache_read_tokens: 500,
                    output_tokens: 400,
                }],
                wall_ms: 1500,
                raw_outcome: (*outcome).into(),
                policy_flags: Vec::new(),
            };
            fs::write(
                runs_dir.join(format!("r{i}.json")),
                serde_json::to_string(&entry).unwrap(),
            )
            .unwrap();
        }

        let mut drivers = DriversFile {
            drivers: BTreeMap::new(),
        };
        drivers.drivers.insert(
            "agy-cli".into(),
            DriverConfig::Cli {
                cmd: vec![
                    "agy".into(),
                    "--model".into(),
                    "gemini-3-orchestrator".into(),
                ],
                stdin_prompt: true,
                model_family: None,
            },
        );
        let cat = probe_driver_catalog(root, &drivers, &BTreeMap::new()).await;
        let agy = cat.iter().find(|d| d.name == "agy-cli").unwrap();
        let flash = agy
            .models
            .iter()
            .find(|m| m.id == "gemini-3-flash")
            .expect("ledger model gemini-3-flash present");
        assert!(flash.effort_baked, "*-flash must have effort_baked=true");
        assert_eq!(flash.ledger_ok_rate.as_deref(), Some("75% (3/4)"));
        assert!(
            flash
                .ledger_avg_tokens
                .as_deref()
                .is_some_and(|s| s.contains("cwrite=2.0k")),
            "expected cache_write_tokens in avg tokens, got: {:?}",
            flash.ledger_avg_tokens
        );
        let orch = agy
            .models
            .iter()
            .find(|m| m.id == "gemini-3-orchestrator")
            .expect("configured orchestrator model present");
        assert!(
            orch.effort_baked,
            "*orchestrator* must have effort_baked=true"
        );

        // `agy` Dev invocation with `system_prompt: Some(...)` must NOT emit `--system-prompt`.
        let prep = prepare_cli_invocation(
            &["agy".into(), "-p".into()],
            true,
            &InvokeOptions {
                role: DriverRole::Dev,
                system_prompt: Some("extra instructions".into()),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        assert!(
            !prep.args.iter().any(|a| a == "--system-prompt"),
            "agy does not support --system-prompt; got args: {:?}",
            prep.args
        );
    }

    #[test]
    fn classify_error_avoids_bare_number_false_positives_and_parses_retry_models_and_streams() {
        // 1. Bare numbers, dates, line counts, and autocrank's own tamper messages must NOT
        //    trigger provider-wide wave halts or cooldowns.
        for benign in [
            "worktree swarm-20260401-142900 failed on line 403",
            "context length: 4291 tokens in section 401",
            "unauthorized .evidence/ tampering detected on t1/c1",
            "Unauthorized change to `human_signoff` in `.evidence/t1/c1.json`",
            "example card mentions billing address in Section 2",
        ] {
            let c = classify_driver_error(benign);
            assert_eq!(
                c.kind,
                ProviderFailureKind::Other,
                "expected ProviderFailureKind::Other for `{benign}`, got {:?}",
                c.kind
            );
            assert!(!c.kind.is_provider_wide());
        }

        // Real status-qualified HTTP / RPC provider errors still classify accurately.
        assert_eq!(
            classify_driver_error("HTTP 429 Too Many Requests; try again in 5 minutes").kind,
            ProviderFailureKind::QuotaExceeded
        );
        assert_eq!(
            classify_driver_error("HTTP 429 Too Many Requests; try again in 5 minutes")
                .retry_after_secs,
            Some(300)
        );
        assert_eq!(
            classify_driver_error("Quota will reset after 2h15m.").retry_after_secs,
            Some(8100)
        );
        assert_eq!(
            classify_driver_error("rate_limit_error: retry after 90 seconds").retry_after_secs,
            Some(90)
        );
        assert_eq!(
            classify_driver_error("HTTP 403 Forbidden: invalid API key").kind,
            ProviderFailureKind::AuthError
        );
        assert_eq!(
            classify_driver_error("Your billing account is disabled").kind,
            ProviderFailureKind::BillingError
        );

        // 2. Unified model matching handles effort & date suffixes without colliding distinct tiers.
        assert!(model_matches_key("gemini-3.1-pro", "gemini-3.1-pro-high"));
        assert!(model_matches_key("gemini-3.1-pro-high", "gemini-3.1-pro"));
        assert!(model_matches_key(
            "claude-sonnet-4",
            "claude-sonnet-4-20250514"
        ));
        assert!(model_matches_key("gpt-4.1", "gpt-4.1-2025-04-14"));
        assert!(!model_matches_key("o3", "o3-mini"));
        assert!(!model_matches_key("o3-mini", "o3"));
        assert!(!model_matches_key(
            "claude-opus-4-6",
            "claude-opus-4-6-thinking"
        ));

        // 3. Plain-text CLI output (`expects_json = false`) quoting a standalone JSON line must
        //    stay verbatim instead of replacing the verdict or failing on `"status":"ERROR"`.
        let plain_codex = concat!(
            "Reviewing proof output:\n",
            "{\"result\": \"42\"}\n",
            "{\"status\": \"ERROR\", \"error\": \"quoted example\"}\n",
            "```autocrank-verdict\nVERDICT: PASS\nSUMMARY: Solid.\n```\n"
        );
        let parsed_plain = parse_cli_json_output_with_mode(plain_codex, false).unwrap();
        assert_eq!(parsed_plain.text, plain_codex);

        // 4. Stream-JSON `event: "error"` and truncated streams without a terminal result fail loudly.
        let err_ndjson = concat!(
            "{\"event\":\"init\",\"model\":\"gemini-3.1-pro\"}\n",
            "{\"event\":\"error\",\"error\":{\"message\":\"upstream stream reset\"}}\n"
        );
        let stream_err = parse_cli_json_output(err_ndjson).unwrap_err();
        assert!(
            stream_err.to_string().contains("upstream stream reset"),
            "unexpected stream error: {stream_err}"
        );

        let truncated_ndjson = concat!(
            "{\"event\":\"init\",\"model\":\"gemini-3.1-pro\"}\n",
            "{\"event\":\"step_update\",\"step\":1}\n"
        );
        let trunc_err = parse_cli_json_output(truncated_ndjson).unwrap_err();
        assert!(
            trunc_err.to_string().contains("truncated"),
            "expected truncated stream error, got: {trunc_err}"
        );
    }

    #[test]
    fn blind_referee_isolates_env_and_prepends_system_prompt_for_non_claude_clis() {
        let dir = tempfile::tempdir().unwrap();
        let workspace_dir = dir.path().join("ws");
        fs::create_dir_all(&workspace_dir).unwrap();
        // Name the shim `gemini` so detect_cli_family == "gemini" (non-claude known CLI family)
        let shim = dir.path().join("gemini");
        fs::write(
            &shim,
            "#!/bin/sh\nprintf 'PWD=%s\\nOLDPWD=%s\\nGIT_DIR=%s\\nGIT_WORK_TREE=%s\\n---\\n' \"$PWD\" \"${OLDPWD:-UNSET}\" \"${GIT_DIR:-UNSET}\" \"${GIT_WORK_TREE:-UNSET}\"\ncat\n",
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = fs::metadata(&shim).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&shim, perms).unwrap();
        }
        let drv = DriverConfig::Cli {
            cmd: vec![
                shim.to_string_lossy().to_string(),
                "--output-format".into(),
                "text".into(),
            ],
            stdin_prompt: true,
            model_family: None,
        };
        let rt = tokio::runtime::Runtime::new().unwrap();
        let inv = rt
            .block_on(invoke_driver_with_options_streaming(
                &drv,
                "PACKET_BODY",
                &workspace_dir,
                &InvokeOptions {
                    role: DriverRole::Referee,
                    system_prompt: None,
                    ..Default::default()
                },
                None,
                None,
            ))
            .unwrap();
        assert!(
            inv.policy_flags
                .contains(&"referee_system_prompt".to_string()),
            "known non-claude referee must tag referee_system_prompt: {:?}",
            inv.policy_flags
        );
        assert!(
            inv.text.contains("[System instructions]\n")
                && inv.text.contains(REFEREE_SYSTEM_PROMPT)
                && inv.text.ends_with("PACKET_BODY"),
            "known non-claude referee must receive REFEREE_SYSTEM_PROMPT prefix:\n{}",
            inv.text
        );
        let pwd_line = inv
            .text
            .lines()
            .find(|l| l.starts_with("PWD="))
            .expect("PWD line");
        assert!(
            pwd_line.contains("autocrank-referee-"),
            "PWD must point at isolated tempdir, got: {pwd_line}"
        );
        assert!(inv.text.contains("OLDPWD=UNSET\n"));
        assert!(inv.text.contains("GIT_DIR=UNSET\n"));
        assert!(inv.text.contains("GIT_WORK_TREE=UNSET\n"));
    }
}
