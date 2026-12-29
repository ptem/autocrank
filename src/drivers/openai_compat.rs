use super::{
    DriverInvocation, DriverRole, InvokeOptions, MAX_HTTP_DRIVER_RESPONSE_BYTES,
    effective_system_prompt, http_driver_client, is_loopback_http_url, read_bounded_http_body,
    redact_url_for_display,
};
use crate::model::{EffortLevel, TokenUsage};
use crate::subprocess::wait_for_cancel;
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::time::{Duration, Instant};
use tokio::sync::watch;

pub const DEFAULT_OPENAI_COMPAT_READ_TIMEOUT_SECS: u64 = 600;
const OPENAI_COMPAT_NONSTREAM_TOTAL_TIMEOUT_SECS: u64 = 1200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffortMode {
    #[default]
    Auto,
    Openai,
    Openrouter,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaxTokensParam {
    #[default]
    Auto,
    MaxTokens,
    MaxCompletionTokens,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StrippedThinkText {
    pub visible: String,
    pub reasoning: Option<String>,
    pub unclosed_think_tag: bool,
}

fn find_ascii_case_insensitive(haystack: &str, needle: &str, start: usize) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() || start.saturating_add(n.len()) > h.len() {
        return None;
    }
    let last = h.len() - n.len();
    for i in start..=last {
        if h[i..i + n.len()].eq_ignore_ascii_case(n) {
            return Some(i);
        }
    }
    None
}

/// Compute byte ranges `(start, end)` excluded as `<think>...</think>` reasoning spans, plus
/// whether an unclosed `<think>` tag ran through EOF.
///
/// Handles three real server patterns:
/// 1. Standard paired `<think>...</think>` blocks (case-insensitive, repeatable).
/// 2. Orphan closing `</think>` with no preceding `<think>` (common when local chat templates
///    for Qwen3/DeepSeek-R1/`llama-server` inject `<think>\n` in the assistant prompt prefix):
///    excludes bytes `0..close_end`.
/// 3. Unclosed `<think>` (common on `finish_reason == "length"`): excludes to EOF and flags
///    `unclosed_think_tag = true`.
pub fn think_tag_excluded_ranges(text: &str) -> (Vec<(usize, usize)>, bool) {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut unclosed = false;
    let mut pos = 0usize;
    let mut seen_any_open = false;

    while pos < text.len() {
        let next_open = find_ascii_case_insensitive(text, "<think>", pos);
        let next_close = find_ascii_case_insensitive(text, "</think>", pos);

        match (next_open, next_close) {
            (None, None) => break,
            (None, Some(close_idx)) => {
                let close_end = close_idx + "</think>".len();
                if !seen_any_open && ranges.is_empty() {
                    ranges.push((0, close_end));
                }
                pos = close_end;
            }
            (Some(open_idx), Some(close_idx)) if close_idx < open_idx => {
                let close_end = close_idx + "</think>".len();
                if !seen_any_open && ranges.is_empty() {
                    ranges.push((0, close_end));
                }
                pos = close_end;
            }
            (Some(open_idx), _) => {
                seen_any_open = true;
                let after_open = open_idx + "<think>".len();
                if let Some(close_idx) = find_ascii_case_insensitive(text, "</think>", after_open) {
                    let close_end = close_idx + "</think>".len();
                    ranges.push((open_idx, close_end));
                    pos = close_end;
                } else {
                    ranges.push((open_idx, text.len()));
                    unclosed = true;
                    break;
                }
            }
        }
    }

    (ranges, unclosed)
}

/// Strip `<think>...</think>`, orphan leading `</think>`, and unclosed `<think>` spans from raw
/// assistant text, returning visible content and extracted reasoning separately.
pub fn strip_think_blocks(raw: &str) -> StrippedThinkText {
    let (ranges, unclosed) = think_tag_excluded_ranges(raw);
    if ranges.is_empty() {
        return StrippedThinkText {
            visible: raw.to_string(),
            reasoning: None,
            unclosed_think_tag: false,
        };
    }

    let mut visible = String::with_capacity(raw.len());
    let mut reasoning_parts: Vec<&str> = Vec::new();
    let mut cursor = 0usize;

    for (start, end) in ranges {
        if start > cursor {
            visible.push_str(&raw[cursor..start]);
        }
        let span = &raw[start..end];
        let inner = strip_outer_think_tags(span).trim();
        if !inner.is_empty() {
            reasoning_parts.push(inner);
        }
        cursor = end;
    }
    if cursor < raw.len() {
        visible.push_str(&raw[cursor..]);
    }

    let reasoning = if reasoning_parts.is_empty() {
        None
    } else {
        Some(reasoning_parts.join("\n\n"))
    };
    StrippedThinkText {
        visible: visible.trim_start_matches(['\r', '\n']).to_string(),
        reasoning,
        unclosed_think_tag: unclosed,
    }
}

fn strip_outer_think_tags(span: &str) -> &str {
    let mut s = span;
    if s.len() >= "<think>".len() && s[.."<think>".len()].eq_ignore_ascii_case("<think>") {
        s = &s["<think>".len()..];
    }
    if s.len() >= "</think>".len()
        && s[s.len() - "</think>".len()..].eq_ignore_ascii_case("</think>")
    {
        s = &s[..s.len() - "</think>".len()];
    }
    s
}

pub(crate) fn is_openai_reasoning_model(model: &str) -> bool {
    let low = model.trim().to_ascii_lowercase();
    let norm = low.strip_prefix("openai/").unwrap_or(&low);
    norm == "o1"
        || norm.starts_with("o1-")
        || norm.starts_with("o3")
        || norm.starts_with("o4")
        || (norm.starts_with("gpt-5") && !norm.starts_with("gpt-5-chat"))
}

pub(crate) fn is_gpt_oss_model(model: &str) -> bool {
    let low = model.trim().to_ascii_lowercase();
    let norm = low.strip_prefix("openai/").unwrap_or(&low);
    norm.starts_with("gpt-oss")
}

pub(crate) fn openai_model_supports_reasoning_effort(model: &str) -> bool {
    let low = model.trim().to_ascii_lowercase();
    let norm = low.strip_prefix("openai/").unwrap_or(&low);
    (is_openai_reasoning_model(norm)
        && !norm.starts_with("o1-mini")
        && !norm.starts_with("o1-preview"))
        || is_gpt_oss_model(norm)
}

pub(crate) struct OpenAiCompatRequestSpec<'a> {
    pub base_url: &'a str,
    pub eff_model: &'a str,
    pub max_tokens: Option<u32>,
    pub effort: Option<EffortLevel>,
    pub temperature: Option<f64>,
    pub seed: Option<u64>,
    pub reasoning_effort_mode: ReasoningEffortMode,
    pub max_tokens_param: MaxTokensParam,
    pub extra_body: Option<&'a BTreeMap<String, serde_json::Value>>,
    pub stream: bool,
    pub include_stream_usage: bool,
}

fn effort_str(effort: EffortLevel) -> &'static str {
    match effort {
        EffortLevel::Low => "low",
        EffortLevel::Medium => "medium",
        EffortLevel::High | EffortLevel::Max => "high",
    }
}

pub(crate) fn build_openai_compat_request_body(
    spec: &OpenAiCompatRequestSpec<'_>,
    messages: &[serde_json::Value],
) -> serde_json::Value {
    let mut body = serde_json::json!({
        "model": spec.eff_model,
        "messages": messages,
    });
    let base_low = spec.base_url.to_ascii_lowercase();
    let is_openai_host = base_low.contains("api.openai.com");
    let is_openrouter_host = base_low.contains("openrouter.ai");
    let is_oai_reasoning = is_openai_reasoning_model(spec.eff_model);

    let use_max_completion = match spec.max_tokens_param {
        MaxTokensParam::MaxCompletionTokens => true,
        MaxTokensParam::MaxTokens => false,
        MaxTokensParam::Auto => is_openai_host && is_oai_reasoning,
    };

    if is_openai_host && is_oai_reasoning {
        let floor: u32 = match spec.effort {
            Some(EffortLevel::Low) => 8_192,
            Some(EffortLevel::Medium) => 12_288,
            Some(EffortLevel::High) => 20_480,
            Some(EffortLevel::Max) => 32_768,
            None => 4_096,
        };
        let eff_max = spec.max_tokens.unwrap_or(4_096).max(floor);
        let key = if use_max_completion {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        body[key] = serde_json::json!(eff_max);
    } else if let Some(mt) = spec.max_tokens {
        let key = if use_max_completion {
            "max_completion_tokens"
        } else {
            "max_tokens"
        };
        body[key] = serde_json::json!(mt);
    }

    if let Some(e) = spec.effort {
        match spec.reasoning_effort_mode {
            ReasoningEffortMode::Openai => {
                body["reasoning_effort"] = serde_json::json!(effort_str(e));
            }
            ReasoningEffortMode::Openrouter => {
                body["reasoning"] = serde_json::json!({ "effort": effort_str(e) });
            }
            ReasoningEffortMode::None => {}
            ReasoningEffortMode::Auto => {
                if (is_openai_host && openai_model_supports_reasoning_effort(spec.eff_model))
                    || is_gpt_oss_model(spec.eff_model)
                {
                    body["reasoning_effort"] = serde_json::json!(effort_str(e));
                } else if is_openrouter_host {
                    body["reasoning"] = serde_json::json!({ "effort": effort_str(e) });
                }
            }
        }
    }

    if let Some(temp) = spec.temperature {
        body["temperature"] = serde_json::json!(temp);
    }
    if let Some(seed) = spec.seed {
        body["seed"] = serde_json::json!(seed);
    }
    if spec.stream {
        body["stream"] = serde_json::json!(true);
        if spec.include_stream_usage {
            body["stream_options"] = serde_json::json!({ "include_usage": true });
        }
    }
    if let Some(extra) = spec.extra_body
        && let Some(obj) = body.as_object_mut()
    {
        for (k, v) in extra {
            if k != "model" && k != "messages" {
                obj.insert(k.clone(), v.clone());
            }
        }
    }
    body
}

pub(crate) fn extract_openai_compat_usage(v: &serde_json::Value) -> Option<TokenUsage> {
    let u = v.get("usage")?.as_object()?;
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
    let reasoning = u
        .get("completion_tokens_details")
        .and_then(|d| d.get("reasoning_tokens"))
        .or_else(|| {
            u.get("output_tokens_details")
                .and_then(|d| d.get("reasoning_tokens"))
        })
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let usage = TokenUsage {
        input_tokens: prompt_toks.saturating_sub(cached),
        cache_write_tokens: 0,
        cache_read_tokens: cached,
        output_tokens: out,
        reasoning_tokens: reasoning,
    };
    if usage.is_zero() { None } else { Some(usage) }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct AccumulatedToolCall {
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Default)]
pub(crate) struct SseAccumulator {
    pub content: String,
    pub reasoning: String,
    pub model: Option<String>,
    pub finish_reason: Option<String>,
    pub usage: Option<TokenUsage>,
    pub tool_calls: BTreeMap<usize, AccumulatedToolCall>,
    pub done: bool,
}

impl SseAccumulator {
    pub(crate) fn feed_sse_line(&mut self, raw_line: &str) -> Result<()> {
        let line = raw_line.trim_end_matches(['\r', '\n']);
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') {
            return Ok(());
        }
        let Some(data) = trimmed.strip_prefix("data:").map(str::trim) else {
            return Ok(());
        };
        if data.is_empty() {
            return Ok(());
        }
        if data == "[DONE]" {
            self.done = true;
            return Ok(());
        }
        let v: serde_json::Value = serde_json::from_str(data)
            .with_context(|| format!("failed parsing SSE JSON frame: {data}"))?;
        if let Some(err_val) = v.get("error").filter(|e| !e.is_null()) {
            let msg = err_val
                .get("message")
                .and_then(|m| m.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| err_val.to_string());
            bail!("OpenAI-compat stream error: {msg}");
        }
        if let Some(m) = v
            .get("model")
            .and_then(|m| m.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            self.model = Some(m.to_string());
        }
        if let Some(u) = extract_openai_compat_usage(&v) {
            self.usage = Some(u);
        }
        if let Some(choice) = v
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|arr| arr.first())
        {
            if let Some(fr) = choice
                .get("finish_reason")
                .and_then(|x| x.as_str())
                .filter(|s| !s.trim().is_empty())
            {
                self.finish_reason = Some(fr.to_string());
            }
            if let Some(delta) = choice.get("delta") {
                if let Some(c) = delta.get("content").and_then(|x| x.as_str()) {
                    self.content.push_str(c);
                }
                if let Some(r) = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .and_then(|x| x.as_str())
                {
                    self.reasoning.push_str(r);
                }
                if let Some(tcs) = delta.get("tool_calls").and_then(|x| x.as_array()) {
                    for (pos, tc) in tcs.iter().enumerate() {
                        self.ingest_tool_call_delta(pos, tc);
                    }
                }
                if let Some(fc) = delta.get("function_call").filter(|x| x.is_object()) {
                    let entry = self.tool_calls.entry(usize::MAX).or_default();
                    if let Some(name) = fc
                        .get("name")
                        .and_then(|n| n.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        entry.name.push_str(name);
                    } else if entry.name.is_empty() {
                        entry.name = "function_call".to_string();
                    }
                    if let Some(args_delta) = fc.get("arguments").and_then(|a| a.as_str()) {
                        entry.arguments.push_str(args_delta);
                    }
                }
            }
        }
        Ok(())
    }

    fn ingest_tool_call_delta(&mut self, pos: usize, tc: &serde_json::Value) {
        let idx = tc
            .get("index")
            .and_then(|i| i.as_u64())
            .and_then(|i| usize::try_from(i).ok())
            .unwrap_or(pos);
        let entry = self.tool_calls.entry(idx).or_default();
        if let Some(id) = tc
            .get("id")
            .and_then(|s| s.as_str())
            .filter(|s| !s.is_empty())
        {
            entry.id = id.to_string();
        }
        let Some(func) = tc.get("function") else {
            return;
        };
        if let Some(name) = func
            .get("name")
            .and_then(|n| n.as_str())
            .filter(|s| !s.is_empty())
        {
            entry.name.push_str(name);
        }
        if let Some(args_delta) = func.get("arguments").and_then(|a| a.as_str()) {
            entry.arguments.push_str(args_delta);
        }
    }
}

pub(crate) struct OpenAiCompatCallParams<'a> {
    pub base_url: &'a str,
    pub model: &'a str,
    pub api_key_env: Option<&'a str>,
    pub max_tokens: Option<u32>,
    pub stream: bool,
    pub read_timeout_secs: u64,
    pub temperature: Option<f64>,
    pub seed: Option<u64>,
    pub reasoning_effort_mode: ReasoningEffortMode,
    pub max_tokens_param: MaxTokensParam,
    pub extra_body: Option<&'a BTreeMap<String, serde_json::Value>>,
    pub opts: &'a InvokeOptions,
}

async fn send_cancellable_request(
    req: reqwest::RequestBuilder,
    read_timeout: Duration,
    safe_url: &str,
    cancel_rx: &mut Option<watch::Receiver<bool>>,
) -> Result<reqwest::Response> {
    if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
        bail!("HTTP driver request to {safe_url} cancelled");
    }
    if let Some(crx) = cancel_rx.as_mut() {
        tokio::select! {
            res = tokio::time::timeout(read_timeout, req.send()) => match res {
                Ok(inner) => inner
                    .map_err(reqwest::Error::without_url)
                    .with_context(|| format!("HTTP request to {safe_url} failed")),
                Err(_) => bail!(
                    "HTTP response headers from {safe_url} timed out after {}s",
                    read_timeout.as_secs()
                ),
            },
            _ = wait_for_cancel(crx) => bail!("HTTP driver request to {safe_url} cancelled"),
        }
    } else {
        match tokio::time::timeout(read_timeout, req.send()).await {
            Ok(inner) => inner
                .map_err(reqwest::Error::without_url)
                .with_context(|| format!("HTTP request to {safe_url} failed")),
            Err(_) => bail!(
                "HTTP response headers from {safe_url} timed out after {}s",
                read_timeout.as_secs()
            ),
        }
    }
}

async fn read_bounded_http_body_with_timeout(
    resp: reqwest::Response,
    max_bytes: usize,
    read_timeout: Duration,
    safe_url: &str,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<Vec<u8>> {
    match tokio::time::timeout(
        read_timeout,
        read_bounded_http_body(resp, max_bytes, safe_url, cancel_rx),
    )
    .await
    {
        Ok(res) => res,
        Err(_) => bail!(
            "HTTP response body from {safe_url} timed out after {}s",
            read_timeout.as_secs()
        ),
    }
}

async fn read_sse_response(
    mut resp: reqwest::Response,
    read_timeout: Duration,
    safe_url: &str,
    mut cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<SseAccumulator> {
    let mut acc = SseAccumulator::default();
    let mut pending: Vec<u8> = Vec::new();
    let mut total_bytes = 0usize;

    loop {
        let next_chunk = if let Some(ref mut crx) = cancel_rx {
            tokio::select! {
                res = tokio::time::timeout(read_timeout, resp.chunk()) => match res {
                    Ok(Ok(c)) => c,
                    Ok(Err(e)) => return Err(e.without_url())
                        .with_context(|| format!("failed reading SSE chunk from {safe_url}")),
                    Err(_) => bail!("SSE stream from {safe_url} timed out after {}s idle", read_timeout.as_secs()),
                },
                _ = wait_for_cancel(crx) => bail!("HTTP driver stream from {safe_url} cancelled"),
            }
        } else {
            match tokio::time::timeout(read_timeout, resp.chunk()).await {
                Ok(Ok(c)) => c,
                Ok(Err(e)) => {
                    return Err(e.without_url())
                        .with_context(|| format!("failed reading SSE chunk from {safe_url}"));
                }
                Err(_) => bail!(
                    "SSE stream from {safe_url} timed out after {}s idle",
                    read_timeout.as_secs()
                ),
            }
        };

        let Some(chunk) = next_chunk else {
            break;
        };
        total_bytes = total_bytes.saturating_add(chunk.len());
        if total_bytes > MAX_HTTP_DRIVER_RESPONSE_BYTES {
            bail!(
                "SSE response stream from {safe_url} exceeded limit ({MAX_HTTP_DRIVER_RESPONSE_BYTES} bytes)"
            );
        }
        pending.extend_from_slice(&chunk);
        while let Some(nl_idx) = pending.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = pending.drain(..=nl_idx).collect();
            let line = String::from_utf8_lossy(&line_bytes);
            acc.feed_sse_line(&line)?;
            if acc.done {
                return Ok(acc);
            }
        }
    }

    if !pending.is_empty() {
        let line = String::from_utf8_lossy(&pending);
        acc.feed_sse_line(&line)?;
    }
    Ok(acc)
}

fn parse_nonstream_openai_compat(text: &str) -> Result<SseAccumulator> {
    let v: serde_json::Value = serde_json::from_str(text)?;
    let Some(choice) = v
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first())
    else {
        bail!("unexpected OpenAI-compat response shape: {text}");
    };
    let msg = choice.get("message").ok_or_else(|| {
        anyhow!("unexpected OpenAI-compat response shape (missing message): {text}")
    })?;

    let content = match msg.get("content") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Null) | None => String::new(),
        Some(_) => bail!("unexpected OpenAI-compat response shape (non-string content): {text}"),
    };
    let reasoning = msg
        .get("reasoning_content")
        .or_else(|| msg.get("reasoning"))
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string();
    let finish_reason = choice
        .get("finish_reason")
        .and_then(|x| x.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(str::to_string);

    let mut tool_calls = BTreeMap::new();
    if let Some(tcs) = msg.get("tool_calls").and_then(|x| x.as_array()) {
        for (idx, tc) in tcs.iter().enumerate() {
            let id = tc
                .get("id")
                .and_then(|s| s.as_str())
                .unwrap_or_default()
                .to_string();
            let name = tc
                .get("function")
                .and_then(|f| f.get("name"))
                .or_else(|| tc.get("name"))
                .and_then(|n| n.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("tool_call")
                .to_string();
            let arguments = tc
                .get("function")
                .and_then(|f| f.get("arguments"))
                .and_then(|a| {
                    a.as_str()
                        .map(str::to_string)
                        .or_else(|| Some(a.to_string()))
                })
                .unwrap_or_default();
            tool_calls.insert(
                idx,
                AccumulatedToolCall {
                    id,
                    name,
                    arguments,
                },
            );
        }
    }
    if let Some(fc) = msg.get("function_call").filter(|x| x.is_object()) {
        let name = fc
            .get("name")
            .and_then(|n| n.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("function_call")
            .to_string();
        let arguments = fc
            .get("arguments")
            .and_then(|a| {
                a.as_str()
                    .map(str::to_string)
                    .or_else(|| Some(a.to_string()))
            })
            .unwrap_or_default();
        tool_calls.insert(
            tool_calls.len(),
            AccumulatedToolCall {
                id: String::new(),
                name,
                arguments,
            },
        );
    }

    Ok(SseAccumulator {
        content,
        reasoning,
        model: v
            .get("model")
            .and_then(|m| m.as_str())
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string),
        finish_reason,
        usage: extract_openai_compat_usage(&v),
        tool_calls,
        done: true,
    })
}

fn finalize_openai_compat_invocation(
    acc: SseAccumulator,
    eff_model: String,
    custom_sp: bool,
    has_sp: bool,
    role: DriverRole,
    started: Instant,
) -> DriverInvocation {
    let stripped = strip_think_blocks(&acc.content);
    let mut reasoning_parts: Vec<String> = Vec::new();
    if !acc.reasoning.trim().is_empty() {
        reasoning_parts.push(acc.reasoning.trim().to_string());
    }
    if let Some(r) = stripped.reasoning {
        reasoning_parts.push(r);
    }
    let reasoning_text = if reasoning_parts.is_empty() {
        None
    } else {
        Some(reasoning_parts.join("\n\n"))
    };

    let mut policy_flags = if custom_sp {
        vec!["custom_system_prompt".into()]
    } else if has_sp {
        vec!["referee_system_prompt".into()]
    } else {
        Vec::new()
    };
    let mut warnings = Vec::new();

    if stripped.unclosed_think_tag {
        policy_flags.push("unclosed_think_tag".into());
        warnings.push(
            "OpenAI-compat response contained an unclosed `<think>` tag (stripped to EOF)".into(),
        );
    }

    let requests: Vec<TokenUsage> = acc.usage.into_iter().collect();
    if acc
        .finish_reason
        .as_deref()
        .is_some_and(|fr| fr.eq_ignore_ascii_case("length"))
    {
        policy_flags.push("truncated_max_tokens".into());
        let (out_toks, reason_toks) = requests
            .first()
            .map(|u| (u.output_tokens, u.reasoning_tokens))
            .unwrap_or((0, 0));
        warnings.push(format!(
            "OpenAI-compat response truncated at token limit (`finish_reason = \"length\"`, output_tokens={out_toks}, reasoning_tokens={reason_toks})"
        ));
    }

    let mut executed_tool_calls: Vec<String> = Vec::new();
    for tc in acc.tool_calls.values() {
        let name = tc.name.trim();
        if !name.is_empty() && !executed_tool_calls.iter().any(|existing| existing == name) {
            executed_tool_calls.push(name.to_string());
        }
    }
    if role == DriverRole::Referee && !executed_tool_calls.is_empty() {
        policy_flags.push("referee_tool_call_detected".into());
        warnings.push(format!(
            "blind referee emitted HTTP tool_calls despite no-tool instructions: {}",
            executed_tool_calls.join(", ")
        ));
    }

    DriverInvocation {
        text: stripped.visible,
        requests,
        model: acc.model.or(Some(eff_model)),
        harness: "api:openai_compat".into(),
        wall_ms: started.elapsed().as_millis() as u64,
        warnings,
        policy_flags,
        finish_reason: acc.finish_reason,
        executed_tool_calls,
        denied_tool_calls: Vec::new(),
        reasoning_text,
        #[cfg(test)]
        raw_stdout: None,
    }
}

pub(crate) async fn invoke_openai_compat_chat_raw(
    params: &OpenAiCompatCallParams<'_>,
    messages: &[serde_json::Value],
    tools: Option<&[serde_json::Value]>,
    mut cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<(SseAccumulator, String, bool)> {
    let url = format!("{}/chat/completions", params.base_url.trim_end_matches('/'));
    let safe_url = redact_url_for_display(&url);
    let is_loopback = is_loopback_http_url(&url);
    let read_timeout = Duration::from_secs(params.read_timeout_secs.max(1));
    let request_timeout = if params.stream {
        read_timeout
    } else {
        Duration::from_secs(
            params
                .read_timeout_secs
                .max(OPENAI_COMPAT_NONSTREAM_TOTAL_TIMEOUT_SECS),
        )
    };
    let client = if params.stream {
        let mut builder = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(read_timeout)
            .redirect(reqwest::redirect::Policy::none());
        if is_loopback {
            builder = builder.no_proxy();
        }
        builder
            .build()
            .context("failed to build streaming HTTP driver client")?
    } else {
        http_driver_client(request_timeout, is_loopback)?
    };

    let bearer_key = match params.api_key_env.map(str::trim).filter(|s| !s.is_empty()) {
        Some(env_name) => Some(std::env::var(env_name).with_context(|| {
            format!("environment variable `{env_name}` not set for OpenAI-compat driver")
        })?),
        None => None,
    };

    let eff_model = params
        .opts
        .model
        .as_deref()
        .unwrap_or(params.model)
        .to_string();

    let mut req_spec = OpenAiCompatRequestSpec {
        base_url: params.base_url,
        eff_model: &eff_model,
        max_tokens: params.max_tokens,
        effort: params.opts.effort,
        temperature: params.temperature,
        seed: params.seed,
        reasoning_effort_mode: params.reasoning_effort_mode,
        max_tokens_param: params.max_tokens_param,
        extra_body: params.extra_body,
        stream: params.stream,
        include_stream_usage: params.stream,
    };
    let mut use_tools = tools.is_some_and(|t| !t.is_empty());
    let mut tools_fallback = false;

    let send_once = |spec: &OpenAiCompatRequestSpec<'_>, include_tools: bool| {
        let mut body = build_openai_compat_request_body(spec, messages);
        if include_tools
            && let Some(t) = tools
            && !t.is_empty()
            && let Some(obj) = body.as_object_mut()
        {
            obj.insert("tools".into(), serde_json::json!(t));
            obj.insert("tool_choice".into(), serde_json::json!("auto"));
        }
        let mut req = client.post(&url);
        if let Some(ref key) = bearer_key {
            req = req.bearer_auth(key);
        }
        req.json(&body)
    };

    let mut resp = send_cancellable_request(
        send_once(&req_spec, use_tools),
        request_timeout,
        &safe_url,
        &mut cancel_rx,
    )
    .await?;

    for _ in 0..2 {
        if !matches!(resp.status().as_u16(), 400 | 422) {
            break;
        }
        let status = resp.status();
        let err_bytes = read_bounded_http_body_with_timeout(
            resp,
            256 * 1024,
            request_timeout,
            &safe_url,
            cancel_rx.clone(),
        )
        .await
        .unwrap_or_default();
        let err_text = String::from_utf8_lossy(&err_bytes);
        let low = err_text.to_ascii_lowercase();
        if params.stream
            && req_spec.include_stream_usage
            && (low.contains("stream_options") || low.contains("include_usage"))
        {
            req_spec.include_stream_usage = false;
            resp = send_cancellable_request(
                send_once(&req_spec, use_tools),
                request_timeout,
                &safe_url,
                &mut cancel_rx,
            )
            .await?;
        } else if use_tools && (low.contains("tool") || low.contains("function")) {
            use_tools = false;
            tools_fallback = true;
            resp = send_cancellable_request(
                send_once(&req_spec, false),
                request_timeout,
                &safe_url,
                &mut cancel_rx,
            )
            .await?;
        } else {
            bail!("HTTP {status} from {safe_url}: {err_text}");
        }
    }

    if !resp.status().is_success() {
        let status = resp.status();
        let err_bytes = read_bounded_http_body_with_timeout(
            resp,
            256 * 1024,
            request_timeout,
            &safe_url,
            cancel_rx,
        )
        .await
        .unwrap_or_default();
        let err_text = String::from_utf8_lossy(&err_bytes);
        bail!("HTTP {status} from {safe_url}: {err_text}");
    }

    let is_sse = params.stream
        && resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .is_none_or(|ct| !ct.to_ascii_lowercase().contains("application/json"));

    let acc = if is_sse {
        read_sse_response(resp, read_timeout, &safe_url, cancel_rx).await?
    } else {
        let bytes = read_bounded_http_body_with_timeout(
            resp,
            MAX_HTTP_DRIVER_RESPONSE_BYTES,
            request_timeout,
            &safe_url,
            cancel_rx,
        )
        .await?;
        let text = String::from_utf8_lossy(&bytes);
        parse_nonstream_openai_compat(&text)?
    };
    Ok((acc, eff_model, tools_fallback))
}

pub(crate) async fn invoke_openai_compat_endpoint(
    params: OpenAiCompatCallParams<'_>,
    prompt: &str,
    cancel_rx: Option<watch::Receiver<bool>>,
    started: Instant,
) -> Result<DriverInvocation> {
    let eff_sp = effective_system_prompt(params.opts);
    let custom_sp = params
        .opts
        .system_prompt
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty());

    let mut messages = Vec::new();
    if let Some(sp) = eff_sp {
        messages.push(serde_json::json!({ "role": "system", "content": sp }));
    }
    messages.push(serde_json::json!({ "role": "user", "content": prompt }));

    let (acc, eff_model, _) =
        invoke_openai_compat_chat_raw(&params, &messages, None, cancel_rx).await?;
    Ok(finalize_openai_compat_invocation(
        acc,
        eff_model,
        custom_sp,
        eff_sp.is_some(),
        params.opts.role,
        started,
    ))
}
