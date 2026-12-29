use super::eval::{
    MIN_STEP_TIMEOUT_FOR_EVAL_SECS, REFEREE_EVAL_PROFILE, RefereeEvalLoopOutcome,
    RefereeEvalLoopParams, run_referee_eval_loop,
};
use super::{
    AuditCorpus, ContextBudgetReport, MAX_QUOTE_RETRY_CORPUS_BYTES, ParsedRefereeOutput,
    QUOTE_RETRY_MAX_SECS, QUOTE_RETRY_MIN_REMAINING_SECS, TruncatedPacketItem,
    compose_referee_packet_with_budget, parse_referee_output_strict, verify_anchored_quotes,
};
use crate::drivers::{
    DriverConfig, DriverInvocation, DriverRole, InvokeOptions, infer_model_family,
    invoke_driver_with_options_streaming,
};
use crate::merkle::{current_check_file_hashes, evaluate_workspace};
use crate::model::*;
use crate::prechecks::{PrecheckReport, run_referee_prechecks};
use crate::workspace::Workspace;
use anyhow::{Result, anyhow, bail};
use chrono::Utc;
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, watch};

/// Structured runtime failure carried by blind audit commands so `--json` callers can emit
/// a single structured error envelope with full timing, token, retry, and tool telemetry.
#[derive(Debug)]
pub struct BlindAuditFailure {
    pub error_kind: &'static str,
    pub message: String,
    pub invocation: Option<DriverInvocation>,
    pub eval_runtime_backend: Option<String>,
    pub eval_rounds: usize,
    pub eval_executions: usize,
    pub truncated_items: Vec<TruncatedPacketItem>,
}

impl std::fmt::Display for BlindAuditFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for BlindAuditFailure {}

/// Parsed outcome of `invoke_referee_with_retry*` so callers can log token telemetry on malformed
/// outputs without turning parse failures into mathematical `GAP` verdicts in `.evidence/`.
#[derive(Debug)]
pub enum RefereeInvokeResult {
    Parsed {
        verdict: RefereeVerdict,
        notes: String,
        abstain_reason: Option<String>,
        unanchored_quote: bool,
        proof_audit: Option<SubcheckStatus>,
        check_audit: Option<SubcheckStatus>,
        excerpt_coverage: Option<SubcheckStatus>,
        invocation: DriverInvocation,
    },
    ParseFailed {
        raw_text: String,
        invocation: DriverInvocation,
    },
    /// Blind referee executed an external tool (hard isolation violation); abort immediately
    /// without running retries or writing `.evidence/`.
    PolicyBreach { invocation: DriverInvocation },
    /// Model stopped with `finish_reason == "length"` (`truncated_max_tokens`); fail closed
    /// immediately without burning a futile retry under the same token cap.
    LengthTruncated { invocation: DriverInvocation },
    /// Call #1 completed (consuming tokens/cost), but the follow-up retry was cancelled or failed.
    /// Returning Call #1's invocation lets callers persist `.ledger/runs/` telemetry before surfacing
    /// cancellation or the retry error.
    RetryAborted {
        invocation: DriverInvocation,
        cancelled: bool,
        error: String,
    },
}

/// Parameters for `invoke_referee_with_retry_streaming`.
pub struct RefereeRetryParams<'a> {
    pub driver: &'a DriverConfig,
    pub prompt: &'a str,
    pub cwd: &'a Path,
    pub opts: &'a InvokeOptions,
    pub corpus: Option<&'a AuditCorpus>,
    pub step_timeout: Option<Duration>,
    pub log_tx: Option<&'a broadcast::Sender<String>>,
    pub cancel_rx: Option<watch::Receiver<bool>>,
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
    invoke_referee_with_retry_streaming(RefereeRetryParams {
        driver,
        prompt,
        cwd,
        opts,
        corpus: None,
        step_timeout: None,
        log_tx: None,
        cancel_rx: None,
    })
    .await
}

pub(super) fn is_cancelled(cancel_rx: Option<&watch::Receiver<bool>>) -> bool {
    cancel_rx.is_some_and(|rx| *rx.borrow())
}

/// Compute remaining timeout for a single repair retry, returning `None` when the remaining step
/// budget is below `min_rem_secs`.
pub(super) fn compute_retry_timeout(
    step_timeout: Option<Duration>,
    started: Instant,
    min_rem_secs: u64,
    max_secs: u64,
) -> Option<Duration> {
    match step_timeout {
        Some(total) => {
            let rem = total.saturating_sub(started.elapsed());
            if rem < Duration::from_secs(min_rem_secs) {
                None
            } else {
                Some(rem.min(Duration::from_secs(max_secs)))
            }
        }
        None => Some(Duration::from_secs(max_secs)),
    }
}

/// Parameters for a single-shot blind referee driver invocation (shared by manuscript slot audits
/// and whole-manuscript seam audits).
pub(crate) struct BlindAuditInvokeParams<'a> {
    pub driver_name: &'a str,
    pub driver: &'a DriverConfig,
    pub prompt: &'a str,
    pub system_prompt: &'a str,
    pub cwd: &'a Path,
    pub model: Option<String>,
    pub effort: EffortLevel,
    pub step_timeout: Option<Duration>,
    pub timeout_label: &'a str,
    pub log_tx: Option<&'a broadcast::Sender<String>>,
    pub cancel_rx: Option<watch::Receiver<bool>>,
    pub allow_api_billing: bool,
}

/// Run a single blind referee call (`DriverRole::Referee`, `no_session_persistence: true`,
/// `cook_worker: true`) with uniform timeout and cancellation handling. Returns `Ok(None)` when
/// cancelled before or during the driver invocation.
pub(crate) async fn invoke_blind_referee_once(
    params: BlindAuditInvokeParams<'_>,
) -> Result<Option<DriverInvocation>> {
    if is_cancelled(params.cancel_rx.as_ref()) {
        return Ok(None);
    }
    let invoke_opts = InvokeOptions {
        role: DriverRole::Referee,
        model: params.model,
        effort: Some(params.effort),
        no_session_persistence: true,
        cook_worker: true,
        system_prompt: Some(params.system_prompt.into()),
        allow_prompt_caching: false,
        allow_api_billing: params.allow_api_billing,
    };
    let timeout = params.step_timeout.unwrap_or(Duration::from_secs(900));
    let inv_res = tokio::time::timeout(
        timeout,
        invoke_driver_with_options_streaming(
            params.driver,
            params.prompt,
            params.cwd,
            &invoke_opts,
            params.log_tx,
            params.cancel_rx.clone(),
        ),
    )
    .await;
    if is_cancelled(params.cancel_rx.as_ref()) {
        return Ok(None);
    }
    let inv = inv_res.map_err(|_| {
        anyhow!(
            "{} referee `{}` timed out after {}s",
            params.timeout_label,
            params.driver_name,
            timeout.as_secs()
        )
    })??;
    Ok(Some(inv))
}

pub(crate) enum BlindAuditRepairOutcome<T> {
    Cancelled {
        invocation: Option<DriverInvocation>,
    },
    Parsed {
        parsed: T,
        invocation: DriverInvocation,
    },
    ParseFailed {
        ledger_outcome: &'static str,
        error: anyhow::Error,
        invocation: DriverInvocation,
    },
}

/// Run a blind referee call with at most one lightweight `EffortLevel::Low` format-repair retry
/// when the first response fails deterministic verdict parsing. Shared across statement fidelity,
/// manuscript slot audits, and whole-manuscript seam audits.
pub(crate) async fn invoke_blind_audit_with_repair<T, P, R>(
    params: BlindAuditInvokeParams<'_>,
    mut parse: P,
    mut build_repair_prompt: R,
) -> Result<BlindAuditRepairOutcome<T>>
where
    P: FnMut(&str) -> Result<T>,
    R: FnMut(&str, &str) -> String,
{
    let started = Instant::now();
    let driver_name = params.driver_name;
    let driver = params.driver;
    let orig_prompt = params.prompt;
    let orig_effort = params.effort;
    let system_prompt = params.system_prompt;
    let cwd = params.cwd;
    let model = params.model.clone();
    let step_timeout = params.step_timeout;
    let timeout_label = params.timeout_label;
    let log_tx = params.log_tx;
    let cancel_rx = params.cancel_rx.clone();
    let allow_api_billing = params.allow_api_billing;

    let Some(mut inv) = invoke_blind_referee_once(params).await? else {
        return Ok(BlindAuditRepairOutcome::Cancelled { invocation: None });
    };
    if inv.has_executed_tool_calls() {
        return Ok(BlindAuditRepairOutcome::ParseFailed {
            ledger_outcome: "policy_breach",
            error: anyhow!(
                "blind {timeout_label} invoked external tools (policy violation: referee_tool_call_detected); refusing to record `.evidence/`"
            ),
            invocation: inv,
        });
    }
    if inv.is_length_truncated() {
        return Ok(BlindAuditRepairOutcome::ParseFailed {
            ledger_outcome: "truncated_max_tokens",
            error: anyhow!(
                "blind {timeout_label} hit output token limit (`finish_reason = \"length\"`, `truncated_max_tokens`); increase `max_tokens` or omit it in drivers.toml"
            ),
            invocation: inv,
        });
    }
    match parse(&inv.text) {
        Ok(parsed) => Ok(BlindAuditRepairOutcome::Parsed {
            parsed,
            invocation: inv,
        }),
        Err(parse_err) => {
            if is_cancelled(cancel_rx.as_ref()) {
                return Ok(BlindAuditRepairOutcome::Cancelled {
                    invocation: Some(inv),
                });
            }
            let Some(retry_timeout) = compute_retry_timeout(
                step_timeout,
                started,
                QUOTE_RETRY_MIN_REMAINING_SECS,
                QUOTE_RETRY_MAX_SECS,
            ) else {
                return Ok(BlindAuditRepairOutcome::ParseFailed {
                    ledger_outcome: "parse_error",
                    error: anyhow!(
                        "{timeout_label} output parse error (insufficient timeout for retry): {parse_err}"
                    ),
                    invocation: inv,
                });
            };
            let empty_prior = inv.text.trim().is_empty();
            let repair_prompt = if empty_prior {
                inv.policy_flags.push("empty_output_retry".into());
                format!(
                    "{orig_prompt}\n\n\
                     Your previous turn returned empty output ({parse_err}). \
                     Do NOT call tools; emit ONLY your final required fenced verdict block now.\n"
                )
            } else {
                let prior = truncate_head_and_tail(&inv.text, 2000, 6000);
                build_repair_prompt(&parse_err.to_string(), &prior)
            };
            inv.policy_flags.push("parse_retry".into());
            let retry_opts = InvokeOptions {
                role: DriverRole::Referee,
                model,
                effort: Some(if empty_prior {
                    orig_effort
                } else {
                    EffortLevel::Low
                }),
                no_session_persistence: true,
                cook_worker: true,
                system_prompt: Some(system_prompt.into()),
                allow_prompt_caching: false,
                allow_api_billing,
            };
            let call2_fut = invoke_driver_with_options_streaming(
                driver,
                &repair_prompt,
                cwd,
                &retry_opts,
                log_tx,
                cancel_rx.clone(),
            );
            match tokio::time::timeout(retry_timeout, call2_fut).await {
                Ok(Ok(inv2)) => {
                    let txt2 = inv2.text.clone();
                    merge_retry_invocation(&mut inv, inv2);
                    if inv.has_executed_tool_calls() {
                        return Ok(BlindAuditRepairOutcome::ParseFailed {
                            ledger_outcome: "policy_breach",
                            error: anyhow!(
                                "blind {timeout_label} invoked external tools during retry (policy violation: referee_tool_call_detected); refusing to record `.evidence/`"
                            ),
                            invocation: inv,
                        });
                    }
                    if inv.is_length_truncated() {
                        return Ok(BlindAuditRepairOutcome::ParseFailed {
                            ledger_outcome: "truncated_max_tokens",
                            error: anyhow!(
                                "blind {timeout_label} hit output token limit during retry (`finish_reason = \"length\"`, `truncated_max_tokens`)"
                            ),
                            invocation: inv,
                        });
                    }
                    match parse(&txt2) {
                        Ok(parsed) => Ok(BlindAuditRepairOutcome::Parsed {
                            parsed,
                            invocation: inv,
                        }),
                        Err(e2) => {
                            inv.policy_flags.push("parse_retry_failed".into());
                            let preview: String = txt2.trim().chars().take(240).collect();
                            Ok(BlindAuditRepairOutcome::ParseFailed {
                                ledger_outcome: "parse_error",
                                error: anyhow!(
                                    "blind {timeout_label} output failed validation after formatting retry ({e2}); token usage logged and `.evidence/` unchanged: {preview}"
                                ),
                                invocation: inv,
                            })
                        }
                    }
                }
                Ok(Err(_)) if is_cancelled(cancel_rx.as_ref()) => {
                    Ok(BlindAuditRepairOutcome::Cancelled {
                        invocation: Some(inv),
                    })
                }
                Ok(Err(e)) => Ok(BlindAuditRepairOutcome::ParseFailed {
                    ledger_outcome: "retry_error",
                    error: e,
                    invocation: inv,
                }),
                Err(_) => {
                    inv.policy_flags.push("parse_retry_failed".into());
                    Ok(BlindAuditRepairOutcome::ParseFailed {
                        ledger_outcome: "retry_timeout",
                        error: anyhow!(
                            "{timeout_label} formatting retry for `{driver_name}` timed out"
                        ),
                        invocation: inv,
                    })
                }
            }
        }
    }
}

pub(super) fn merge_retry_invocation(base: &mut DriverInvocation, retry: DriverInvocation) {
    base.requests.extend(retry.requests);
    base.wall_ms += retry.wall_ms;
    if base.model.is_none() {
        base.model = retry.model;
    }
    base.finish_reason = retry.finish_reason;
    if let Some(rt) = retry.reasoning_text {
        match base.reasoning_text.as_mut() {
            Some(existing) if !existing.is_empty() => {
                existing.push_str("\n\n");
                existing.push_str(&rt);
            }
            _ => base.reasoning_text = Some(rt),
        }
    }
    for flag in retry.policy_flags {
        if !base.policy_flags.contains(&flag) {
            base.policy_flags.push(flag);
        }
    }
    for warn in retry.warnings {
        if !base.warnings.contains(&warn) {
            base.warnings.push(warn);
        }
    }
    for tool in retry.executed_tool_calls {
        if !base.executed_tool_calls.contains(&tool) {
            base.executed_tool_calls.push(tool);
        }
    }
    for tool in retry.denied_tool_calls {
        if !base.denied_tool_calls.contains(&tool) {
            base.denied_tool_calls.push(tool);
        }
    }
}

/// Truncate a long referee output preserving both the head and tail (where `autocrank-verdict`
/// lives when models emit long reasoning before the verdict fence). Used by both `parse_retry`
/// and `quote_retry` (both executed at `EffortLevel::Low`).
pub(super) fn truncate_head_and_tail(text: &str, head_chars: usize, tail_chars: usize) -> String {
    let total = text.chars().count();
    if total <= head_chars.saturating_add(tail_chars) {
        return text.to_string();
    }
    let head: String = text.chars().take(head_chars).collect();
    let tail: String = text
        .chars()
        .skip(total.saturating_sub(tail_chars))
        .collect();
    format!("{head}\n... [middle omitted] ...\n{tail}")
}

/// Like `invoke_referee_with_retry`, streaming compact runner progress into `log_tx`, honoring
/// `cancel_rx`, managing `step_timeout` internally so a timed-out `quote_retry` never discards
/// an already-parsed Call #1 verdict, and sharing a strict 1-retry budget between `parse_retry`
/// and `quote_retry` (both executed at `EffortLevel::Low`).
pub async fn invoke_referee_with_retry_streaming(
    params: RefereeRetryParams<'_>,
) -> Result<RefereeInvokeResult> {
    let started = Instant::now();
    let call1_fut = invoke_driver_with_options_streaming(
        params.driver,
        params.prompt,
        params.cwd,
        params.opts,
        params.log_tx,
        params.cancel_rx.clone(),
    );
    let inv = match params.step_timeout {
        Some(dur) => match tokio::time::timeout(dur, call1_fut).await {
            Ok(res) => res?,
            Err(_) => bail!("referee step timed out"),
        },
        None => call1_fut.await?,
    };
    finalize_referee_invocation_with_retry(inv, started, params).await
}

fn parsed_referee_result(
    parsed: ParsedRefereeOutput,
    unanchored_quote: bool,
    invocation: DriverInvocation,
) -> RefereeInvokeResult {
    RefereeInvokeResult::Parsed {
        verdict: parsed.verdict,
        notes: parsed.notes,
        abstain_reason: parsed.abstain_reason,
        unanchored_quote,
        proof_audit: parsed.proof_audit,
        check_audit: parsed.check_audit,
        excerpt_coverage: parsed.excerpt_coverage,
        invocation,
    }
}

async fn finalize_referee_invocation_with_retry(
    mut inv: DriverInvocation,
    started: Instant,
    params: RefereeRetryParams<'_>,
) -> Result<RefereeInvokeResult> {
    let RefereeRetryParams {
        driver,
        prompt,
        cwd,
        opts,
        corpus,
        step_timeout,
        log_tx,
        cancel_rx,
    } = params;

    let mut retry_opts = opts.clone();
    retry_opts.effort = Some(EffortLevel::Low);
    retry_opts.system_prompt = None;
    retry_opts.allow_prompt_caching = false;

    if inv.has_executed_tool_calls() {
        return Ok(RefereeInvokeResult::PolicyBreach { invocation: inv });
    }
    if inv.is_length_truncated() {
        return Ok(RefereeInvokeResult::LengthTruncated { invocation: inv });
    }

    if let Ok(parsed1) = parse_referee_output_strict(&inv.text) {
        let Some(c) = corpus.filter(|c| !c.is_empty()) else {
            return Ok(parsed_referee_result(parsed1, false, inv));
        };
        if verify_anchored_quotes(&parsed1, c) {
            return Ok(parsed_referee_result(parsed1, false, inv));
        }
        if is_cancelled(cancel_rx.as_ref()) {
            return Ok(RefereeInvokeResult::RetryAborted {
                invocation: inv,
                cancelled: true,
                error: "referee cancelled".into(),
            });
        }
        let Some(retry_timeout) = compute_retry_timeout(
            step_timeout,
            started,
            QUOTE_RETRY_MIN_REMAINING_SECS,
            QUOTE_RETRY_MAX_SECS,
        ) else {
            inv.policy_flags.push("quote_retry_skipped_timeout".into());
            return Ok(parsed_referee_result(parsed1, true, inv));
        };

        let prior = fence_markdown_block("text", &truncate_head_and_tail(&inv.text, 2000, 6000));
        let ref_lines = fence_markdown_block(
            "text",
            &c.render_reference_snippet(MAX_QUOTE_RETRY_CORPUS_BYTES),
        );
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
                if inv.has_executed_tool_calls() {
                    return Ok(RefereeInvokeResult::PolicyBreach { invocation: inv });
                }
                if inv.is_length_truncated() {
                    return Ok(RefereeInvokeResult::LengthTruncated { invocation: inv });
                }
                if let Ok(parsed2) = parse_referee_output_strict(&retry_text) {
                    if parsed2.verdict.severity() < parsed1.verdict.severity() {
                        inv.policy_flags
                            .push("quote_retry_downgrade_blocked".into());
                        return Ok(parsed_referee_result(parsed1, true, inv));
                    }
                    if verify_anchored_quotes(&parsed2, c) {
                        return Ok(parsed_referee_result(parsed2, false, inv));
                    }
                }
                inv.policy_flags.push("quote_retry_fallback".into());
                return Ok(parsed_referee_result(parsed1, true, inv));
            }
            Ok(Err(e)) => {
                if is_cancelled(cancel_rx.as_ref()) {
                    return Ok(RefereeInvokeResult::RetryAborted {
                        invocation: inv,
                        cancelled: true,
                        error: e.to_string(),
                    });
                }
                inv.policy_flags.push("quote_retry_fallback".into());
                return Ok(parsed_referee_result(parsed1, true, inv));
            }
            Err(_) => {
                inv.policy_flags.push("quote_retry_fallback".into());
                return Ok(parsed_referee_result(parsed1, true, inv));
            }
        }
    }

    if is_cancelled(cancel_rx.as_ref()) {
        return Ok(RefereeInvokeResult::RetryAborted {
            invocation: inv,
            cancelled: true,
            error: "referee cancelled".into(),
        });
    }
    let Some(parse_retry_timeout) =
        compute_retry_timeout(step_timeout, started, 5, QUOTE_RETRY_MAX_SECS)
    else {
        inv.policy_flags.push("parse_retry_failed".into());
        let raw_text = inv.text.clone();
        return Ok(RefereeInvokeResult::ParseFailed {
            raw_text,
            invocation: inv,
        });
    };

    let empty_prior = inv.text.trim().is_empty();
    let repair_prompt = if empty_prior {
        inv.policy_flags.push("empty_output_retry".into());
        retry_opts.effort = opts.effort;
        format!(
            "{prompt}\n\n\
             ## Final verdict required (previous turn returned empty output)\n\
             Your previous turn returned empty output without an `autocrank-verdict` block. \
             Do NOT emit any `autocrank-eval` blocks or call tools. \
             Using the packet and any scratchpad outputs above, emit ONLY your final fenced `autocrank-verdict` block now.\n"
        )
    } else {
        let prior = fence_markdown_block("text", &truncate_head_and_tail(&inv.text, 2000, 6000));
        format!(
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
        )
    };
    inv.policy_flags.push("parse_retry".into());
    let retry_fut = invoke_driver_with_options_streaming(
        driver,
        &repair_prompt,
        cwd,
        &retry_opts,
        log_tx,
        cancel_rx.clone(),
    );
    let retry_inv = match tokio::time::timeout(parse_retry_timeout, retry_fut).await {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            return Ok(RefereeInvokeResult::RetryAborted {
                invocation: inv,
                cancelled: is_cancelled(cancel_rx.as_ref()),
                error: e.to_string(),
            });
        }
        Err(_) => {
            inv.policy_flags.push("parse_retry_failed".into());
            let raw_text = inv.text.clone();
            return Ok(RefereeInvokeResult::ParseFailed {
                raw_text,
                invocation: inv,
            });
        }
    };
    let retry_text = retry_inv.text.clone();
    merge_retry_invocation(&mut inv, retry_inv);
    if inv.has_executed_tool_calls() {
        return Ok(RefereeInvokeResult::PolicyBreach { invocation: inv });
    }
    if inv.is_length_truncated() {
        return Ok(RefereeInvokeResult::LengthTruncated { invocation: inv });
    }
    if let Ok(parsed2) = parse_referee_output_strict(&retry_text) {
        // Shared 1-retry budget: never fire a third call for quote repair after `parse_retry`.
        let unanchored_quote = corpus
            .filter(|c| !c.is_empty())
            .is_some_and(|c| !verify_anchored_quotes(&parsed2, c));
        return Ok(parsed_referee_result(parsed2, unanchored_quote, inv));
    }
    inv.policy_flags.push("parse_retry_failed".into());
    let raw_text = inv.text.clone();
    Ok(RefereeInvokeResult::ParseFailed {
        raw_text,
        invocation: inv,
    })
}
/// Immutable snapshot of the card revision audited by a single blind referee pass.
#[derive(Debug, Clone)]
pub struct RefereeTargetSnapshot {
    pub thread: String,
    pub claim: String,
    pub claim_hash: String,
    pub short_hash: String,
    pub statement_hash: String,
    pub legacy_merkle_hashes: Vec<String>,
    pub check_file_hashes: BTreeMap<String, String>,
    /// `HEAD` SHA when the card and its math-relevant prerequisites had zero uncommitted changes at snapshot time.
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
    pub budget: ContextBudgetReport,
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
    /// When `true` (and an OS sandbox + Python/Sage runtime are live), allow bounded `autocrank-eval`
    /// scratchpad turns before the final verdict.
    pub enable_eval: bool,
    /// Maximum sandboxed eval rounds per blind referee pass (`0..=5`).
    pub max_eval_rounds: u8,
    /// Permit metered API-key drivers or BYOK CLI billing (`false` = Quota-only mode).
    pub allow_api_billing: bool,
}

/// Completed stage-2 blind referee audit persisted to `.evidence/` and `.ledger/runs/`.
#[derive(Debug)]
pub struct RefereePassOutcome {
    pub verdict: RefereeVerdict,
    pub governing_verdict: RefereeVerdict,
    pub pass_count: usize,
    pub notes: String,
    pub abstain_reason: Option<String>,
    pub unanchored_quote: bool,
    pub proof_audit: Option<SubcheckStatus>,
    pub check_audit: Option<SubcheckStatus>,
    pub excerpt_coverage: Option<SubcheckStatus>,
    pub truncated_items: Vec<TruncatedPacketItem>,
    pub eval_runtime_backend: Option<String>,
    pub eval_rounds: usize,
    pub eval_runs: Vec<RefereeEvalRun>,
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

pub(super) fn snapshot_target(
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
    let git_sha = crate::workspace_ops::git_head_if_card_prereqs_clean(ws, thread, claim);
    let snapshot = RefereeTargetSnapshot {
        thread: thread.to_string(),
        claim: claim.to_string(),
        claim_hash: st.merkle_hash.clone(),
        short_hash: st.short_hash.clone(),
        statement_hash,
        legacy_merkle_hashes: st
            .all_legacy_hashes()
            .into_iter()
            .map(str::to_string)
            .collect(),
        check_file_hashes: current_check_file_hashes(td, doc),
        git_sha,
    };
    Ok((snapshot, precheck))
}

pub(super) async fn persist_referee_record(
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
    let cur_check_hashes = td
        .claims
        .get(&snapshot.claim)
        .map(|doc| current_check_file_hashes(td, doc))
        .unwrap_or_default();
    let changed_during_run = st_now.is_some_and(|st| {
        st.merkle_hash != snapshot.claim_hash || cur_check_hashes != snapshot.check_file_hashes
    });
    let verdict = record.verdict;
    let (governing_verdict, pass_count, skipped_clobber) = ws_now
        .update_evidence_strict_if_changed(&snapshot.thread, &snapshot.claim, |ev| {
            let has_newer_receipt = changed_during_run
                && st_now.is_some_and(|st| {
                    ev.all_referee_passes().iter().any(|r| {
                        st.matches_receipt_hash(&r.claim_hash)
                            && (st.merkle_hash != snapshot.claim_hash
                                || r.check_file_hashes == cur_check_hashes)
                    })
                });
            if has_newer_receipt {
                let changed = if !record.is_precheck() {
                    ev.append_referee_history(
                        &record,
                        Some(snapshot.statement_hash.clone()),
                        snapshot.git_sha.clone(),
                    );
                    true
                } else {
                    false
                };
                let governing_verdict = ev.referee.as_ref().map(|r| r.verdict).unwrap_or(verdict);
                let pass_count = ev.all_referee_passes().len();
                return Ok((changed, (governing_verdict, pass_count, true)));
            }
            let legacy_refs: Vec<&str> = snapshot
                .legacy_merkle_hashes
                .iter()
                .map(String::as_str)
                .collect();
            ev.record_referee_pass_with_context(
                record,
                &legacy_refs,
                Some(snapshot.statement_hash.clone()),
                snapshot.git_sha.clone(),
            );
            let governing_verdict = ev.referee.as_ref().map(|r| r.verdict).unwrap_or(verdict);
            let pass_count = ev.all_referee_passes().len();
            Ok((true, (governing_verdict, pass_count, false)))
        })?;
    Ok(RecordedRefereeSummary {
        verdict,
        governing_verdict,
        pass_count,
        claim_hash: snapshot.claim_hash.clone(),
        short_hash: snapshot.short_hash.clone(),
        changed_during_run,
        skipped_clobber,
    })
}

/// Optional sub-check verdicts and anchor flag preserved when recording a parsed manual referee verdict.
#[derive(Debug, Clone, Copy, Default)]
pub struct ManualRefereeSubchecks {
    pub proof_audit: Option<SubcheckStatus>,
    pub check_audit: Option<SubcheckStatus>,
    pub excerpt_coverage: Option<SubcheckStatus>,
    pub unanchored_quote: bool,
}

/// Verify `[SECTION:LINE]` anchors in a parsed fenced manual referee verdict against the card's
/// freshly built blind packet corpus. Returns `true` when anchors are missing/unverified.
pub fn check_manual_referee_unanchored(
    ws: &Workspace,
    thread: &str,
    claim: &str,
    parsed: &ParsedRefereeOutput,
) -> bool {
    if !matches!(parsed.verdict, RefereeVerdict::Gap | RefereeVerdict::Fail) {
        return false;
    }
    let Ok((_, corpus, _)) = compose_referee_packet_with_budget(ws, thread, claim, None) else {
        return false;
    };
    !corpus.is_empty() && !verify_anchored_quotes(parsed, &corpus)
}

/// Record a manual or external referee verdict against the card's current Merkle hash.
#[cfg(test)]
pub fn record_manual_referee_pass(
    ws: &Workspace,
    thread: &str,
    claim: &str,
    verdict: RefereeVerdict,
    reviewer: String,
    notes: String,
) -> Result<RecordedRefereeSummary> {
    record_manual_referee_pass_with_subchecks(
        ws,
        thread,
        claim,
        verdict,
        reviewer,
        notes,
        ManualRefereeSubchecks::default(),
    )
}

/// Validate manual referee record preconditions (reserved `driver:` reviewer prefix and
/// deterministic pre-checks before recording a manual `PASS` on a claim).
pub fn validate_manual_referee_input(
    ws: &Workspace,
    thread: &str,
    claim: &str,
    verdict: RefereeVerdict,
    reviewer: &str,
) -> Result<()> {
    let reviewer_trimmed = reviewer.trim();
    if reviewer_trimmed
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("driver:"))
    {
        bail!(
            "reviewer prefix `driver:` is reserved for automated blind referee runs (`autocrank referee run`); omit `driver:` for manual records"
        );
    }
    if reviewer_trimmed
        .get(..9)
        .is_some_and(|p| p.eq_ignore_ascii_case("precheck:"))
    {
        bail!(
            "reviewer prefix `precheck:` is reserved for deterministic referee pre-checks; choose a human or model reviewer identifier"
        );
    }
    if verdict == RefereeVerdict::Pass {
        let td = ws
            .threads
            .get(thread)
            .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
        let is_claim = td
            .claims
            .get(claim)
            .is_some_and(|c| c.frontmatter.kind == crate::model::CardKind::Claim);
        if is_claim {
            let eval = evaluate_workspace(ws);
            if let Some(te) = eval.threads.get(thread) {
                let rep = run_referee_prechecks(ws, td, te, claim);
                if rep.has_blockers() {
                    let first = &rep.blockers[0];
                    bail!(
                        "refusing to record manual `PASS` on `{thread}/{claim}`: referee pre-check failed with {} blocker(s) ([{}] {})",
                        rep.blockers.len(),
                        first.code,
                        first.message
                    );
                }
            }
        }
    }
    Ok(())
}

pub fn record_manual_referee_pass_with_subchecks(
    ws: &Workspace,
    thread: &str,
    claim: &str,
    verdict: RefereeVerdict,
    reviewer: String,
    notes: String,
    subchecks: ManualRefereeSubchecks,
) -> Result<RecordedRefereeSummary> {
    validate_manual_referee_input(ws, thread, claim, verdict, &reviewer)?;
    let ManualRefereeSubchecks {
        proof_audit,
        check_audit,
        excerpt_coverage,
        unanchored_quote,
    } = subchecks;
    let (snapshot, _) = snapshot_target(ws, thread, claim)?;
    let (governing_verdict, pass_count) = ws.update_evidence_strict(thread, claim, |ev| {
        let legacy_refs: Vec<&str> = snapshot
            .legacy_merkle_hashes
            .iter()
            .map(String::as_str)
            .collect();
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
                unanchored_quote,
                proof_audit,
                check_audit,
                excerpt_coverage,
                eval_runs: Vec::new(),
                provenance: Some(RefereeProvenance::Manual),
            },
            &legacy_refs,
            Some(snapshot.statement_hash),
            snapshot.git_sha,
        );
        let governing_verdict = ev.referee.as_ref().map(|r| r.verdict).unwrap_or(verdict);
        let pass_count = ev.all_referee_passes().len();
        Ok((governing_verdict, pass_count))
    })?;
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
            reviewer: crate::model::PRECHECK_REVIEWER_ID.into(),
            driver: None,
            model: None,
            model_family: None,
            effort: None,
            notes: notes.clone(),
            recorded_at: Utc::now(),
            check_file_hashes: snapshot.check_file_hashes.clone(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: Some(RefereeProvenance::DeterministicPrecheck),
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
    let (prompt, corpus, budget) =
        compose_referee_packet_with_budget(ws, thread, claim, explicit_check_diff_base)?;
    Ok(RefereePrep::Ready(PreparedRefereePass {
        snapshot,
        precheck,
        prompt,
        corpus,
        budget,
    }))
}

/// Returned when the blind referee CLI/HTTP invocation succeeded at the transport level but its
/// response text lacked a parseable verdict block even after the one-shot formatting repair retry.
/// Kept distinct from `DriverStepError` so Swarm does not mistake math text in the response preview
/// for a provider-wide outage.
#[derive(Debug)]
pub struct RefereeParseError {
    pub message: String,
    pub failure: Option<Box<BlindAuditFailure>>,
}

impl std::fmt::Display for RefereeParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for RefereeParseError {}

async fn invoke_referee_with_optional_eval(
    prepared: &PreparedRefereePass,
    opts: &RefereeExecOptions<'_>,
    invoke_opts: &InvokeOptions,
    probed_runtime: Option<&crate::runners::RefereeEvalRuntime>,
    started: Instant,
) -> Result<Option<(RefereeInvokeResult, Vec<RefereeEvalRun>, usize)>> {
    if let Some(rt) = probed_runtime {
        if let Some(tx) = opts.log_tx {
            let _ = tx.send(format!(
                "[referee:eval] sandbox={} runtimes={} (max {} rounds)",
                rt.backend.label(),
                rt.available_langs_csv(),
                opts.max_eval_rounds,
            ));
        }
        match run_referee_eval_loop(RefereeEvalLoopParams {
            ws_root: opts.ws_root,
            driver: opts.driver,
            base_prompt: &prepared.prompt,
            base_opts: invoke_opts,
            runtime: rt,
            profile: &REFEREE_EVAL_PROFILE,
            max_rounds: opts.max_eval_rounds as usize,
            step_timeout: opts.step_timeout,
            started,
            log_tx: opts.log_tx,
            cancel_rx: opts.cancel_rx.clone(),
        })
        .await?
        {
            RefereeEvalLoopOutcome::FinalTurn {
                invocation,
                eval_runs,
                eval_rounds,
                last_prompt,
            } => {
                let res = finalize_referee_invocation_with_retry(
                    invocation,
                    started,
                    RefereeRetryParams {
                        driver: opts.driver,
                        prompt: &last_prompt,
                        cwd: opts.ws_root,
                        opts: invoke_opts,
                        corpus: Some(&prepared.corpus),
                        step_timeout: opts.step_timeout,
                        log_tx: opts.log_tx,
                        cancel_rx: opts.cancel_rx.clone(),
                    },
                )
                .await?;
                Ok(Some((res, eval_runs, eval_rounds)))
            }
            RefereeEvalLoopOutcome::Aborted {
                invocation: Some(invocation),
                cancelled,
                error,
            } => Ok(Some((
                RefereeInvokeResult::RetryAborted {
                    invocation,
                    cancelled,
                    error,
                },
                Vec::new(),
                0,
            ))),
            RefereeEvalLoopOutcome::Aborted {
                invocation: None,
                cancelled: true,
                ..
            } => Ok(None),
            RefereeEvalLoopOutcome::Aborted {
                invocation: None,
                cancelled: false,
                error,
            } => Err(anyhow!(error)),
        }
    } else {
        let res = invoke_referee_with_retry_streaming(RefereeRetryParams {
            driver: opts.driver,
            prompt: &prepared.prompt,
            cwd: opts.ws_root,
            opts: invoke_opts,
            corpus: Some(&prepared.corpus),
            step_timeout: opts.step_timeout,
            log_tx: opts.log_tx,
            cancel_rx: opts.cancel_rx.clone(),
        })
        .await?;
        Ok(Some((res, Vec::new(), 0)))
    }
}

/// Stage 2 of a unified blind referee run: invoke the locked-down blind referee driver (with 1-shot
/// formatting-repair retry, optional streaming, optional cancellation, and optional timeout),
/// write local `.ledger/runs/` telemetry to `ledger_root`, reload the workspace under optional
/// `evidence_lock`, and persist the Merkle-bound verdict receipt against the audited hash.
pub async fn execute_prepared_referee_pass(
    prepared: &PreparedRefereePass,
    opts: &RefereeExecOptions<'_>,
) -> Result<RefereeExecResult> {
    if !prepared.budget.is_empty()
        && let Some(tx) = opts.log_tx
    {
        let items: Vec<String> = prepared
            .budget
            .truncated_items
            .iter()
            .map(TruncatedPacketItem::format_log_summary)
            .collect();
        let _ = tx.send(format!(
            "[referee] packet truncated {} item(s): {}",
            items.len(),
            items.join(", ")
        ));
    }

    let started = Instant::now();
    let invoke_opts = InvokeOptions {
        role: DriverRole::Referee,
        model: opts.model.clone(),
        effort: Some(opts.effort),
        no_session_persistence: true,
        cook_worker: true,
        system_prompt: None,
        allow_prompt_caching: false,
        allow_api_billing: opts.allow_api_billing,
    };

    let eval_budget_ok = opts.enable_eval
        && opts.max_eval_rounds > 0
        && opts
            .step_timeout
            .is_none_or(|d| d >= Duration::from_secs(MIN_STEP_TIMEOUT_FOR_EVAL_SECS));
    let probed_runtime = if eval_budget_ok
        && !is_cancelled(opts.cancel_rx.as_ref())
        && let Ok(ws_probe) = Workspace::load(opts.ws_root)
    {
        crate::runners::probe_referee_eval_runtime(
            &ws_probe,
            &prepared.snapshot.thread,
            opts.cancel_rx.clone(),
        )
        .await
    } else {
        None
    };

    let eval_runtime_backend = probed_runtime
        .as_ref()
        .map(|rt| rt.backend.label().to_string());
    let eval_runtime_unavailable = eval_budget_ok && probed_runtime.is_none();

    let (invoke_res, eval_runs, eval_rounds) = match invoke_referee_with_optional_eval(
        prepared,
        opts,
        &invoke_opts,
        probed_runtime.as_ref(),
        started,
    )
    .await
    {
        Ok(Some(triple)) => (Ok(triple.0), triple.1, triple.2),
        Ok(None) => return Ok(RefereeExecResult::Cancelled),
        Err(e) => (Err(e), Vec::new(), 0),
    };
    let (
        verdict,
        notes,
        abstain_reason,
        unanchored_quote,
        proof_audit,
        check_audit,
        excerpt_coverage,
        mut inv,
    ) = match invoke_res {
        Ok(RefereeInvokeResult::Parsed {
            verdict,
            notes,
            abstain_reason,
            unanchored_quote,
            proof_audit,
            check_audit,
            excerpt_coverage,
            invocation,
        }) => (
            verdict,
            notes,
            abstain_reason,
            unanchored_quote,
            proof_audit,
            check_audit,
            excerpt_coverage,
            invocation,
        ),
        Ok(RefereeInvokeResult::PolicyBreach { invocation }) => {
            return Err(anyhow::Error::new(finalize_referee_failure(
                prepared,
                opts,
                invocation,
                eval_runtime_unavailable,
                "policy_breach",
                format!(
                    "blind referee driver `{}` invoked external tool(s) during a blind audit (`referee_tool_call_detected`); refusing to record verdict into `.evidence/`",
                    opts.driver_name
                ),
                (eval_runtime_backend, eval_rounds, eval_runs.len()),
            )));
        }
        Ok(RefereeInvokeResult::LengthTruncated { invocation }) => {
            return Err(anyhow::Error::new(finalize_referee_failure(
                prepared,
                opts,
                invocation,
                eval_runtime_unavailable,
                "truncated_max_tokens",
                format!(
                    "blind referee driver `{}` truncated at token limit (`finish_reason = \"length\"`, `truncated_max_tokens`); token usage logged and `.evidence/` unchanged",
                    opts.driver_name
                ),
                (eval_runtime_backend, eval_rounds, eval_runs.len()),
            )));
        }
        Ok(RefereeInvokeResult::ParseFailed {
            raw_text,
            invocation,
        }) => {
            let preview: String = raw_text.trim().chars().take(240).collect();
            let message = format!(
                "blind referee output omitted parseable `VERDICT: PASS | GAP | FAIL | ABSTAIN` after formatting retry (token usage logged; `.evidence/` unchanged): {preview}"
            );
            let failure = finalize_referee_failure(
                prepared,
                opts,
                invocation,
                eval_runtime_unavailable,
                "parse_error",
                message.clone(),
                (eval_runtime_backend, eval_rounds, eval_runs.len()),
            );
            return Err(anyhow::Error::new(RefereeParseError {
                message,
                failure: Some(Box::new(failure)),
            }));
        }
        Ok(RefereeInvokeResult::RetryAborted {
            mut invocation,
            cancelled,
            error,
        }) => {
            if cancelled {
                if eval_runtime_unavailable {
                    invocation
                        .policy_flags
                        .push("eval_runtime_unavailable".into());
                }
                record_referee_ledger_entry(prepared, opts, &invocation, "cancelled");
                return Ok(RefereeExecResult::Cancelled);
            }
            return Err(anyhow::Error::new(finalize_referee_failure(
                prepared,
                opts,
                invocation,
                eval_runtime_unavailable,
                "retry_error",
                error,
                (eval_runtime_backend, eval_rounds, eval_runs.len()),
            )));
        }
        Err(_) if opts.cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) => {
            return Ok(RefereeExecResult::Cancelled);
        }
        Err(e) => return Err(e),
    };

    if eval_runtime_unavailable {
        inv.policy_flags.push("eval_runtime_unavailable".into());
    }

    let outcome_str = verdict.to_string();
    record_referee_ledger_entry(prepared, opts, &inv, &outcome_str);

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
        proof_audit,
        check_audit,
        excerpt_coverage,
        eval_runs: eval_runs.clone(),
        provenance: Some(RefereeProvenance::IsolatedCli),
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
        abstain_reason,
        unanchored_quote,
        proof_audit,
        check_audit,
        excerpt_coverage,
        truncated_items: prepared.budget.truncated_items.clone(),
        eval_runtime_backend,
        eval_rounds,
        eval_runs,
        invocation: inv,
        snapshot: prepared.snapshot.clone(),
        changed_during_run: recorded.changed_during_run,
        skipped_clobber: recorded.skipped_clobber,
    })))
}

fn finalize_referee_failure(
    prepared: &PreparedRefereePass,
    opts: &RefereeExecOptions<'_>,
    mut invocation: DriverInvocation,
    eval_runtime_unavailable: bool,
    error_kind: &'static str,
    message: String,
    eval_meta: (Option<String>, usize, usize),
) -> BlindAuditFailure {
    if eval_runtime_unavailable {
        invocation
            .policy_flags
            .push("eval_runtime_unavailable".into());
    }
    record_referee_ledger_entry(prepared, opts, &invocation, error_kind);
    BlindAuditFailure {
        error_kind,
        message,
        invocation: Some(invocation),
        eval_runtime_backend: eval_meta.0,
        eval_rounds: eval_meta.1,
        eval_executions: eval_meta.2,
        truncated_items: prepared.budget.truncated_items.clone(),
    }
}

fn record_referee_ledger_entry(
    prepared: &PreparedRefereePass,
    opts: &RefereeExecOptions<'_>,
    inv: &DriverInvocation,
    raw_outcome: &str,
) {
    let ledger_entry = crate::ledger::build_ledger_entry(
        crate::ledger::LedgerEntryInput {
            task_type: "referee",
            role: "referee",
            thread: &prepared.snapshot.thread,
            card: Some(&prepared.snapshot.claim),
            claim_hash_before: Some(&prepared.snapshot.claim_hash),
            claim_hash_after: Some(&prepared.snapshot.claim_hash),
            driver: opts.driver_name,
            effort: Some(opts.effort.as_str()),
            raw_outcome,
        },
        inv,
    );
    crate::ledger::record_run_ledger_best_effort(opts.ledger_root, &ledger_entry);
}
