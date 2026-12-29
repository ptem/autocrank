use crate::drivers::{DriverConfig, DriverInvocation, infer_model_family};
use crate::model::{EffortLevel, TokenUsage};
use crate::referee::{BlindAuditFailure, RefereeParseError, TruncatedPacketItem};
use serde::Serialize;

pub const CLI_JSON_SCHEMA_VERSION: u32 = 1;

/// Typed exit-code error returned after a `--json` command has already emitted its single
/// structured JSON payload or error envelope to stdout, so `main` exits cleanly with the exact
/// status code without printing a second error line to stderr or stdout.
#[derive(Debug)]
pub struct CliQuietExit {
    pub code: i32,
}

impl std::fmt::Display for CliQuietExit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "exiting with code {}", self.code)
    }
}

impl std::error::Error for CliQuietExit {}

#[derive(Debug, Clone, Default, Serialize)]
pub struct UsageTotals {
    pub input_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
}

impl UsageTotals {
    pub fn from_requests(requests: &[TokenUsage]) -> Self {
        let mut totals = Self::default();
        for r in requests {
            totals.input_tokens = totals.input_tokens.saturating_add(r.input_tokens);
            totals.cache_write_tokens = totals
                .cache_write_tokens
                .saturating_add(r.cache_write_tokens);
            totals.cache_read_tokens = totals.cache_read_tokens.saturating_add(r.cache_read_tokens);
            totals.output_tokens = totals.output_tokens.saturating_add(r.output_tokens);
            totals.reasoning_tokens = totals.reasoning_tokens.saturating_add(r.reasoning_tokens);
        }
        totals
    }
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct RetriesTelemetry {
    pub parse: usize,
    pub empty_output: usize,
    pub quote: usize,
}

impl RetriesTelemetry {
    pub fn from_policy_flags(flags: &[String]) -> Self {
        Self {
            parse: flags.iter().filter(|f| f.as_str() == "parse_retry").count(),
            empty_output: flags
                .iter()
                .filter(|f| f.as_str() == "empty_output_retry")
                .count(),
            quote: flags.iter().filter(|f| f.as_str() == "quote_retry").count(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct AuditTelemetry {
    pub task_type: String,
    pub driver: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_requested: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_resolved: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub harness: String,
    pub wall_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub finish_reason: Option<String>,
    pub requests: Vec<TokenUsage>,
    pub usage_totals: UsageTotals,
    pub turns: usize,
    pub retries: RetriesTelemetry,
    pub tool_attempts_denied: Vec<String>,
    pub tool_calls_executed: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub eval_runtime_backend: Option<String>,
    pub eval_rounds: usize,
    pub eval_executions: usize,
    pub prompt_truncated: bool,
    pub truncated_items: Vec<TruncatedPacketItem>,
    pub policy_flags: Vec<String>,
    pub warnings: Vec<String>,
}

pub struct AuditTelemetryInput<'a> {
    pub task_type: &'a str,
    pub driver_name: &'a str,
    pub driver_cfg: Option<&'a DriverConfig>,
    pub model_requested: Option<&'a str>,
    pub effort: Option<EffortLevel>,
    pub invocation: &'a DriverInvocation,
    pub eval_runtime_backend: Option<&'a str>,
    pub eval_rounds: usize,
    pub eval_executions: usize,
    pub truncated_items: &'a [TruncatedPacketItem],
}

impl AuditTelemetry {
    pub fn from_invocation(input: AuditTelemetryInput<'_>) -> Self {
        let inv = input.invocation;
        let model_resolved = inv
            .model
            .clone()
            .or_else(|| input.model_requested.map(str::to_string));
        let model_family = infer_model_family(model_resolved.as_deref(), input.driver_cfg);
        let usage_totals = UsageTotals::from_requests(&inv.requests);
        let retries = RetriesTelemetry::from_policy_flags(&inv.policy_flags);
        let turns = inv.requests.len().max(1);
        Self {
            task_type: input.task_type.to_string(),
            driver: input.driver_name.to_string(),
            model_requested: input.model_requested.map(str::to_string),
            model_resolved,
            model_family,
            effort: input.effort.map(|e| e.as_str().to_string()),
            harness: inv.harness.clone(),
            wall_ms: inv.wall_ms,
            finish_reason: inv.finish_reason.clone(),
            requests: inv.requests.clone(),
            usage_totals,
            turns,
            retries,
            tool_attempts_denied: inv.denied_tool_calls.clone(),
            tool_calls_executed: inv.executed_tool_calls.clone(),
            eval_runtime_backend: input.eval_runtime_backend.map(str::to_string),
            eval_rounds: input.eval_rounds,
            eval_executions: input.eval_executions,
            prompt_truncated: !input.truncated_items.is_empty(),
            truncated_items: input.truncated_items.to_vec(),
            policy_flags: inv.policy_flags.clone(),
            warnings: inv.warnings.clone(),
        }
    }

    pub fn precheck_blocked(task_type: &str, harness: &str) -> Self {
        Self {
            task_type: task_type.to_string(),
            driver: harness.to_string(),
            model_requested: None,
            model_resolved: None,
            model_family: None,
            effort: None,
            harness: harness.to_string(),
            wall_ms: 0,
            finish_reason: None,
            requests: Vec::new(),
            usage_totals: UsageTotals::default(),
            turns: 0,
            retries: RetriesTelemetry::default(),
            tool_attempts_denied: Vec::new(),
            tool_calls_executed: Vec::new(),
            eval_runtime_backend: None,
            eval_rounds: 0,
            eval_executions: 0,
            prompt_truncated: false,
            truncated_items: Vec::new(),
            policy_flags: Vec::new(),
            warnings: Vec::new(),
        }
    }
}

pub fn classify_error_kind(err: &anyhow::Error) -> &'static str {
    if let Some(f) = err.downcast_ref::<BlindAuditFailure>() {
        return f.error_kind;
    }
    if let Some(pe) = err.downcast_ref::<RefereeParseError>() {
        if let Some(ref f) = pe.failure {
            return f.error_kind;
        }
        return "parse_error";
    }
    let low = format!("{err:#}").to_ascii_lowercase();
    if low.contains("timed out") || low.contains("timeout") {
        "timeout"
    } else if low.contains("policy_breach") || low.contains("referee_tool_call_detected") {
        "policy_breach"
    } else if low.contains("truncated_max_tokens") || low.contains("finish_reason = \"length\"") {
        "truncated_max_tokens"
    } else if low.contains("cancelled") {
        "cancelled"
    } else if low.contains("unknown driver")
        || low.contains("unknown dev driver")
        || low.contains("unknown referee driver")
        || low.contains("unknown second-opinion driver")
        || low.contains("unknown thread")
        || low.contains("unknown claim")
        || low.contains("unknown check")
        || low.contains("--max-tokens")
        || low.contains("--max-cost")
        || low.contains("unattended worker")
        || low.contains("missing `--thread`")
        || low.contains("pass either")
        || low.contains("cannot combine")
        || low.contains("invalid effort")
        || low.contains("invalid `--")
    {
        "config_error"
    } else {
        "driver_error"
    }
}

/// Extract `AuditTelemetry` from a `BlindAuditFailure` or `RefereeParseError` if present.
pub fn telemetry_from_error(
    task_type: &str,
    driver_name: Option<&str>,
    driver_cfg: Option<&DriverConfig>,
    model_requested: Option<&str>,
    effort: Option<EffortLevel>,
    err: &anyhow::Error,
) -> Option<AuditTelemetry> {
    let failure = err.downcast_ref::<BlindAuditFailure>().or_else(|| {
        err.downcast_ref::<RefereeParseError>()
            .and_then(|pe| pe.failure.as_deref())
    });
    failure.and_then(|f| {
        f.invocation.as_ref().map(|inv| {
            AuditTelemetry::from_invocation(AuditTelemetryInput {
                task_type,
                driver_name: driver_name.unwrap_or("unknown"),
                driver_cfg,
                model_requested,
                effort,
                invocation: inv,
                eval_runtime_backend: f.eval_runtime_backend.as_deref(),
                eval_rounds: f.eval_rounds,
                eval_executions: f.eval_executions,
                truncated_items: &f.truncated_items,
            })
        })
    })
}

/// Emit a single structured JSON error envelope to stdout and return `CliQuietExit { code: 1 }`.
pub fn emit_audit_json_error(
    task_type: &str,
    driver_name: Option<&str>,
    driver_cfg: Option<&DriverConfig>,
    model_requested: Option<&str>,
    effort: Option<EffortLevel>,
    err: &anyhow::Error,
) -> anyhow::Error {
    let error_kind = classify_error_kind(err);
    let telemetry = telemetry_from_error(
        task_type,
        driver_name,
        driver_cfg,
        model_requested,
        effort,
        err,
    );
    let payload = serde_json::json!({
        "schema_version": CLI_JSON_SCHEMA_VERSION,
        "ok": false,
        "task_type": task_type,
        "error_kind": error_kind,
        "error": format!("{err:#}"),
        "telemetry": telemetry,
    });
    if let Ok(text) = serde_json::to_string_pretty(&payload) {
        println!("{text}");
    }
    anyhow::Error::new(CliQuietExit { code: 1 })
}

/// Ensure every pre-execution failure under `--json` emits a single `schema_version = 1`
/// JSON error envelope on stdout and exits cleanly via `CliQuietExit { code: 1 }`, while
/// passing through any `CliQuietExit` already emitted by an inner handler (such as budget
/// exhaustion or a driver-level error envelope).
pub(crate) fn wrap_json_command_result(
    json: bool,
    task_type: &str,
    res: anyhow::Result<()>,
) -> anyhow::Result<()> {
    match res {
        Ok(()) => Ok(()),
        Err(e) if json => {
            if e.downcast_ref::<CliQuietExit>().is_some() {
                return Err(e);
            }
            Err(emit_audit_json_error(task_type, None, None, None, None, &e))
        }
        Err(e) => Err(e),
    }
}
