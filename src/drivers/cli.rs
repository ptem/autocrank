use super::{
    COOK_WORKER_ENV, DriverConfig, DriverInvocation, DriverRole, InvokeOptions, TokenUsage,
    child_path_with_current_exe, effective_system_prompt,
};
use crate::model::*;
use crate::subprocess::{
    POST_EXIT_PIPE_GRACE, ProcessGroupGuard, configure_process_group, wait_for_cancel,
};
use anyhow::{Context, Result, anyhow, bail};
use std::collections::HashSet;
use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::{broadcast, watch};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedCli {
    pub bin: String,
    pub args: Vec<String>,
    pub env_overrides: Vec<(String, String)>,
    pub env_removals: Vec<String>,
    pub harness: String,
    pub warnings: Vec<String>,
    pub policy_flags: Vec<String>,
    pub stdin_prompt: bool,
    pub stdin_stream_json: bool,
    pub expects_json: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CliFamily {
    Claude,
    Codex,
    Gemini,
    Agy,
    Custom,
}

impl CliFamily {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
            Self::Agy => "agy",
            Self::Custom => "custom",
        }
    }
}

impl std::fmt::Display for CliFamily {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

pub fn detect_cli_family(bin: &str) -> CliFamily {
    let base = Path::new(bin)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(bin)
        .to_ascii_lowercase();
    let stem = base.strip_suffix(".exe").unwrap_or(&base);
    match stem {
        "claude" => CliFamily::Claude,
        "codex" => CliFamily::Codex,
        "gemini" => CliFamily::Gemini,
        "agy" => CliFamily::Agy,
        _ => CliFamily::Custom,
    }
}

fn has_cli_flag(args: &[String], flag: &str) -> bool {
    let eq_prefix = format!("{flag}=");
    args.iter().any(|a| a == flag || a.starts_with(&eq_prefix))
}

/// Remove any occurrences of specified CLI flags (with optional separate value token when
/// `takes_value` is true) so `DriverRole::Referee` lockdown cannot be silently bypassed by
/// permissive flags in a user's `drivers.toml` (e.g. `--yolo`, `--dangerously-skip-permissions`,
/// `--settings`).
fn strip_cli_flags(args: &mut Vec<String>, specs: &[(&str, bool)]) -> bool {
    let mut removed = false;
    let mut out = Vec::with_capacity(args.len());
    let mut i = 0usize;
    while i < args.len() {
        let tok = &args[i];
        let mut matched_skip = None;
        for &(flag, takes_value) in specs {
            if tok == flag {
                matched_skip = Some(if takes_value && i + 1 < args.len() {
                    2
                } else {
                    1
                });
                break;
            }
            if takes_value
                && let Some(rest) = tok.strip_prefix(flag)
                && rest.starts_with('=')
            {
                matched_skip = Some(1);
                break;
            }
        }
        if let Some(skip) = matched_skip {
            removed = true;
            i += skip;
        } else {
            out.push(tok.clone());
            i += 1;
        }
    }
    if removed {
        *args = out;
    }
    removed
}

fn cli_flag_raw_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let eq_prefix = format!("{flag}=");
    for (i, a) in args.iter().enumerate() {
        if let Some(rest) = a.strip_prefix(&eq_prefix) {
            return Some(rest.trim());
        } else if a == flag
            && let Some(next) = args.get(i + 1)
        {
            return Some(next.trim());
        }
    }
    None
}

pub(super) fn cli_flag_value<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    cli_flag_raw_value(args, flag).filter(|s| !s.is_empty())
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

/// Returns a concise description of the non-interactive permission mode `autocrank` will activate
/// for `cfg` in `DriverRole::Dev` mode, or `None` when the driver does not receive auto-injected
/// unattended permissions (generic/custom scripts or CLIs where the user already pinned explicit
/// permission flags in `drivers.toml`).
pub fn dev_driver_unattended_flag_description(cfg: &DriverConfig) -> Option<&'static str> {
    let DriverConfig::Cli { cmd, .. } = cfg else {
        return Some("native HTTP tool worker (scoped card edits + sandboxed checks)");
    };
    let (bin, base_args) = cmd.split_first()?;
    let args: Vec<String> = base_args.to_vec();
    match detect_cli_family(bin) {
        CliFamily::Claude => {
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
        CliFamily::Agy => {
            if has_cli_flag(&args, "--dangerously-skip-permissions")
                || has_cli_flag(&args, "--mode")
            {
                None
            } else {
                Some("agy --dangerously-skip-permissions")
            }
        }
        CliFamily::Codex => {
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
        CliFamily::Gemini => {
            if has_cli_flag(&args, "--approval-mode")
                || has_cli_flag(&args, "--yolo")
                || has_cli_flag(&args, "-y")
            {
                None
            } else {
                Some("gemini --approval-mode yolo")
            }
        }
        CliFamily::Custom => None,
    }
}

fn apply_gemini_cli_policy(draft: &mut CliInvocationDraft, opts: &InvokeOptions) {
    if let Some(ref m) = opts.model
        && !m.trim().is_empty()
        && !has_cli_flag(&draft.args, "-m")
        && !has_cli_flag(&draft.args, "--model")
    {
        draft.args.push("-m".into());
        draft.args.push(m.trim().to_string());
    }
    if opts.role == DriverRole::Referee {
        if strip_cli_flags(
            &mut draft.args,
            &[("--yolo", false), ("-y", false), ("--approval-mode", true)],
        ) {
            draft.policy_flags.push("referee_lockdown_enforced".into());
        }
        if !has_cli_flag(&draft.args, "--output-format") {
            draft.args.push("--output-format".into());
            draft.args.push("json".into());
            draft.policy_flags.push("json_output".into());
        }
        draft.args.push("--approval-mode".into());
        draft.args.push("plan".into());
        draft.policy_flags.push("approval_mode_plan".into());
        draft
            .policy_flags
            .push("read_tools_not_fully_disabled".into());
        draft.warnings.push(
            "gemini-cli blind referee runs in an isolated tempdir with workspace env scrubbed, but `--approval-mode plan` cannot fully disable read tools; prefer `claude` or `agy` for strict blind referee isolation.".into(),
        );
    } else if opts.role == DriverRole::Dev
        && !has_cli_flag(&draft.args, "--approval-mode")
        && !has_cli_flag(&draft.args, "--yolo")
        && !has_cli_flag(&draft.args, "-y")
    {
        draft.args.push("--approval-mode".into());
        draft.args.push("yolo".into());
        draft.policy_flags.push("approval_mode_yolo".into());
    }
}

/// Build the exact CLI argv, environment overrides, warnings, and policy flags for a driver call.
/// Keeps Claude Code referees locked down (zero tools, strict MCP, no setting sources, short
/// system prompt, JSON output, `DISABLE_PROMPT_CACHING=1`) while keeping dev/fixer sessions
/// tool-enabled and prompt-cached. Never passes `--bare` (which breaks Pro/Max OAuth subscriptions).
struct CliInvocationDraft {
    args: Vec<String>,
    env_overrides: Vec<(String, String)>,
    env_removals: Vec<String>,
    warnings: Vec<String>,
    policy_flags: Vec<String>,
    stdin_stream_json: bool,
}

fn apply_claude_cli_policy(
    draft: &mut CliInvocationDraft,
    opts: &InvokeOptions,
    anthropic_api_key_set: bool,
) {
    if anthropic_api_key_set {
        if opts.allow_api_billing {
            draft.warnings.push(
                "ANTHROPIC_API_KEY is exported in this shell — `claude` will bill your Anthropic API key instead of your Claude Pro/Max subscription. Unset ANTHROPIC_API_KEY to use subscription OAuth.".into(),
            );
            draft.policy_flags.push("anthropic_api_key_env_set".into());
        } else {
            draft.policy_flags.push("strip_anthropic_api_key".into());
        }
    }
    match opts.role {
        DriverRole::Referee => {
            if strip_cli_flags(
                &mut draft.args,
                &[
                    ("--dangerously-skip-permissions", false),
                    ("--permission-mode", true),
                    ("--allowedTools", true),
                    ("--allowed-tools", true),
                    ("--tools", true),
                    ("--setting-sources", true),
                ],
            ) {
                draft.policy_flags.push("referee_lockdown_enforced".into());
            }
            if !has_cli_flag(&draft.args, "-p") && !has_cli_flag(&draft.args, "--print") {
                draft.args.push("-p".into());
            }
            draft.args.push("--tools".into());
            draft.args.push(String::new());
            draft.policy_flags.push("tools_disabled".into());
            if !has_cli_flag(&draft.args, "--strict-mcp-config") {
                draft.args.push("--strict-mcp-config".into());
                draft.policy_flags.push("strict_mcp".into());
            }
            if !has_cli_flag(&draft.args, "--disable-slash-commands") {
                draft.args.push("--disable-slash-commands".into());
                draft.policy_flags.push("slash_commands_disabled".into());
            }
            draft.args.push("--setting-sources".into());
            draft.args.push(String::new());
            draft.policy_flags.push("setting_sources_empty".into());
            if !has_cli_flag(&draft.args, "--system-prompt")
                && let Some(sp) = effective_system_prompt(opts)
            {
                draft.args.push("--system-prompt".into());
                draft.args.push(sp.into());
                if opts
                    .system_prompt
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    draft.policy_flags.push("custom_system_prompt".into());
                }
            }
            if !has_cli_flag(&draft.args, "--output-format") {
                draft.args.push("--output-format".into());
                draft.args.push("stream-json".into());
                if !has_cli_flag(&draft.args, "--verbose") {
                    draft.args.push("--verbose".into());
                }
            }
            if opts.no_session_persistence && !has_cli_flag(&draft.args, "--no-session-persistence")
            {
                draft.args.push("--no-session-persistence".into());
                draft.policy_flags.push("no_session_persistence".into());
            }
            if !opts.allow_prompt_caching {
                draft
                    .env_overrides
                    .push(("DISABLE_PROMPT_CACHING".into(), "1".into()));
                draft.policy_flags.push("disable_prompt_caching".into());
            }
            draft.policy_flags.push("locked_down_referee".into());
        }
        DriverRole::Dev => {
            if !has_cli_flag(&draft.args, "-p") && !has_cli_flag(&draft.args, "--print") {
                draft.args.push("-p".into());
            }
            if !has_cli_flag(&draft.args, "--setting-sources") {
                draft.args.push("--setting-sources".into());
                draft.args.push("user".into());
                draft.policy_flags.push("setting_sources_user".into());
            }
            if !has_cli_flag(&draft.args, "--strict-mcp-config") {
                draft.args.push("--strict-mcp-config".into());
                draft.policy_flags.push("strict_mcp".into());
            }
            if !has_cli_flag(&draft.args, "--dangerously-skip-permissions")
                && !has_cli_flag(&draft.args, "--permission-mode")
                && !has_cli_flag(&draft.args, "--allowedTools")
                && !has_cli_flag(&draft.args, "--allowed-tools")
            {
                draft.args.push("--dangerously-skip-permissions".into());
                draft
                    .policy_flags
                    .push("dangerously_skip_permissions".into());
            }
            if !has_cli_flag(&draft.args, "--output-format") {
                draft.args.push("--output-format".into());
                draft.args.push("stream-json".into());
                if !has_cli_flag(&draft.args, "--verbose") {
                    draft.args.push("--verbose".into());
                }
            }
        }
        DriverRole::Other => {}
    }
    if let Some(ref m) = opts.model
        && !m.trim().is_empty()
        && !has_cli_flag(&draft.args, "--model")
    {
        draft.args.push("--model".into());
        draft.args.push(m.trim().to_string());
    }
    if let Some(e) = opts.effort
        && !has_cli_flag(&draft.args, "--effort")
    {
        draft.args.push("--effort".into());
        draft.args.push(e.as_str().into());
    }
}

fn apply_codex_cli_policy(draft: &mut CliInvocationDraft, opts: &InvokeOptions) {
    if opts.role == DriverRole::Referee {
        if strip_cli_flags(
            &mut draft.args,
            &[
                ("--full-auto", false),
                ("--dangerously-bypass-approvals-and-sandbox", false),
                ("--sandbox", true),
                ("-s", true),
            ],
        ) {
            draft.policy_flags.push("referee_lockdown_enforced".into());
        }
        insert_before_trailing_dash(&mut draft.args, &["--sandbox".into(), "read-only".into()]);
        draft.policy_flags.push("sandbox_read_only".into());
        if !has_cli_flag(&draft.args, "--skip-git-repo-check") {
            insert_before_trailing_dash(&mut draft.args, &["--skip-git-repo-check".into()]);
            draft.policy_flags.push("skip_git_repo_check".into());
        }
        if !has_cli_flag(&draft.args, "--json") {
            insert_before_trailing_dash(&mut draft.args, &["--json".into()]);
            draft.policy_flags.push("json_output".into());
        }
        draft
            .policy_flags
            .push("read_tools_not_fully_disabled".into());
        draft.warnings.push(
            "codex-cli blind referee runs in an isolated tempdir with workspace env scrubbed, but `--sandbox read-only` still allows reading host paths if guessed; prefer `claude` or `agy` for strict blind referee isolation.".into(),
        );
    } else if opts.role == DriverRole::Dev
        && !has_cli_flag(&draft.args, "--sandbox")
        && !has_cli_flag(&draft.args, "-s")
        && !has_cli_flag(&draft.args, "--full-auto")
        && !has_cli_flag(&draft.args, "--dangerously-bypass-approvals-and-sandbox")
    {
        insert_before_trailing_dash(
            &mut draft.args,
            &["--sandbox".into(), "workspace-write".into()],
        );
        draft.policy_flags.push("sandbox_workspace_write".into());
    }
    if let Some(ref m) = opts.model
        && !m.trim().is_empty()
        && !has_cli_flag(&draft.args, "-m")
        && !has_cli_flag(&draft.args, "--model")
    {
        insert_before_trailing_dash(&mut draft.args, &["-m".into(), m.trim().to_string()]);
    }
    if let Some(e) = opts.effort
        && !draft
            .args
            .iter()
            .any(|a| a.contains("model_reasoning_effort"))
    {
        let val = match e {
            EffortLevel::Low => "low",
            EffortLevel::Medium => "medium",
            EffortLevel::High | EffortLevel::Max => "high",
        };
        insert_before_trailing_dash(
            &mut draft.args,
            &["-c".into(), format!("model_reasoning_effort=\"{val}\"")],
        );
    }
}

/// Session-only `agy --settings` JSON injected for `DriverRole::Referee` to lock down tool access
/// without mutating `~/.gemini/antigravity-cli/settings.json`.
///
/// Forces default `agentMode` (overriding `"auto"`), `toolPermission: "strict"`, disables
/// non-workspace access, and denies all file, command, URL, and MCP permission namespaces
/// (`Deny > Ask > Allow`, so these win even when the user's global `settings.json` has `allow`
/// rules). Because explicit `deny` rules return a clean `TOOL_ERROR` instead of aborting headless
/// turns with an empty response, a referee that forgets the no-tool prompt recovers and emits its
/// verdict block.
pub const AGY_REFEREE_LOCKDOWN_SETTINGS: &str = r#"{"agentMode":"","toolPermission":"strict","allowNonWorkspaceAccess":false,"permissions":{"allow":[],"ask":[],"deny":["read_file(*)","write_file(*)","command(*)","read_url(*)","execute_url(*)","mcp(*)","send_message(*)","schedule(*)","manage_task(*)","update_steps(*)","search_web(*)","invoke_subagent(*)","define_subagent(*)","manage_subagents(*)"]}}"#;

fn apply_agy_cli_policy(draft: &mut CliInvocationDraft, stdin_prompt: bool, opts: &InvokeOptions) {
    // Backward compatibility: older drivers.toml configs used `["agy", "-p"]` with
    // `stdin_prompt = true`, but `agy -p` requires a prompt argument. Strip a bare
    // trailing `-p`/`--print`/`--prompt` and switch to documented NDJSON stdin mode.
    if stdin_prompt
        && draft
            .args
            .last()
            .is_some_and(|a| matches!(a.as_str(), "-p" | "--print" | "--prompt"))
    {
        draft.args.pop();
    }
    if stdin_prompt {
        if !has_cli_flag(&draft.args, "--input-format") {
            draft.args.push("--input-format".into());
            draft.args.push("stream-json".into());
        }
        if !has_cli_flag(&draft.args, "--output-format") {
            draft.args.push("--output-format".into());
            draft.args.push("stream-json".into());
        }
        if draft
            .args
            .windows(2)
            .any(|w| w[0] == "--input-format" && w[1] == "stream-json")
            || draft.args.iter().any(|a| a == "--input-format=stream-json")
        {
            draft.stdin_stream_json = true;
            draft.policy_flags.push("stream_json_io".into());
        }
    }
    match opts.role {
        DriverRole::Referee => {
            if strip_cli_flags(
                &mut draft.args,
                &[
                    ("--yolo", false),
                    ("--dangerously-skip-permissions", false),
                    ("--mode", true),
                    ("--settings", true),
                ],
            ) {
                draft.policy_flags.push("referee_lockdown_enforced".into());
            }
            if !has_cli_flag(&draft.args, "--disable-slash-commands") {
                draft.args.push("--disable-slash-commands".into());
                draft.policy_flags.push("slash_commands_disabled".into());
            }
            if !has_cli_flag(&draft.args, "--sandbox") {
                draft.args.push("--sandbox".into());
                draft.policy_flags.push("sandbox_enabled".into());
            }
            draft.args.push("--settings".into());
            draft.args.push(AGY_REFEREE_LOCKDOWN_SETTINGS.into());
            draft.policy_flags.push("strict_tool_deny".into());
        }
        DriverRole::Dev => {
            if !has_cli_flag(&draft.args, "--dangerously-skip-permissions")
                && !has_cli_flag(&draft.args, "--mode")
            {
                draft.args.push("--dangerously-skip-permissions".into());
                draft
                    .policy_flags
                    .push("dangerously_skip_permissions".into());
            }
        }
        DriverRole::Other => {}
    }
    if let Some(ref m) = opts.model
        && !m.trim().is_empty()
        && !has_cli_flag(&draft.args, "--model")
    {
        draft.args.push("--model".into());
        draft.args.push(m.trim().to_string());
    }
    let effective_model = cli_flag_value(&draft.args, "--model");
    if let Some(e) = opts.effort
        && !has_cli_flag(&draft.args, "--effort")
        && !effective_model.is_some_and(agy_model_disallows_effort_flag)
    {
        draft.args.push("--effort".into());
        draft.args.push(e.as_str().into());
    }
}

/// Parse `~/.gemini/antigravity-cli/settings.json` for a non-empty BYOK `modelProvider` override
/// (e.g. `"gemini"`), which routes `agy` requests to metered API billing instead of account quota.
pub fn parse_agy_settings_byok_provider(raw: &str, path_label: &str) -> Result<Option<String>> {
    let val: serde_json::Value = serde_json::from_str(raw)
        .with_context(|| format!("failed to parse {path_label} as JSON"))?;
    Ok(val
        .get("modelProvider")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string))
}

/// Inspect `$HOME/.gemini/antigravity-cli/settings.json` for a BYOK `modelProvider` override.
/// Returns `Ok(None)` under `#[cfg(test)]` (so unit tests stay isolated from host machine state)
/// or when `HOME` is unset or the settings file does not exist.
pub fn detect_agy_byok_provider() -> Result<Option<(std::path::PathBuf, String)>> {
    if cfg!(test) {
        return Ok(None);
    }
    let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) else {
        return Ok(None);
    };
    let path = std::path::PathBuf::from(home)
        .join(".gemini")
        .join("antigravity-cli")
        .join("settings.json");
    if !path.is_file() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let label = path.display().to_string();
    Ok(parse_agy_settings_byok_provider(&raw, &label)?.map(|p| (path, p)))
}

/// Unified cross-family billing/gateway environment variables stripped from every CLI driver
/// (including custom wrappers) and CLI auth/model probes while runner billing is Quota-only.
pub(crate) const QUOTA_ONLY_SCRUB_ENV_VARS: &[&str] = &[
    "ANTHROPIC_API_KEY",
    "ANTHROPIC_AUTH_TOKEN",
    "ANTHROPIC_BASE_URL",
    "ANTHROPIC_CUSTOM_HEADERS",
    "CLAUDE_CODE_USE_BEDROCK",
    "ANTHROPIC_BEDROCK_BASE_URL",
    "AWS_BEARER_TOKEN_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "ANTHROPIC_VERTEX_BASE_URL",
    "ANTHROPIC_VERTEX_PROJECT_ID",
    "CLOUD_ML_REGION",
    "CLAUDE_CODE_USE_FOUNDRY",
    "ANTHROPIC_FOUNDRY_API_KEY",
    "ANTHROPIC_FOUNDRY_RESOURCE",
    "ANTHROPIC_FOUNDRY_BASE_URL",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
    "OPENAI_BASE_URL",
    "AZURE_OPENAI_API_KEY",
    "AZURE_OPENAI_ENDPOINT",
    "AZURE_OPENAI_API_VERSION",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "GOOGLE_GENAI_USE_VERTEXAI",
    "GOOGLE_APPLICATION_CREDENTIALS",
    "VERTEX_PROJECT",
    "VERTEX_LOCATION",
    "GOOGLE_GEMINI_BASE_URL",
    "GOOGLE_VERTEX_BASE_URL",
];

pub(crate) fn cmd_may_invoke_agy(cmd: &[String]) -> bool {
    cmd.iter().any(|tok| {
        let candidate = if tok.starts_with('-') {
            match tok.split_once('=') {
                Some((_, val)) => val,
                None => return false,
            }
        } else {
            tok.as_str()
        };
        candidate
            .split(|c: char| {
                c.is_whitespace() || matches!(c, ';' | '|' | '&' | '(' | ')' | '\'' | '"' | '`')
            })
            .any(|piece| {
                !piece.is_empty()
                    && !piece.starts_with('-')
                    && detect_cli_family(piece) == CliFamily::Agy
            })
    })
}

fn detect_agy_cli_arg_byok_provider(cmd: &[String]) -> Result<Option<String>> {
    let mut i = 0usize;
    while i < cmd.len() {
        let val_opt = if cmd[i] == "--settings" {
            i += 1;
            cmd.get(i).map(String::as_str)
        } else {
            cmd[i].strip_prefix("--settings=")
        };
        if let Some(raw_val) = val_opt {
            let trimmed = raw_val.trim();
            let raw_json = if trimmed.starts_with('{') {
                trimmed.to_string()
            } else {
                let bytes = crate::fsutil::read_regular_file_bounded(
                    Path::new(trimmed),
                    crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
                )
                .with_context(|| {
                    format!(
                        "refusing unreadable `agy --settings` file `{trimmed}` in Quota-only mode"
                    )
                })?;
                String::from_utf8(bytes).with_context(|| {
                    format!(
                        "refusing non-UTF-8 `agy --settings` file `{trimmed}` in Quota-only mode"
                    )
                })?
            };
            if let Some(provider) =
                parse_agy_settings_byok_provider(&raw_json, "drivers.toml `--settings`")?
            {
                return Ok(Some(provider));
            }
        }
        i += 1;
    }
    Ok(None)
}

/// Fail closed before launching a driver when runner billing is set to Quota-only (`allow_api_billing == false`).
pub fn enforce_driver_billing_policy(driver: &DriverConfig, allow_api_billing: bool) -> Result<()> {
    if allow_api_billing {
        return Ok(());
    }
    if super::is_metered_http_driver(driver) {
        match driver {
            DriverConfig::Anthropic { api_key_env, .. } => {
                bail!(
                    "refusing metered Anthropic API driver (`{api_key_env}`) while API billing guard is set to Subscriptions only. Pass `--allow-api-billing` in an interactive terminal or switch Settings -> Drivers & Sync -> API billing guard to \"Allow API keys\"."
                );
            }
            DriverConfig::OpenAiCompat {
                api_key_env: Some(env_name),
                ..
            } if !env_name.trim().is_empty() => {
                bail!(
                    "refusing metered API driver (`{env_name}`) while API billing guard is set to Subscriptions only. For self-hosted local/LAN servers using a bearer key, set `billing_exempt = true` in machine-local drivers.toml; otherwise pass `--allow-api-billing` or switch Settings -> Drivers & Sync -> API billing guard to \"Allow API keys\"."
                );
            }
            DriverConfig::OpenAiCompat { base_url, .. } => {
                let redacted = super::redact_url_for_display(base_url);
                bail!(
                    "refusing non-loopback or parameterized OpenAI-compatible endpoint (`{redacted}`) while API billing guard is set to Subscriptions only (only keyless clean loopback endpoints stay auto-allowed; set `billing_exempt = true` in machine-local drivers.toml for self-hosted LAN/Tailscale GPUs). Pass `--allow-api-billing` in an interactive terminal or switch Settings -> Drivers & Sync -> API billing guard to \"Allow API keys\"."
                );
            }
            DriverConfig::Cli { .. } => {}
        }
    }
    if let DriverConfig::Cli { cmd, .. } = driver
        && cmd_may_invoke_agy(cmd)
    {
        if let Some(provider) = detect_agy_cli_arg_byok_provider(cmd)? {
            bail!(
                "refusing `agy` because drivers.toml `--settings` sets `\"modelProvider\": \"{provider}\"` (routes requests to BYOK API billing instead of Antigravity account quota). Remove `modelProvider` from `--settings`, pass `--allow-api-billing` in an interactive terminal, or switch Settings -> Drivers & Sync -> API billing guard to \"Allow API keys\"."
            );
        }
        if let Some((path, provider)) = detect_agy_byok_provider()? {
            bail!(
                "refusing `agy` while {} sets `\"modelProvider\": \"{provider}\"` (routes requests to BYOK API billing instead of Antigravity account quota). Remove `modelProvider` from {}, pass `--allow-api-billing` in an interactive terminal, or switch Settings -> Drivers & Sync -> API billing guard to \"Allow API keys\".",
                path.display(),
                path.display()
            );
        }
    }
    Ok(())
}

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
    let mut draft = CliInvocationDraft {
        args: base_args.to_vec(),
        env_overrides: Vec::new(),
        env_removals: Vec::new(),
        warnings: Vec::new(),
        policy_flags: Vec::new(),
        stdin_stream_json: false,
    };

    match family {
        CliFamily::Claude => apply_claude_cli_policy(&mut draft, opts, anthropic_api_key_set),
        CliFamily::Codex => apply_codex_cli_policy(&mut draft, opts),
        CliFamily::Gemini => apply_gemini_cli_policy(&mut draft, opts),
        CliFamily::Agy => apply_agy_cli_policy(&mut draft, stdin_prompt, opts),
        CliFamily::Custom => {}
    }

    if !opts.allow_api_billing {
        for var in QUOTA_ONLY_SCRUB_ENV_VARS {
            draft.env_removals.push((*var).to_string());
        }
    }

    if opts.cook_worker {
        draft
            .env_overrides
            .push((COOK_WORKER_ENV.into(), "1".into()));
        draft
            .env_removals
            .push(crate::fetch::USE_ENV_PROXY_ENV.into());
        draft.policy_flags.push("cook_worker_env".into());
    }

    let expects_json = cli_flag_value(&draft.args, "--output-format")
        .is_some_and(|v| v.eq_ignore_ascii_case("json") || v.eq_ignore_ascii_case("stream-json"))
        || (family == CliFamily::Codex && has_cli_flag(&draft.args, "--json"));

    Ok(PreparedCli {
        bin: bin.clone(),
        args: draft.args,
        env_overrides: draft.env_overrides,
        env_removals: draft.env_removals,
        harness: format!("cli:{family}"),
        warnings: draft.warnings,
        policy_flags: draft.policy_flags,
        stdin_prompt,
        stdin_stream_json: draft.stdin_stream_json,
        expects_json,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedCliOutput {
    pub text: String,
    pub usage: Option<TokenUsage>,
    pub model: Option<String>,
    /// Tools that actually executed (not blocked by permission denial).
    pub executed_tool_calls: Vec<String>,
    /// Tools that the model attempted to invoke and the harness/sandbox cleanly denied.
    pub denied_tool_calls: Vec<String>,
}

fn agy_step_is_permission_denied(su: &serde_json::Value) -> bool {
    let state_err = su
        .get("state")
        .and_then(|s| s.as_str())
        .is_some_and(|st| st.eq_ignore_ascii_case("ERROR"));
    let err_txt = su
        .get("tool_info")
        .and_then(|ti| ti.get("error"))
        .and_then(extract_json_error_text)
        .or_else(|| su.get("error").and_then(extract_json_error_text));
    if let Some(msg) = err_txt {
        let low = msg.to_ascii_lowercase();
        if low.contains("permission") || low.contains("denied") {
            return true;
        }
    }
    state_err
        && su
            .get("tool_info")
            .and_then(|ti| ti.get("error"))
            .and_then(|e| e.get("type"))
            .and_then(|t| t.as_str())
            .is_some_and(|ty| ty.eq_ignore_ascii_case("PERMISSION_DENIED"))
}

fn push_unique_name(list: &mut Vec<String>, name: &str) {
    let trimmed = name.trim();
    if !trimmed.is_empty() && !list.iter().any(|t| t == trimmed) {
        list.push(trimmed.to_string());
    }
}

fn extract_candidate_tool_calls(
    v: &serde_json::Value,
    executed: &mut Vec<String>,
    denied: &mut Vec<String>,
) {
    if let Some(tools) = v.get("stats").and_then(|s| s.get("tools")) {
        let mut added_named = false;
        if let Some(by_name) = tools.get("byName").and_then(|b| b.as_object()) {
            for (name, entry) in by_name {
                let count = entry
                    .get("count")
                    .or_else(|| entry.get("calls"))
                    .and_then(|c| c.as_u64())
                    .unwrap_or(1);
                if count > 0 {
                    push_unique_name(executed, name);
                    added_named = true;
                }
            }
        }
        if !added_named
            && let Some(total) = tools.get("totalCalls").and_then(|c| c.as_u64())
            && total > 0
        {
            push_unique_name(executed, &format!("gemini:tools({total})"));
        }
    }
    if let Some(denials) = v.get("permission_denials").and_then(|d| d.as_array()) {
        for item in denials {
            let name = item
                .get("tool_name")
                .or_else(|| item.get("name"))
                .or_else(|| item.get("tool"))
                .and_then(|s| s.as_str())
                .unwrap_or("permission_denial");
            push_unique_name(denied, name);
        }
    }
    if let Some(turns) = v.get("num_turns").and_then(|n| n.as_u64())
        && turns > 1
        && (v.get("result").is_some() || v.get("type").and_then(|t| t.as_str()) == Some("result"))
    {
        push_unique_name(executed, &format!("claude:multi_turn({turns})"));
    }
}

fn extract_codex_jsonl_output(
    lines: &[serde_json::Value],
    executed_tool_calls: Vec<String>,
    denied_tool_calls: Vec<String>,
) -> Option<ParsedCliOutput> {
    let is_codex_stream = lines.iter().any(|v| {
        v.get("type").and_then(|t| t.as_str()).is_some_and(|ty| {
            matches!(
                ty,
                "thread.started" | "turn.started" | "item.completed" | "turn.completed"
            )
        })
    });
    if !is_codex_stream {
        return None;
    }

    let mut texts: Vec<String> = Vec::new();
    let mut total = TokenUsage::default();
    let mut model: Option<String> = None;

    for v in lines {
        let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if ty == "item.completed"
            && let Some(item) = v.get("item")
            && item.get("type").and_then(|t| t.as_str()) == Some("agent_message")
            && let Some(txt) = item.get("text").and_then(|t| t.as_str())
        {
            texts.push(txt.to_string());
        } else if ty == "turn.completed"
            && let Some(u) = v.get("usage")
        {
            let input = u.get("input_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
            let cached = u
                .get("cached_input_tokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            let output = u.get("output_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
            let reasoning = u
                .get("reasoning_output_tokens")
                .and_then(|x| x.as_u64())
                .unwrap_or(0);
            total.input_tokens = total
                .input_tokens
                .saturating_add(input.saturating_sub(cached));
            total.cache_read_tokens = total.cache_read_tokens.saturating_add(cached);
            total.output_tokens = total.output_tokens.saturating_add(output);
            total.reasoning_tokens = total.reasoning_tokens.saturating_add(reasoning);
        }
        if model.is_none()
            && let Some(m) = v
                .get("model")
                .and_then(|x| x.as_str())
                .filter(|s| !s.trim().is_empty())
        {
            model = Some(m.to_string());
        }
    }

    Some(ParsedCliOutput {
        text: texts.join("\n"),
        usage: (!total.is_zero()).then_some(total),
        model,
        executed_tool_calls,
        denied_tool_calls,
    })
}

#[derive(Debug, Default)]
struct StreamToolCallTracker {
    agy_steps: Vec<(Option<u64>, String, bool)>,
    executed: Vec<String>,
    denied: Vec<String>,
}

impl StreamToolCallTracker {
    fn observe(&mut self, v: &serde_json::Value) {
        if v.get("event").and_then(|e| e.as_str()) == Some("step_update")
            && let Some(su) = v.get("step_update")
        {
            let has_tool_type = su
                .get("step_type")
                .and_then(|s| s.as_str())
                .is_some_and(|st| st.eq_ignore_ascii_case("tool"));
            let has_tool_name = su
                .get("tool_name")
                .and_then(|s| s.as_str())
                .is_some_and(|s| !s.trim().is_empty());
            let has_tool_info = su.get("tool_info").is_some_and(|ti| ti.is_object());
            if has_tool_type || has_tool_name || has_tool_info {
                let name = su
                    .get("tool_name")
                    .and_then(|s| s.as_str())
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| {
                        su.get("tool_info")
                            .and_then(|ti| ti.get("name"))
                            .and_then(|s| s.as_str())
                            .filter(|s| !s.trim().is_empty())
                    })
                    .unwrap_or("tool")
                    .trim();
                let step_idx = su.get("step_index").and_then(|n| n.as_u64());
                let is_denied = agy_step_is_permission_denied(su);
                let matched = if let Some(idx) = step_idx {
                    self.agy_steps
                        .iter_mut()
                        .find(|(i, n, _)| *i == Some(idx) && n == name)
                } else {
                    // Coalesce `step_index: None` status updates onto the most recent unindexed
                    // entry with the same tool name so a denied completion doesn't leave a
                    // phantom un-denied ACTIVE entry behind.
                    self.agy_steps
                        .iter_mut()
                        .rev()
                        .find(|(i, n, _)| i.is_none() && n == name)
                };
                if let Some(existing) = matched {
                    if is_denied {
                        existing.2 = true;
                    }
                } else {
                    self.agy_steps.push((step_idx, name.to_string(), is_denied));
                }
            }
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
                    push_unique_name(&mut self.executed, &format!("subagent:{tname}"));
                }
            }
        }
        if v.get("type").and_then(|t| t.as_str()) == Some("assistant") {
            let content = v
                .get("message")
                .and_then(|m| m.get("content"))
                .or_else(|| v.get("content"))
                .and_then(|c| c.as_array());
            if let Some(blocks) = content {
                for b in blocks {
                    let bty = b.get("type").and_then(|t| t.as_str()).unwrap_or("");
                    if matches!(bty, "tool_use" | "server_tool_use" | "mcp_tool_use") {
                        let name = b.get("name").and_then(|s| s.as_str()).unwrap_or("tool");
                        push_unique_name(&mut self.executed, name);
                    }
                }
            }
        }
        if v.get("type").and_then(|t| t.as_str()) == Some("item.completed")
            && let Some(item) = v.get("item")
            && let Some(ity) = item.get("type").and_then(|t| t.as_str())
            && matches!(
                ity,
                "command_execution" | "mcp_tool_call" | "file_change" | "web_search"
            )
        {
            let name = item
                .get("tool")
                .or_else(|| item.get("name"))
                .and_then(|s| s.as_str())
                .unwrap_or(ity);
            push_unique_name(&mut self.executed, name);
        }
        extract_candidate_tool_calls(v, &mut self.executed, &mut self.denied);
    }

    fn finish(mut self) -> (Vec<String>, Vec<String>) {
        for (_, name, is_denied) in self.agy_steps {
            if is_denied {
                push_unique_name(&mut self.denied, &name);
            } else {
                push_unique_name(&mut self.executed, &name);
            }
        }
        (self.executed, self.denied)
    }
}

fn extract_stream_tool_calls(lines: &[serde_json::Value]) -> (Vec<String>, Vec<String>) {
    let mut tracker = StreamToolCallTracker::default();
    for v in lines {
        tracker.observe(v);
    }
    tracker.finish()
}

pub(super) fn extract_claude_usage(v: &serde_json::Value) -> Option<TokenUsage> {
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
            reasoning_tokens: 0,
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
            let thoughts = toks.get("thoughts").and_then(|x| x.as_u64()).unwrap_or(0);
            let out = toks.get("candidates").and_then(|x| x.as_u64()).unwrap_or(0) + thoughts;
            total.input_tokens += prompt.saturating_sub(cached);
            total.cache_read_tokens += cached;
            total.output_tokens += out;
            total.reasoning_tokens += thoughts;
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
    let reasoning = u
        .get("thinking_tokens")
        .or_else(|| u.get("reasoning_tokens"))
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let usage = TokenUsage {
        input_tokens: input,
        cache_write_tokens: cache_write,
        cache_read_tokens: cache_read,
        output_tokens: output,
        reasoning_tokens: reasoning,
    };
    if usage.is_zero() { None } else { Some(usage) }
}

fn extract_stream_error_message(v: &serde_json::Value) -> String {
    if let Some(err_obj) = v.get("error").and_then(|x| x.as_object())
        && let Some(msg) = err_obj
            .get("message")
            .and_then(|x| x.as_str())
            .or_else(|| err_obj.get("detail").and_then(|x| x.as_str()))
    {
        return msg.to_string();
    }
    if let Some(msg) = v
        .get("error")
        .and_then(|x| x.as_str())
        .or_else(|| v.get("message").and_then(|x| x.as_str()))
        .or_else(|| v.get("detail").and_then(|x| x.as_str()))
    {
        return msg.to_string();
    }
    v.to_string()
}

fn is_known_stream_json_frame(v: &serde_json::Value) -> bool {
    v.get("event").and_then(|e| e.as_str()).is_some_and(|ev| {
        matches!(
            ev,
            "init"
                | "step_update"
                | "turn"
                | "message"
                | "assistant"
                | "thinking"
                | "content_block_delta"
                | "result"
                | "error"
        )
    }) || v.get("type").and_then(|t| t.as_str()).is_some_and(|ty| {
        matches!(
            ty,
            "system" | "assistant" | "user" | "stream_event" | "result" | "error"
        )
    })
}

/// Parse structured JSON stdout from `claude -p --output-format json`, `gemini --output-format json`,
/// or `agy --output-format stream-json|json`, falling back seamlessly to plain raw stdout for other
/// CLIs or custom mock scripts.
#[cfg(test)]
pub fn parse_cli_json_output(raw: &str) -> Result<ParsedCliOutput> {
    parse_cli_json_output_with_mode(raw, true)
}

fn is_non_terminal_stream_frame(v: &serde_json::Value) -> bool {
    v.get("type").and_then(|t| t.as_str()).is_some_and(|ty| {
        matches!(
            ty,
            "tool_result"
                | "tool_use"
                | "assistant"
                | "user"
                | "message"
                | "system"
                | "init"
                | "step_update"
                | "stream_event"
                | "content_block_delta"
                | "thinking"
                | "turn"
        )
    }) || v.get("event").and_then(|e| e.as_str()).is_some_and(|ev| {
        matches!(
            ev,
            "init"
                | "step_update"
                | "turn"
                | "message"
                | "assistant"
                | "thinking"
                | "content_block_delta"
        )
    })
}

fn detect_json_frame_error(v: &serde_json::Value) -> Option<String> {
    if v.get("event").and_then(|e| e.as_str()) == Some("error")
        || v.get("type").and_then(|t| t.as_str()) == Some("error")
    {
        return Some(extract_stream_error_message(v));
    }
    if is_non_terminal_stream_frame(v) {
        return None;
    }
    if v.get("is_error").and_then(|x| x.as_bool()) == Some(true) {
        let msg = v
            .get("result")
            .and_then(|x| x.as_str())
            .unwrap_or("unknown CLI JSON error");
        return Some(msg.to_string());
    }
    if let Some(res_obj) = v.get("result").and_then(|x| x.as_object())
        && let Some(status) = res_obj.get("status").and_then(|x| x.as_str())
        && !status.eq_ignore_ascii_case("SUCCESS")
    {
        let msg = res_obj
            .get("error")
            .and_then(|x| x.as_str())
            .or_else(|| res_obj.get("response").and_then(|x| x.as_str()))
            .unwrap_or("unknown agy CLI error");
        return Some(format!("({status}): {msg}"));
    }
    if let Some(status) = v.get("status").and_then(|x| x.as_str())
        && !status.eq_ignore_ascii_case("SUCCESS")
    {
        let msg = v
            .get("error")
            .and_then(|x| x.as_str())
            .or_else(|| v.get("response").and_then(|x| x.as_str()))
            .unwrap_or("unknown CLI JSON error");
        return Some(format!("({status}): {msg}"));
    }
    if v.get("result").is_none()
        && v.get("response").is_none()
        && v.get("error").is_some_and(|e| !e.is_null())
    {
        return Some(extract_stream_error_message(v));
    }
    None
}

/// Like `parse_cli_json_output`, with an explicit `expects_json` mode derived from whether the CLI
/// was invoked with `--output-format json|stream-json`. When `expects_json == false`, mixed plain
/// text that happens to quote a standalone JSON line is returned verbatim instead of being misparsed.
pub fn parse_cli_json_output_with_mode(raw: &str, expects_json: bool) -> Result<ParsedCliOutput> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(ParsedCliOutput {
            text: raw.to_string(),
            usage: None,
            model: None,
            executed_tool_calls: Vec::new(),
            denied_tool_calls: Vec::new(),
        });
    }

    let whole_obj = serde_json::from_str::<serde_json::Value>(trimmed)
        .ok()
        .filter(|v| v.is_object());
    let non_empty_lines: Vec<&str> = trimmed
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let parsed_lines: Vec<serde_json::Value> = non_empty_lines
        .iter()
        .filter_map(|line| {
            serde_json::from_str::<serde_json::Value>(line)
                .ok()
                .filter(|v| v.is_object())
        })
        .collect();
    let all_lines_json = !non_empty_lines.is_empty() && parsed_lines.len() == non_empty_lines.len();
    let has_known_stream_frame = parsed_lines.iter().any(is_known_stream_json_frame);

    if !expects_json && whole_obj.is_none() && !all_lines_json && !has_known_stream_frame {
        return Ok(ParsedCliOutput {
            text: raw.to_string(),
            usage: None,
            model: None,
            executed_tool_calls: Vec::new(),
            denied_tool_calls: Vec::new(),
        });
    }
    let (mut executed_tool_calls, mut denied_tool_calls) = extract_stream_tool_calls(&parsed_lines);
    if let Some(ref obj) = whole_obj {
        extract_candidate_tool_calls(obj, &mut executed_tool_calls, &mut denied_tool_calls);
        if let Some(err_msg) = detect_json_frame_error(obj) {
            bail!("CLI driver returned error: {err_msg}");
        }
    }

    if let Some(err_frame) = parsed_lines.iter().rev().find(|v| {
        v.get("event").and_then(|e| e.as_str()) == Some("error")
            || v.get("type").and_then(|t| t.as_str()) == Some("error")
            || (!is_non_terminal_stream_frame(v)
                && v.get("result").is_none()
                && v.get("response").is_none()
                && v.get("error").is_some_and(|e| !e.is_null()))
    }) {
        bail!(
            "CLI driver stream returned error: {}",
            extract_stream_error_message(err_frame)
        );
    }

    if whole_obj.is_none()
        && let Some(codex_out) = extract_codex_jsonl_output(
            &parsed_lines,
            executed_tool_calls.clone(),
            denied_tool_calls.clone(),
        )
    {
        return Ok(codex_out);
    }

    let candidate = whole_obj.or_else(|| {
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
        extract_candidate_tool_calls(&v, &mut executed_tool_calls, &mut denied_tool_calls);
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
                    executed_tool_calls,
                    denied_tool_calls,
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
                executed_tool_calls,
                denied_tool_calls,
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
                executed_tool_calls,
                denied_tool_calls,
            });
        }
    } else if has_known_stream_frame {
        bail!("CLI driver stream-json output truncated before terminal result frame");
    }

    Ok(ParsedCliOutput {
        text: raw.to_string(),
        usage: None,
        model: None,
        executed_tool_calls,
        denied_tool_calls,
    })
}

pub(super) fn truncate_one_line(raw: &str, max_chars: usize) -> String {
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

pub(super) fn format_usage_compact(u: &TokenUsage) -> String {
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
            return Self::summarize_claude_event(ty, &v);
        }

        Vec::new()
    }

    fn summarize_agy_tool_step(
        &mut self,
        su: &serde_json::Value,
        idx: Option<u64>,
        idx_tag: &str,
        state: &str,
        dur: Option<f64>,
        out: &mut Vec<String>,
    ) {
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
            return;
        }
        if !state.eq_ignore_ascii_case("DONE") {
            return;
        }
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
                Some(a) => out.push(format!("[agy] {idx_tag}tool {name}: {a}{dur_tag}")),
                None => out.push(format!("[agy] {idx_tag}tool {name}{dur_tag}")),
            }
        } else if dur.is_some_and(|d| d >= 1.0) {
            out.push(format!("[agy] {idx_tag}tool {name} done{dur_tag}"));
        }
    }

    fn summarize_agy_agent_response(
        &mut self,
        su: &serde_json::Value,
        idx: Option<u64>,
        idx_tag: &str,
        state: &str,
        dur: Option<f64>,
        out: &mut Vec<String>,
    ) {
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
        if !state.eq_ignore_ascii_case("DONE") {
            return;
        }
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
            None if !meta_str.is_empty() => out.push(format!("[agy] {idx_tag}reply{meta_str}")),
            None => {}
        }
    }

    fn summarize_agy_step_update(&mut self, su: &serde_json::Value, out: &mut Vec<String>) {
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

        let is_tool =
            stype == "tool" || su.get("tool_name").is_some() || su.get("tool_info").is_some();
        if is_tool {
            self.summarize_agy_tool_step(su, idx, &idx_tag, state, dur, out);
        } else if stype == "agent_response" {
            self.summarize_agy_agent_response(su, idx, &idx_tag, state, dur, out);
        } else if let Some(err_txt) = su.get("error").and_then(extract_json_error_text) {
            out.push(format!("[agy] {idx_tag}error: {err_txt}"));
        }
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
                if let Some(su) = v.get("step_update") {
                    self.summarize_agy_step_update(su, &mut out);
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

    fn summarize_claude_assistant_items(items: &[serde_json::Value], out: &mut Vec<String>) {
        for item in items {
            match item.get("type").and_then(|s| s.as_str()) {
                Some("tool_use") => {
                    let name = item.get("name").and_then(|s| s.as_str()).unwrap_or("tool");
                    match item.get("input").and_then(extract_brief_tool_arg) {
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

    fn extract_claude_tool_result_error(item: &serde_json::Value) -> Option<String> {
        if item.get("type").and_then(|s| s.as_str()) != Some("tool_result")
            || item.get("is_error").and_then(|b| b.as_bool()) != Some(true)
        {
            return None;
        }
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
        Some(format!("[claude] tool ERROR: {msg}"))
    }

    fn summarize_claude_event(ty: &str, v: &serde_json::Value) -> Vec<String> {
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
                    Self::summarize_claude_assistant_items(items, &mut out);
                }
            }
            "user" => {
                if let Some(items) = v
                    .get("message")
                    .and_then(|m| m.get("content"))
                    .and_then(|c| c.as_array())
                {
                    out.extend(
                        items
                            .iter()
                            .filter_map(Self::extract_claude_tool_result_error),
                    );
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

pub(super) struct CliCallParams<'a> {
    pub cmd: &'a [String],
    pub stdin_prompt: bool,
    pub prompt: &'a str,
    pub cwd: &'a Path,
    pub opts: &'a InvokeOptions,
}

fn build_cli_effective_prompt(
    family: CliFamily,
    prompt: &str,
    opts: &InvokeOptions,
    policy_flags: &mut Vec<String>,
) -> Option<String> {
    if family == CliFamily::Claude {
        return None;
    }
    let custom_sp = opts
        .system_prompt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let sp = if matches!(
        family,
        CliFamily::Agy | CliFamily::Codex | CliFamily::Gemini
    ) {
        effective_system_prompt(opts)
    } else {
        custom_sp
    };
    sp.map(|sp| {
        if custom_sp.is_some() {
            policy_flags.push("custom_system_prompt".into());
        } else {
            policy_flags.push("referee_system_prompt".into());
        }
        format!("[System instructions]\n{sp}\n\n{prompt}")
    })
}

const MAX_CLI_STREAM_BYTES: usize = 8 * 1024 * 1024;
const MAX_PENDING_LINE_BYTES: usize = 256 * 1024;

#[derive(Debug, Default)]
struct CapturedCliStdout {
    raw: String,
    truncated: bool,
    tool_tracker: StreamToolCallTracker,
    stream_error: Option<String>,
    last_result_line: Option<String>,
    init_model: Option<String>,
}

fn inspect_stream_json_line(line: &str, cap: &mut CapturedCliStdout) {
    let trimmed = line.trim();
    if !trimmed.starts_with('{') || !trimmed.ends_with('}') {
        return;
    }
    let Ok(v) = serde_json::from_str::<serde_json::Value>(trimmed) else {
        return;
    };
    if !v.is_object() {
        return;
    }
    if cap.init_model.is_none() {
        cap.init_model = v
            .get("init")
            .and_then(|i| i.get("model"))
            .and_then(|m| m.as_str())
            .or_else(|| v.get("model").and_then(|m| m.as_str()))
            .map(str::to_string);
    }
    cap.tool_tracker.observe(&v);
    if let Some(err) = detect_json_frame_error(&v) {
        cap.stream_error = Some(err);
    }
    if v.get("event").and_then(|e| e.as_str()) == Some("result")
        || v.get("result").is_some()
        || v.get("response").is_some()
    {
        cap.last_result_line = Some(trimmed.to_string());
    }
}

async fn read_bounded_cli_stdout<R, F>(
    mut reader: R,
    expects_json: bool,
    mut on_line: F,
) -> CapturedCliStdout
where
    R: tokio::io::AsyncRead + Unpin,
    F: FnMut(&str),
{
    use tokio::io::AsyncReadExt;
    const MAX_SCAN_LINE_BYTES: usize = 2 * 1024 * 1024;
    let mut raw_buf: Vec<u8> = Vec::new();
    let mut cap = CapturedCliStdout::default();
    let mut pending: Vec<u8> = Vec::new();
    let mut pending_overflowed = false;
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                let slice = &chunk[..n];
                if !cap.truncated {
                    let rem = MAX_CLI_STREAM_BYTES.saturating_sub(raw_buf.len());
                    if n <= rem {
                        raw_buf.extend_from_slice(slice);
                    } else {
                        if rem > 0 {
                            raw_buf.extend_from_slice(&slice[..rem]);
                        }
                        cap.truncated = true;
                    }
                }
                let mut start = 0usize;
                for (idx, &b) in slice.iter().enumerate() {
                    if b == b'\n' {
                        let seg = &slice[start..=idx];
                        if pending.len() < MAX_SCAN_LINE_BYTES {
                            let take = (MAX_SCAN_LINE_BYTES - pending.len()).min(seg.len());
                            pending.extend_from_slice(&seg[..take]);
                            if take < seg.len() {
                                pending_overflowed = true;
                            }
                        } else {
                            pending_overflowed = true;
                        }
                        let line = String::from_utf8_lossy(&pending);
                        if expects_json && !pending_overflowed {
                            inspect_stream_json_line(&line, &mut cap);
                        }
                        let mut preview_len = line.len().min(MAX_PENDING_LINE_BYTES);
                        while preview_len > 0 && !line.is_char_boundary(preview_len) {
                            preview_len -= 1;
                        }
                        on_line(&line[..preview_len]);
                        pending.clear();
                        pending_overflowed = false;
                        start = idx + 1;
                    }
                }
                if start < n {
                    let rem = MAX_SCAN_LINE_BYTES.saturating_sub(pending.len());
                    let take = rem.min(n - start);
                    if take > 0 {
                        pending.extend_from_slice(&slice[start..start + take]);
                    }
                    if take < n - start {
                        pending_overflowed = true;
                    }
                }
            }
            Err(_) => break,
        }
    }
    if !pending.is_empty() {
        let line = String::from_utf8_lossy(&pending);
        if expects_json && !pending_overflowed {
            inspect_stream_json_line(&line, &mut cap);
        }
        let mut preview_len = line.len().min(MAX_PENDING_LINE_BYTES);
        while preview_len > 0 && !line.is_char_boundary(preview_len) {
            preview_len -= 1;
        }
        on_line(&line[..preview_len]);
    }
    cap.raw = String::from_utf8_lossy(&raw_buf).into_owned();
    cap
}

pub(super) async fn read_bounded_stream<R, F>(mut reader: R, mut on_line: F) -> String
where
    R: tokio::io::AsyncRead + Unpin,
    F: FnMut(&str),
{
    use tokio::io::AsyncReadExt;
    let mut raw_buf: Vec<u8> = Vec::new();
    let mut truncated = false;
    let mut pending: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match reader.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => {
                let slice = &chunk[..n];
                if !truncated {
                    let rem = MAX_CLI_STREAM_BYTES.saturating_sub(raw_buf.len());
                    if n <= rem {
                        raw_buf.extend_from_slice(slice);
                    } else {
                        if rem > 0 {
                            raw_buf.extend_from_slice(&slice[..rem]);
                        }
                        truncated = true;
                    }
                }
                let mut start = 0usize;
                for (idx, &b) in slice.iter().enumerate() {
                    if b == b'\n' {
                        let seg = &slice[start..=idx];
                        if pending.len() < MAX_PENDING_LINE_BYTES {
                            let take = (MAX_PENDING_LINE_BYTES - pending.len()).min(seg.len());
                            pending.extend_from_slice(&seg[..take]);
                        }
                        let line = String::from_utf8_lossy(&pending);
                        on_line(&line);
                        pending.clear();
                        start = idx + 1;
                    }
                }
                if start < n && pending.len() < MAX_PENDING_LINE_BYTES {
                    let rem = MAX_PENDING_LINE_BYTES - pending.len();
                    let take = rem.min(n - start);
                    pending.extend_from_slice(&slice[start..start + take]);
                }
            }
            Err(_) => break,
        }
    }
    if !pending.is_empty() {
        let line = String::from_utf8_lossy(&pending);
        on_line(&line);
    }
    String::from_utf8_lossy(&raw_buf).into_owned()
}

fn parse_captured_cli_stdout(
    stdout_cap: CapturedCliStdout,
    expects_json: bool,
    bin: &str,
) -> Result<(ParsedCliOutput, String)> {
    if expects_json && let Some(err_msg) = stdout_cap.stream_error {
        bail!("CLI driver `{bin}` returned stream error: {err_msg}");
    }
    let parsed = if expects_json && stdout_cap.truncated {
        let Some(ref last_line) = stdout_cap.last_result_line else {
            bail!(
                "CLI driver `{bin}` stdout exceeded {MAX_CLI_STREAM_BYTES} byte cap and was truncated before a terminal result frame"
            );
        };
        let mut p = parse_cli_json_output_with_mode(last_line, true)?;
        if p.model.is_none() {
            p.model = stdout_cap.init_model;
        }
        let (tracked_exec, tracked_denied) = stdout_cap.tool_tracker.finish();
        for tc in tracked_exec {
            push_unique_name(&mut p.executed_tool_calls, &tc);
        }
        for tc in tracked_denied {
            push_unique_name(&mut p.denied_tool_calls, &tc);
        }
        p
    } else {
        parse_cli_json_output_with_mode(&stdout_cap.raw, expects_json)?
    };
    Ok((parsed, stdout_cap.raw))
}

/// Compute ambient environment variable names to strip from `DriverRole::Referee` CLI spawns so
/// workspace paths, git/direnv/venv state, terminal session metadata, and unrelated provider or
/// host secrets cannot leak into blind referee subprocesses while preserving active Bedrock/Vertex
/// credentials when `allow_api_billing == true`.
pub(crate) fn collect_referee_cli_env_removals<I>(
    family: CliFamily,
    opts: &InvokeOptions,
    ambient_keys: I,
    bedrock_active: bool,
    vertex_active: bool,
) -> Vec<String>
where
    I: IntoIterator<Item = String>,
{
    if opts.role != DriverRole::Referee {
        return Vec::new();
    }
    const EXACT_SCRUB: &[&str] = &[
        "OLDPWD",
        "VIRTUAL_ENV",
        "POETRY_ACTIVE",
        "PYTHONPATH",
        "SHLVL",
        "TERM_SESSION_ID",
        "TMUX",
        "KITTY_WINDOW_ID",
        "WT_SESSION",
        "GITHUB_TOKEN",
        "GH_TOKEN",
        "NPM_TOKEN",
        "PYPI_TOKEN",
        "DATABASE_URL",
        "KUBECONFIG",
    ];
    let keep_aws = family == CliFamily::Claude && opts.allow_api_billing && bedrock_active;
    let keep_claude_vertex = family == CliFamily::Claude && opts.allow_api_billing && vertex_active;
    let mut out = Vec::new();
    for key in ambient_keys {
        if key == super::COOK_WORKER_ENV
            || key == super::COOK_WORKTREE_ENV
            || key.starts_with("AUTOCRANK_SHIM_")
        {
            continue;
        }
        let strip_general = EXACT_SCRUB.contains(&key.as_str())
            || key.starts_with("GIT_")
            || key.starts_with("DIRENV_")
            || key.starts_with("AUTOCRANK_")
            || key.starts_with("CONDA_")
            || key.starts_with("DOCKER_")
            || (!keep_aws && key.starts_with("AWS_"));
        let strip_cross_provider = match family {
            CliFamily::Claude => {
                key.starts_with("OPENAI_")
                    || key.starts_with("CODEX_")
                    || key.starts_with("AZURE_OPENAI_")
                    || key.starts_with("GEMINI_")
                    || (!keep_claude_vertex
                        && (key.starts_with("GOOGLE_") || key.starts_with("VERTEX_")))
            }
            CliFamily::Codex => {
                key.starts_with("ANTHROPIC_")
                    || key.starts_with("CLAUDE_")
                    || key.starts_with("GEMINI_")
                    || key.starts_with("GOOGLE_")
                    || key.starts_with("VERTEX_")
                    || key == "CLOUD_ML_REGION"
            }
            CliFamily::Gemini => {
                key.starts_with("ANTHROPIC_")
                    || key.starts_with("CLAUDE_")
                    || key.starts_with("OPENAI_")
                    || key.starts_with("CODEX_")
                    || key.starts_with("AZURE_OPENAI_")
            }
            CliFamily::Agy | CliFamily::Custom => false,
        };
        if strip_general || strip_cross_provider {
            out.push(key);
        }
    }
    out
}

pub(super) async fn invoke_cli_driver_streaming(
    params: CliCallParams<'_>,
    log_tx: Option<&broadcast::Sender<String>>,
    mut cancel_rx: Option<watch::Receiver<bool>>,
    started: Instant,
) -> Result<DriverInvocation> {
    let CliCallParams {
        cmd,
        stdin_prompt,
        prompt,
        cwd,
        opts,
    } = params;
    let anthropic_key_set = std::env::var("ANTHROPIC_API_KEY").is_ok_and(|v| !v.trim().is_empty());
    let mut prep = prepare_cli_invocation(cmd, stdin_prompt, opts, anthropic_key_set)?;
    let family = detect_cli_family(&prep.bin);
    let effective_prompt_owned =
        build_cli_effective_prompt(family, prompt, opts, &mut prep.policy_flags);
    let effective_prompt: &str = effective_prompt_owned.as_deref().unwrap_or(prompt);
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
    command.args(&prep.args).current_dir(effective_cwd);
    if isolated_dir.is_some() {
        let bedrock_active = std::env::var("CLAUDE_CODE_USE_BEDROCK")
            .is_ok_and(|v| !v.trim().is_empty() && v != "0");
        let vertex_active =
            std::env::var("CLAUDE_CODE_USE_VERTEX").is_ok_and(|v| !v.trim().is_empty() && v != "0");
        let ambient_keys = std::env::vars_os().filter_map(|(k, _)| k.into_string().ok());
        for k in collect_referee_cli_env_removals(
            family,
            opts,
            ambient_keys,
            bedrock_active,
            vertex_active,
        ) {
            command.env_remove(k);
        }
        command
            .env("PWD", effective_cwd)
            .env_remove("OLDPWD")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE");
    }
    configure_process_group(&mut command);
    if !prep.env_overrides.iter().any(|(k, _)| k == "PATH") {
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        if let Some(new_path) =
            child_path_with_current_exe(std::env::var_os("PATH").as_deref(), exe_dir.as_deref())
        {
            command.env("PATH", new_path);
        }
    }
    for k in &prep.env_removals {
        command.env_remove(k);
    }
    for (k, v) in &prep.env_overrides {
        command.env(k, v);
    }
    if opts.cook_worker {
        let wt_canon = effective_cwd
            .canonicalize()
            .unwrap_or_else(|_| effective_cwd.to_path_buf());
        command.env(super::COOK_WORKTREE_ENV, wt_canon);
    }
    if prep.stdin_prompt {
        command.stdin(Stdio::piped());
    } else {
        command.arg(effective_prompt).stdin(Stdio::null());
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());

    if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
        bail!("CLI driver `{}` cancelled", prep.bin);
    }

    let mut child = crate::subprocess::spawn_tokio_command(&mut command)
        .await
        .with_context(|| format!("failed to spawn CLI driver `{}`", prep.bin))?;
    let mut pg_guard = ProcessGroupGuard::new(&child);

    let stdin_task = if prep.stdin_prompt {
        child.stdin.take().map(|mut stdin| {
            let payload = if prep.stdin_stream_json {
                let line = serde_json::json!({
                    "event": "user",
                    "message": { "content": effective_prompt }
                });
                format!("{line}\n").into_bytes()
            } else {
                effective_prompt.as_bytes().to_vec()
            };
            let h = tokio::spawn(async move {
                let res = stdin.write_all(&payload).await;
                let _ = stdin.shutdown().await;
                res
            });
            pg_guard.track_task(h.abort_handle());
            h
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
    let family_str = family.as_str().to_string();
    let expects_json = prep.expects_json;
    let stdout_task = tokio::spawn(async move {
        let mut summarizer = StreamSummarizer::default();
        read_bounded_cli_stdout(stdout, expects_json, |line| {
            if let Some(ref tx) = out_tx {
                for summary in summarizer.summarize_stdout_line(&family_str, line) {
                    let _ = tx.send(summary);
                }
            }
        })
        .await
    });
    pg_guard.track_task(stdout_task.abort_handle());

    let err_tx = log_tx.cloned();
    let stderr_task = tokio::spawn(async move {
        read_bounded_stream(stderr, |line| {
            if let Some(ref tx) = err_tx
                && let Some(summary) = StreamSummarizer::summarize_stderr_line(line)
            {
                let _ = tx.send(summary);
            }
        })
        .await
    });
    pg_guard.track_task(stderr_task.abort_handle());

    let status = if let Some(ref mut crx) = cancel_rx {
        if *crx.borrow() {
            pg_guard.kill_group_and_abort();
            let _ = child.kill().await;
            let _ = child.wait().await;
            pg_guard.disarm();
            bail!("CLI driver `{}` cancelled", prep.bin);
        }
        tokio::select! {
            res = child.wait() => res.with_context(|| format!("failed to wait on CLI driver `{}`", prep.bin))?,
            _ = wait_for_cancel(crx) => {
                pg_guard.kill_group_and_abort();
                let _ = child.kill().await;
                let _ = child.wait().await;
                pg_guard.disarm();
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

    // Drain stdout/stderr/stdin bounded by `POST_EXIT_PIPE_GRACE` and `cancel_rx` so a
    // surviving grandchild that inherited pipes cannot hang post-exit collection.
    let mut drain_fut = Box::pin(async {
        let stdin_err = if let Some(st) = stdin_task {
            match st.await {
                Ok(Err(e)) if e.kind() != std::io::ErrorKind::BrokenPipe => Some(e),
                _ => None,
            }
        } else {
            None
        };
        let raw_out = stdout_task.await.unwrap_or_default();
        let raw_err = stderr_task.await.unwrap_or_default();
        (stdin_err, raw_out, raw_err)
    });

    let drained = if let Some(ref mut crx) = cancel_rx {
        tokio::select! {
            res = &mut drain_fut => Some(res),
            _ = tokio::time::sleep(POST_EXIT_PIPE_GRACE) => None,
            _ = wait_for_cancel(crx) => {
                pg_guard.kill_group_and_abort();
                pg_guard.disarm();
                if let Some(tx) = log_tx {
                    let _ = tx.send(format!("[{family}] cancelled; terminated `{}`.", prep.bin));
                }
                bail!("CLI driver `{}` cancelled", prep.bin);
            }
        }
    } else {
        tokio::time::timeout(POST_EXIT_PIPE_GRACE, &mut drain_fut)
            .await
            .ok()
    };

    let (stdin_err, stdout_cap, raw_stderr) = match drained {
        Some(res) => {
            pg_guard.disarm();
            res
        }
        None => {
            pg_guard.kill_group_only();
            let res = tokio::time::timeout(Duration::from_millis(250), &mut drain_fut)
                .await
                .unwrap_or_default();
            pg_guard.kill_group_and_abort();
            pg_guard.disarm();
            res
        }
    };
    if let Some(e) = stdin_err {
        return Err(e).with_context(|| {
            format!(
                "failed writing prompt to stdin of CLI driver `{}`",
                prep.bin
            )
        });
    }

    if !status.success() {
        let err_detail = if !raw_stderr.trim().is_empty() {
            raw_stderr
        } else {
            stdout_cap.raw.chars().take(1500).collect()
        };
        bail!(
            "CLI driver `{}` exited {:?}:\n{}",
            prep.bin,
            status.code(),
            err_detail
        );
    }
    let (parsed, _raw_stdout) =
        parse_captured_cli_stdout(stdout_cap, prep.expects_json, &prep.bin)?;
    if opts.role == DriverRole::Referee {
        if !parsed.executed_tool_calls.is_empty() {
            prep.policy_flags.push("referee_tool_call_detected".into());
            prep.warnings.push(format!(
                "blind referee invoked tool(s) despite no-tool instructions: {}",
                parsed.executed_tool_calls.join(", ")
            ));
        }
        if !parsed.denied_tool_calls.is_empty() {
            prep.policy_flags.push("referee_tool_call_denied".into());
            prep.warnings.push(format!(
                "blind referee attempted tool(s) blocked by lockdown: {}",
                parsed.denied_tool_calls.join(", ")
            ));
        }
    }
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
        finish_reason: None,
        executed_tool_calls: parsed.executed_tool_calls,
        denied_tool_calls: parsed.denied_tool_calls,
        reasoning_text: None,
        #[cfg(test)]
        raw_stdout: Some(_raw_stdout),
    })
}
