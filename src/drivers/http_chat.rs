//! Multi-turn HTTP chat with native tool calling for OpenAI-compatible and Anthropic endpoints.
//!
//! Built directly on top of `src/drivers/openai_compat.rs` (reusing SSE streaming, idle timeouts,
//! `reasoning_content` / `<think>` stripping, `finish_reason`, and `extra_body` with zero
//! duplication) plus Anthropic `tool_use` / `tool_result` blocks.

use super::openai_compat::{
    DEFAULT_OPENAI_COMPAT_READ_TIMEOUT_SECS, OpenAiCompatCallParams, invoke_openai_compat_chat_raw,
    strip_think_blocks,
};
use super::{
    DriverConfig, HTTP_DRIVER_REQUEST_TIMEOUT, InvokeOptions, anthropic_thinking_budget,
    enforce_driver_billing_policy, extract_claude_usage, http_driver_client, is_loopback_http_url,
    send_and_read_text_cancellable,
};
use crate::model::TokenUsage;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    System,
    User,
    Assistant,
    Tool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatToolDef {
    pub name: String,
    pub description: String,
    pub parameters: serde_json::Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
    pub raw_arguments: String,
}

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
    pub tool_calls: Vec<ChatToolCall>,
    pub tool_call_id: Option<String>,
    pub tool_name: Option<String>,
    /// Verbatim provider-specific assistant blocks (e.g. Anthropic `thinking` with cryptographic
    /// `signature` and `redacted_thinking`) that must be echoed before `tool_use` on turn >= 2.
    pub provider_blocks: Vec<serde_json::Value>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::System,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            provider_blocks: Vec::new(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: None,
            tool_name: None,
            provider_blocks: Vec::new(),
        }
    }

    pub fn assistant_with_blocks(
        content: impl Into<String>,
        tool_calls: Vec<ChatToolCall>,
        provider_blocks: Vec<serde_json::Value>,
    ) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: content.into(),
            tool_calls,
            tool_call_id: None,
            tool_name: None,
            provider_blocks,
        }
    }

    pub fn tool_result(
        tool_call_id: impl Into<String>,
        tool_name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: ChatRole::Tool,
            content: content.into(),
            tool_calls: Vec::new(),
            tool_call_id: Some(tool_call_id.into()),
            tool_name: Some(tool_name.into()),
            provider_blocks: Vec::new(),
        }
    }

    pub fn approx_bytes(&self) -> usize {
        self.content.len()
            + self
                .tool_calls
                .iter()
                .map(|c| c.name.len() + c.raw_arguments.len() + 32)
                .sum::<usize>()
            + self
                .provider_blocks
                .iter()
                .map(|b| b.to_string().len())
                .sum::<usize>()
    }
}

#[derive(Debug, Clone)]
pub struct ChatTurnResponse {
    pub content: String,
    pub reasoning_text: Option<String>,
    pub provider_blocks: Vec<serde_json::Value>,
    pub tool_calls: Vec<ChatToolCall>,
    pub finish_reason: Option<String>,
    pub usage: Option<TokenUsage>,
    pub model: Option<String>,
    pub harness: String,
    pub warnings: Vec<String>,
    pub policy_flags: Vec<String>,
    pub native_tools_rejected: bool,
}

fn serialize_openai_messages(messages: &[ChatMessage]) -> Vec<serde_json::Value> {
    let mut out = Vec::with_capacity(messages.len());
    for m in messages {
        match m.role {
            ChatRole::System => {
                out.push(serde_json::json!({ "role": "system", "content": m.content }));
            }
            ChatRole::User => {
                out.push(serde_json::json!({ "role": "user", "content": m.content }));
            }
            ChatRole::Assistant => {
                if m.tool_calls.is_empty() {
                    out.push(serde_json::json!({ "role": "assistant", "content": m.content }));
                } else {
                    let tcs: Vec<serde_json::Value> = m
                        .tool_calls
                        .iter()
                        .map(|tc| {
                            serde_json::json!({
                                "id": tc.id,
                                "type": "function",
                                "function": {
                                    "name": tc.name,
                                    "arguments": if tc.raw_arguments.is_empty() {
                                        tc.arguments.to_string()
                                    } else {
                                        tc.raw_arguments.clone()
                                    }
                                }
                            })
                        })
                        .collect();
                    let content_val = if m.content.is_empty() {
                        serde_json::Value::Null
                    } else {
                        serde_json::Value::String(m.content.clone())
                    };
                    out.push(serde_json::json!({
                        "role": "assistant",
                        "content": content_val,
                        "tool_calls": tcs,
                    }));
                }
            }
            ChatRole::Tool => {
                out.push(serde_json::json!({
                    "role": "tool",
                    "tool_call_id": m.tool_call_id.as_deref().unwrap_or("call_0"),
                    "content": m.content,
                }));
            }
        }
    }
    out
}

fn serialize_openai_tools(tools: &[ChatToolDef]) -> Vec<serde_json::Value> {
    tools
        .iter()
        .map(|t| {
            serde_json::json!({
                "type": "function",
                "function": {
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                }
            })
        })
        .collect()
}

fn parse_tool_arguments(raw: &str) -> serde_json::Value {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return serde_json::json!({});
    }
    serde_json::from_str(trimmed).unwrap_or_else(|_| serde_json::json!({ "_raw": trimmed }))
}

/// Invoke one turn of multi-turn HTTP chat (with optional native tool definitions) on an
/// `OpenAiCompat` or `Anthropic` driver.
pub async fn invoke_http_chat_turn(
    driver: &DriverConfig,
    messages: &[ChatMessage],
    tools: &[ChatToolDef],
    opts: &InvokeOptions,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<ChatTurnResponse> {
    enforce_driver_billing_policy(driver, opts.allow_api_billing)?;

    match driver {
        DriverConfig::OpenAiCompat {
            base_url,
            api_key_env,
            model,
            max_tokens,
            stream,
            read_timeout_secs,
            temperature,
            seed,
            reasoning_effort_mode,
            max_tokens_param,
            extra_body,
            ..
        } => {
            let eff_model_default = if model.trim().is_empty() {
                "default"
            } else {
                model.as_str()
            };
            let params = OpenAiCompatCallParams {
                base_url,
                model: eff_model_default,
                api_key_env: api_key_env.as_deref(),
                max_tokens: *max_tokens,
                stream: stream.unwrap_or(true),
                read_timeout_secs: read_timeout_secs
                    .unwrap_or(DEFAULT_OPENAI_COMPAT_READ_TIMEOUT_SECS),
                temperature: *temperature,
                seed: *seed,
                reasoning_effort_mode: reasoning_effort_mode.unwrap_or_default(),
                max_tokens_param: max_tokens_param.unwrap_or_default(),
                extra_body: extra_body.as_ref(),
                opts,
            };
            let oai_msgs = serialize_openai_messages(messages);
            let oai_tools = serialize_openai_tools(tools);
            let tools_slice = (!oai_tools.is_empty()).then_some(oai_tools.as_slice());

            let (acc, eff_model, tools_fallback) =
                invoke_openai_compat_chat_raw(&params, &oai_msgs, tools_slice, cancel_rx).await?;
            let stripped = strip_think_blocks(&acc.content);
            let mut reasoning_parts = Vec::new();
            if !acc.reasoning.trim().is_empty() {
                reasoning_parts.push(acc.reasoning.trim().to_string());
            }
            if let Some(r) = stripped.reasoning {
                reasoning_parts.push(r);
            }
            let reasoning_text =
                (!reasoning_parts.is_empty()).then(|| reasoning_parts.join("\n\n"));

            let mut warnings = Vec::new();
            let mut policy_flags = vec!["native_http_worker".to_string()];
            if tools_fallback {
                policy_flags.push("native_tools_fallback".to_string());
                warnings.push(
                    "OpenAI-compat endpoint rejected native `tools`; falling back to fenced `autocrank-tool` blocks"
                        .into(),
                );
            }
            if stripped.unclosed_think_tag {
                policy_flags.push("unclosed_think_tag".into());
                warnings.push("OpenAI-compat turn had an unclosed `<think>` tag".into());
            }
            if acc
                .finish_reason
                .as_deref()
                .is_some_and(|fr| fr.eq_ignore_ascii_case("length"))
            {
                policy_flags.push("truncated_max_tokens".into());
            }

            let tool_calls: Vec<ChatToolCall> = acc
                .tool_calls
                .into_iter()
                .enumerate()
                .filter_map(|(pos, (_, tc))| {
                    let name = tc.name.trim().to_string();
                    if name.is_empty() {
                        return None;
                    }
                    let id = if tc.id.trim().is_empty() {
                        format!("call_{pos}")
                    } else {
                        tc.id
                    };
                    let arguments = parse_tool_arguments(&tc.arguments);
                    Some(ChatToolCall {
                        id,
                        name,
                        arguments,
                        raw_arguments: tc.arguments,
                    })
                })
                .collect();

            Ok(ChatTurnResponse {
                content: stripped.visible,
                reasoning_text,
                provider_blocks: Vec::new(),
                tool_calls,
                finish_reason: acc.finish_reason,
                usage: acc.usage,
                model: acc.model.or(Some(eff_model)),
                harness: "api:openai_compat".into(),
                warnings,
                policy_flags,
                native_tools_rejected: tools_fallback,
            })
        }
        DriverConfig::Anthropic {
            api_key_env,
            model,
            max_tokens,
            ..
        } => {
            invoke_anthropic_chat_turn(
                AnthropicChatParams {
                    api_key_env,
                    default_model: model,
                    max_tokens: *max_tokens,
                    messages,
                    tools,
                    opts,
                },
                cancel_rx,
            )
            .await
        }
        DriverConfig::Cli { .. } => {
            bail!("`invoke_http_chat_turn` only supports `openai_compat` and `anthropic` drivers")
        }
    }
}

struct AnthropicChatParams<'a> {
    api_key_env: &'a str,
    default_model: &'a str,
    max_tokens: u32,
    messages: &'a [ChatMessage],
    tools: &'a [ChatToolDef],
    opts: &'a InvokeOptions,
}

fn serialize_anthropic_messages(messages: &[ChatMessage]) -> (Vec<String>, Vec<serde_json::Value>) {
    let mut system_parts = Vec::new();
    let mut anth_msgs: Vec<serde_json::Value> = Vec::new();
    let mut i = 0usize;
    while i < messages.len() {
        let m = &messages[i];
        match m.role {
            ChatRole::System => {
                if !m.content.trim().is_empty() {
                    system_parts.push(m.content.clone());
                }
                i += 1;
            }
            ChatRole::User => {
                anth_msgs.push(serde_json::json!({ "role": "user", "content": m.content }));
                i += 1;
            }
            ChatRole::Assistant => {
                let mut blocks = Vec::new();
                // Emit verbatim thinking / redacted_thinking blocks FIRST before text/tool_use
                // as required by Anthropic's extended thinking + tool-use contract.
                for pb in &m.provider_blocks {
                    blocks.push(pb.clone());
                }
                if !m.content.trim().is_empty() {
                    blocks.push(serde_json::json!({ "type": "text", "text": m.content }));
                }
                for tc in &m.tool_calls {
                    blocks.push(serde_json::json!({
                        "type": "tool_use",
                        "id": tc.id,
                        "name": tc.name,
                        "input": tc.arguments,
                    }));
                }
                anth_msgs.push(serde_json::json!({ "role": "assistant", "content": blocks }));
                i += 1;
            }
            ChatRole::Tool => {
                // Coalesce consecutive tool results into one user message as Anthropic requires.
                let mut blocks = Vec::new();
                while i < messages.len() && messages[i].role == ChatRole::Tool {
                    let tm = &messages[i];
                    blocks.push(serde_json::json!({
                        "type": "tool_result",
                        "tool_use_id": tm.tool_call_id.as_deref().unwrap_or("call_0"),
                        "content": tm.content,
                    }));
                    i += 1;
                }
                anth_msgs.push(serde_json::json!({ "role": "user", "content": blocks }));
            }
        }
    }
    (system_parts, anth_msgs)
}

async fn invoke_anthropic_chat_turn(
    params: AnthropicChatParams<'_>,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<ChatTurnResponse> {
    let AnthropicChatParams {
        api_key_env,
        default_model,
        max_tokens,
        messages,
        tools,
        opts,
    } = params;
    let key = std::env::var(api_key_env)
        .with_context(|| format!("environment variable `{api_key_env}` not set"))?;
    let eff_model = opts.model.as_deref().unwrap_or(default_model).to_string();
    let url = "https://api.anthropic.com/v1/messages";
    let client = http_driver_client(HTTP_DRIVER_REQUEST_TIMEOUT, is_loopback_http_url(url))?;

    let (system_parts, anth_msgs) = serialize_anthropic_messages(messages);

    let base_max = max_tokens.max(4_096);
    let mut body = serde_json::json!({
        "model": eff_model,
        "max_tokens": base_max,
        "messages": anth_msgs,
    });
    if !system_parts.is_empty() {
        body["system"] = serde_json::json!(system_parts.join("\n\n"));
    }
    if !tools.is_empty() {
        let anth_tools: Vec<serde_json::Value> = tools
            .iter()
            .map(|t| {
                serde_json::json!({
                    "name": t.name,
                    "description": t.description,
                    "input_schema": t.parameters,
                })
            })
            .collect();
        body["tools"] = serde_json::json!(anth_tools);
    }
    if let Some(budget) = anthropic_thinking_budget(opts.effort) {
        let eff_max = base_max.max(budget + 4_096);
        body["max_tokens"] = serde_json::json!(eff_max);
        body["thinking"] = serde_json::json!({ "type": "enabled", "budget_tokens": budget });
    }

    let req = client
        .post(url)
        .header("x-api-key", key)
        .header("anthropic-version", "2023-06-01")
        .json(&body);
    let (status, text) = send_and_read_text_cancellable(req, "Anthropic API", cancel_rx).await?;
    if !status.is_success() {
        bail!("HTTP {status} from Anthropic API: {text}");
    }
    let v: serde_json::Value = serde_json::from_str(&text)?;
    let mut out_text = String::new();
    let mut tool_calls = Vec::new();
    let mut reasoning_parts = Vec::new();
    let mut provider_blocks = Vec::new();
    if let Some(arr) = v.get("content").and_then(|c| c.as_array()) {
        for block in arr {
            match block.get("type").and_then(|t| t.as_str()) {
                Some("text") => {
                    if let Some(t) = block.get("text").and_then(|x| x.as_str()) {
                        if !out_text.is_empty() {
                            out_text.push('\n');
                        }
                        out_text.push_str(t);
                    }
                }
                Some("thinking") => {
                    provider_blocks.push(block.clone());
                    if let Some(t) = block.get("thinking").and_then(|x| x.as_str()) {
                        reasoning_parts.push(t.to_string());
                    }
                }
                Some("redacted_thinking") => {
                    provider_blocks.push(block.clone());
                }
                Some("tool_use") => {
                    let id = block
                        .get("id")
                        .and_then(|x| x.as_str())
                        .unwrap_or("tool_0")
                        .to_string();
                    let name = block
                        .get("name")
                        .and_then(|x| x.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let input = block
                        .get("input")
                        .cloned()
                        .unwrap_or_else(|| serde_json::json!({}));
                    let raw_arguments = input.to_string();
                    if !name.is_empty() {
                        tool_calls.push(ChatToolCall {
                            id,
                            name,
                            arguments: input,
                            raw_arguments,
                        });
                    }
                }
                _ => {}
            }
        }
    }

    let usage = extract_claude_usage(&v);
    let finish_reason = v.get("stop_reason").and_then(|x| x.as_str()).map(|sr| {
        if sr.eq_ignore_ascii_case("max_tokens") {
            "length".to_string()
        } else {
            sr.to_string()
        }
    });
    let mut policy_flags = vec!["native_http_worker".to_string()];
    if finish_reason.as_deref() == Some("length") {
        policy_flags.push("truncated_max_tokens".to_string());
    }
    let model = v
        .get("model")
        .and_then(|m| m.as_str())
        .map(str::to_string)
        .or(Some(eff_model));

    Ok(ChatTurnResponse {
        content: out_text,
        reasoning_text: (!reasoning_parts.is_empty()).then(|| reasoning_parts.join("\n\n")),
        provider_blocks,
        tool_calls,
        finish_reason,
        usage,
        model,
        harness: "api:anthropic".into(),
        warnings: Vec::new(),
        policy_flags,
        native_tools_rejected: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn anthropic_serializer_preserves_thinking_signatures_and_redacted_blocks_before_tool_use() {
        let thinking = serde_json::json!({
            "type": "thinking",
            "thinking": "Check bound first.",
            "signature": "sig_abc123"
        });
        let redacted = serde_json::json!({
            "type": "redacted_thinking",
            "data": "opaque_blob"
        });
        let msgs = vec![
            ChatMessage::system("System"),
            ChatMessage::user("Prove it"),
            ChatMessage::assistant_with_blocks(
                "Editing now.",
                vec![ChatToolCall {
                    id: "toolu_1".into(),
                    name: "patch_card".into(),
                    arguments: serde_json::json!({"proof": "QED"}),
                    raw_arguments: "{\"proof\":\"QED\"}".into(),
                }],
                vec![thinking.clone(), redacted.clone()],
            ),
            ChatMessage::tool_result("toolu_1", "patch_card", "Updated Proof"),
        ];
        let (sys, anth) = serialize_anthropic_messages(&msgs);
        assert_eq!(sys, vec!["System"]);
        assert_eq!(anth.len(), 3);
        let blocks = anth[1]["content"].as_array().expect("assistant blocks");
        assert_eq!(blocks.len(), 4);
        assert_eq!(blocks[0], thinking);
        assert_eq!(blocks[1], redacted);
        assert_eq!(blocks[2]["type"], "text");
        assert_eq!(blocks[3]["type"], "tool_use");
        assert_eq!(blocks[3]["id"], "toolu_1");
    }
}
