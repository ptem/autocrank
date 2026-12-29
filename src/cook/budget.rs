//! Exact token and USD cost budget enforcement for `autocrank cook` and `swarm`.
//!
//! Counts raw billed tokens (`input_tokens + cache_write_tokens + cache_read_tokens + output_tokens`)
//! without double-counting `reasoning_tokens` (which is an inclusive subset of `output_tokens`).
//! When `--max-cost` is set, models are preflight-checked against machine-local `[pricing.<model>]`
//! entries and fail closed if any configured model is unpriced.

use crate::drivers::{DriverConfig, DriverInvocation};
use crate::ledger::{
    LedgerEntryInput, build_ledger_entry, new_run_id, record_run_ledger_best_effort,
};
use crate::model::TokenUsage;
use crate::settings::{EffectiveSettings, ModelPricing, load_effective_settings};
use crate::workspace::Workspace;
use anyhow::{Result, bail};
use serde::Serialize;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

/// Distinct CLI exit code emitted when `autocrank cook` halts due to token or cost budget exhaustion.
pub const EXIT_CODE_BUDGET_EXHAUSTED: i32 = 3;

#[derive(Debug, Clone, Default)]
pub struct BudgetConfig {
    pub max_tokens: Option<u64>,
    pub max_cost_usd: Option<f64>,
    pub pricing: BTreeMap<String, ModelPricing>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct BudgetSnapshot {
    pub cook_run_id: String,
    pub input_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub total_tokens: u64,
    pub estimated_cost_usd: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_cost_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exhausted_reason: Option<String>,
}

#[derive(Debug, Default)]
struct BudgetState {
    input_tokens: u64,
    cache_write_tokens: u64,
    cache_read_tokens: u64,
    output_tokens: u64,
    reasoning_tokens: u64,
    total_tokens: u64,
    estimated_cost_usd: f64,
    exhausted_reason: Option<String>,
}

#[derive(Debug)]
pub struct BudgetLedger {
    cook_run_id: String,
    config: BudgetConfig,
    state: Mutex<BudgetState>,
}

impl BudgetLedger {
    pub fn new(config: BudgetConfig) -> Arc<Self> {
        Arc::new(Self {
            cook_run_id: format!("cook-{}", new_run_id()),
            config,
            state: Mutex::new(BudgetState::default()),
        })
    }

    /// Validate optional CLI / settings budget limits fail-closed (zero, negative, or non-finite
    /// values error loudly instead of silently turning limits off).
    fn validate_limits(
        cli_max_tokens: Option<u64>,
        cli_max_cost_usd: Option<f64>,
        settings_max_tokens: Option<u64>,
        settings_max_cost_usd: Option<f64>,
    ) -> Result<(Option<u64>, Option<f64>)> {
        let max_tokens = match cli_max_tokens {
            Some(0) => bail!("--max-tokens must be >= 1"),
            Some(n) => Some(n),
            None => match settings_max_tokens {
                Some(0) => {
                    bail!(
                        "local settings `max_cook_tokens` must be >= 1 (remove it from settings.toml to disable)"
                    )
                }
                other => other,
            },
        };
        let max_cost_usd = match cli_max_cost_usd {
            Some(c) if !c.is_finite() || c <= 0.0 => {
                bail!("--max-cost must be a positive finite USD amount")
            }
            Some(c) => Some(c),
            None => match settings_max_cost_usd {
                Some(c) if !c.is_finite() || c <= 0.0 => {
                    bail!(
                        "local settings `max_cook_cost_usd` must be a positive finite USD amount (remove it from settings.toml to disable)"
                    )
                }
                other => other,
            },
        };
        Ok((max_tokens, max_cost_usd))
    }

    /// Build a `BudgetLedger` combining CLI overrides over machine-local settings (never `project.toml`).
    pub fn from_effective_settings(
        eff: &EffectiveSettings,
        cli_max_tokens: Option<u64>,
        cli_max_cost_usd: Option<f64>,
    ) -> Result<Arc<Self>> {
        let (max_tokens, max_cost_usd) = Self::validate_limits(
            cli_max_tokens,
            cli_max_cost_usd,
            eff.max_cook_tokens,
            eff.max_cook_cost_usd,
        )?;
        Ok(Self::new(BudgetConfig {
            max_tokens,
            max_cost_usd,
            pricing: eff.pricing.clone(),
        }))
    }

    pub fn load_for_workspace(
        ws_root: &Path,
        cli_max_tokens: Option<u64>,
        cli_max_cost_usd: Option<f64>,
    ) -> Result<Arc<Self>> {
        let ws = Workspace::load(ws_root)?;
        let eff = load_effective_settings(&ws);
        Self::from_effective_settings(&eff, cli_max_tokens, cli_max_cost_usd)
    }

    pub fn has_active_cap(&self) -> bool {
        self.config.max_tokens.is_some() || self.config.max_cost_usd.is_some()
    }

    pub fn cook_run_id(&self) -> &str {
        &self.cook_run_id
    }

    fn lookup_pricing(&self, model: Option<&str>) -> Option<&ModelPricing> {
        let raw = model?.trim();
        if raw.is_empty() {
            return None;
        }
        if let Some(p) = self.config.pricing.get(raw) {
            return Some(p);
        }
        for (k, v) in &self.config.pricing {
            if k.trim().eq_ignore_ascii_case(raw) {
                return Some(v);
            }
        }
        // Fallback: match trailing model slug after provider prefix (e.g. `deepseek/deepseek-v3.2`).
        if let Some((_, tail)) = raw.rsplit_once('/') {
            for (k, v) in &self.config.pricing {
                if k.trim().eq_ignore_ascii_case(tail) {
                    return Some(v);
                }
            }
        }
        None
    }

    /// Resolve the effective model name configured for a driver (explicit override -> driver default).
    pub fn effective_driver_model(
        explicit_model: Option<&str>,
        driver: &DriverConfig,
    ) -> Option<String> {
        if let Some(m) = explicit_model.map(str::trim).filter(|s| !s.is_empty()) {
            return Some(m.to_string());
        }
        match driver {
            DriverConfig::OpenAiCompat { model, .. } | DriverConfig::Anthropic { model, .. } => {
                let m = model.trim();
                (!m.is_empty()).then(|| m.to_string())
            }
            DriverConfig::Cli { .. } => None,
        }
    }

    /// Fail closed at preflight when a token/cost cap is active and a participating driver
    /// cannot report structured token usage (generic CLI wrapper), or when `--max-cost` is
    /// active and any participating driver/model lacks a machine-local `[pricing.<model>]` entry.
    pub fn preflight_models(
        &self,
        participants: &[(&str, &DriverConfig, Option<&str>)],
    ) -> Result<()> {
        if self.has_active_cap() {
            for (role_label, driver_cfg, _) in participants {
                if let DriverConfig::Cli { cmd, .. } = driver_cfg {
                    let bin = cmd.first().map(String::as_str).unwrap_or("");
                    if crate::drivers::detect_cli_family(bin) == crate::drivers::CliFamily::Custom {
                        bail!(
                            "active token/cost budget cannot be enforced on {role_label} because custom CLI driver `{bin}` does not report structured token usage"
                        );
                    }
                }
            }
        }
        let Some(limit) = self.config.max_cost_usd else {
            return Ok(());
        };
        if !limit.is_finite() || limit <= 0.0 {
            bail!("--max-cost must be a positive finite USD amount");
        }
        for (role_label, driver_cfg, explicit_model) in participants {
            let model = Self::effective_driver_model(*explicit_model, driver_cfg);
            let Some(model_name) = model.as_deref() else {
                bail!(
                    "`--max-cost` requires an explicit model with `[pricing.<model>]` configured in machine-local settings for {role_label} (no model resolved)"
                );
            };
            if self.lookup_pricing(Some(model_name)).is_none() {
                bail!(
                    "`--max-cost` cannot enforce a USD ceiling because model `{model_name}` ({role_label}) has no `[pricing.\"{model_name}\"]` entry in machine-local settings.toml"
                );
            }
        }
        Ok(())
    }

    /// Compute exact billed tokens (never double-counting `reasoning_tokens`).
    pub fn sum_raw_tokens(requests: &[TokenUsage]) -> u64 {
        requests.iter().fold(0u64, |acc, r| {
            acc.saturating_add(r.input_tokens)
                .saturating_add(r.cache_write_tokens)
                .saturating_add(r.cache_read_tokens)
                .saturating_add(r.output_tokens)
        })
    }

    fn lookup_pricing_with_fallback(
        &self,
        runtime_model: Option<&str>,
        configured_model: Option<&str>,
    ) -> Option<&ModelPricing> {
        self.lookup_pricing(runtime_model)
            .or_else(|| self.lookup_pricing(configured_model))
    }

    /// Estimate USD cost for a slice of token usage records if pricing is known for `runtime_model`
    /// (falling back to `configured_model` when a server reports a resolved alias or GGUF filename).
    pub fn estimate_cost_usd(
        &self,
        runtime_model: Option<&str>,
        configured_model: Option<&str>,
        requests: &[TokenUsage],
    ) -> Option<f64> {
        let pricing = self.lookup_pricing_with_fallback(runtime_model, configured_model)?;
        let mut usd = 0.0;
        for r in requests {
            let cw_rate = pricing
                .cache_write_per_mtok_usd
                .unwrap_or(pricing.input_per_mtok_usd);
            let cr_rate = pricing
                .cache_read_per_mtok_usd
                .unwrap_or(pricing.input_per_mtok_usd);
            usd += (r.input_tokens as f64) * pricing.input_per_mtok_usd / 1_000_000.0;
            usd += (r.cache_write_tokens as f64) * cw_rate / 1_000_000.0;
            usd += (r.cache_read_tokens as f64) * cr_rate / 1_000_000.0;
            usd += (r.output_tokens as f64) * pricing.output_per_mtok_usd / 1_000_000.0;
        }
        Some(usd)
    }

    /// Record token usage from one request/invocation and return `Some(reason)` if the budget is
    /// now exhausted (including fail-closed exhaustion when `--max-cost` encounters an unpriced
    /// model or when an active token/cost cap receives a completed turn with zero usage telemetry).
    pub fn record_usage(
        &self,
        runtime_model: Option<&str>,
        configured_model: Option<&str>,
        requests: &[TokenUsage],
    ) -> (Option<f64>, Option<String>) {
        let added_tokens = Self::sum_raw_tokens(requests);
        let added_cost = self.estimate_cost_usd(runtime_model, configured_model, requests);
        let Ok(mut guard) = self.state.lock() else {
            return (added_cost, Some("budget ledger lock poisoned".into()));
        };
        for r in requests {
            guard.input_tokens = guard.input_tokens.saturating_add(r.input_tokens);
            guard.cache_write_tokens = guard
                .cache_write_tokens
                .saturating_add(r.cache_write_tokens);
            guard.cache_read_tokens = guard.cache_read_tokens.saturating_add(r.cache_read_tokens);
            guard.output_tokens = guard.output_tokens.saturating_add(r.output_tokens);
            guard.reasoning_tokens = guard.reasoning_tokens.saturating_add(r.reasoning_tokens);
        }
        guard.total_tokens = guard.total_tokens.saturating_add(added_tokens);
        if added_tokens == 0 && self.has_active_cap() && guard.exhausted_reason.is_none() {
            guard.exhausted_reason = Some(
                "budget fail-closed: driver returned no token usage telemetry while --max-tokens/--max-cost is active"
                    .to_string(),
            );
        } else if let Some(c) = added_cost {
            guard.estimated_cost_usd += c;
        } else if self.config.max_cost_usd.is_some()
            && added_tokens > 0
            && guard.exhausted_reason.is_none()
        {
            guard.exhausted_reason = Some(format!(
                "cost budget fail-closed: unpriced runtime model `{}`",
                runtime_model.or(configured_model).unwrap_or("unknown")
            ));
        }

        if guard.exhausted_reason.is_none() {
            if let Some(max_tok) = self.config.max_tokens
                && guard.total_tokens >= max_tok
            {
                guard.exhausted_reason = Some(format!(
                    "token budget exhausted ({} / {} tokens)",
                    guard.total_tokens, max_tok
                ));
            } else if let Some(max_usd) = self.config.max_cost_usd
                && guard.estimated_cost_usd >= max_usd
            {
                guard.exhausted_reason = Some(format!(
                    "cost budget exhausted (${:.4} / ${:.4})",
                    guard.estimated_cost_usd, max_usd
                ));
            }
        }

        (added_cost, guard.exhausted_reason.clone())
    }

    pub fn exhausted_reason(&self) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|g| g.exhausted_reason.clone())
    }

    pub fn snapshot(&self) -> BudgetSnapshot {
        let Ok(guard) = self.state.lock() else {
            return BudgetSnapshot {
                cook_run_id: self.cook_run_id.clone(),
                max_tokens: self.config.max_tokens,
                max_cost_usd: self.config.max_cost_usd,
                ..BudgetSnapshot::default()
            };
        };
        BudgetSnapshot {
            cook_run_id: self.cook_run_id.clone(),
            input_tokens: guard.input_tokens,
            cache_write_tokens: guard.cache_write_tokens,
            cache_read_tokens: guard.cache_read_tokens,
            output_tokens: guard.output_tokens,
            reasoning_tokens: guard.reasoning_tokens,
            total_tokens: guard.total_tokens,
            estimated_cost_usd: guard.estimated_cost_usd,
            max_tokens: self.config.max_tokens,
            max_cost_usd: self.config.max_cost_usd,
            exhausted_reason: guard.exhausted_reason.clone(),
        }
    }
}

#[derive(Clone, Copy)]
pub struct CookLedgerRecordInput<'a> {
    pub ws_root: &'a Path,
    pub budget: &'a BudgetLedger,
    pub task_type: &'a str,
    pub role: &'a str,
    pub thread: &'a str,
    pub card: Option<&'a str>,
    pub claim_hash_before: Option<&'a str>,
    pub driver: &'a str,
    pub model_hint: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub raw_outcome: &'a str,
    pub step: usize,
    pub stop_reason: Option<&'a str>,
}

fn write_cook_ledger_entry(
    input: CookLedgerRecordInput<'_>,
    inv: &DriverInvocation,
    est_cost: Option<f64>,
    exhausted_reason: Option<&str>,
) {
    let mut entry = build_ledger_entry(
        LedgerEntryInput {
            task_type: input.task_type,
            role: input.role,
            thread: input.thread,
            card: input.card,
            claim_hash_before: input.claim_hash_before,
            claim_hash_after: None,
            driver: input.driver,
            effort: input.effort,
            raw_outcome: input.raw_outcome,
        },
        inv,
    );
    entry.cook_run_id = Some(input.budget.cook_run_id().to_string());
    entry.step = Some(input.step);
    entry.stop_reason = input
        .stop_reason
        .map(str::to_string)
        .or_else(|| exhausted_reason.map(str::to_string));
    entry.estimated_cost_usd = est_cost.or_else(|| {
        input
            .budget
            .estimate_cost_usd(inv.model.as_deref(), input.model_hint, &inv.requests)
    });
    record_run_ledger_best_effort(input.ws_root, &entry);
}

/// Record a cook ledger entry immediately (including on error/timeout/cancel/tamper paths) and
/// charge the shared `BudgetLedger` in one atomic helper.
pub fn record_cook_invocation_and_charge(
    input: CookLedgerRecordInput<'_>,
    inv: &DriverInvocation,
) -> Option<String> {
    let (est_cost, exhausted) =
        input
            .budget
            .record_usage(inv.model.as_deref(), input.model_hint, &inv.requests);
    write_cook_ledger_entry(input, inv, est_cost, exhausted.as_deref());
    exhausted
}

/// Write a cook `.ledger/runs/` entry without mutating `BudgetLedger` totals (used when turns
/// were already charged incrementally inside `native_dev::run_native_worker_turn`).
pub fn record_cook_ledger_without_charging(
    input: CookLedgerRecordInput<'_>,
    inv: &DriverInvocation,
) {
    write_cook_ledger_entry(input, inv, None, None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budget_ledger_counts_raw_tokens_without_double_counting_reasoning() {
        let mut pricing = BTreeMap::new();
        pricing.insert(
            "demo-model".into(),
            ModelPricing {
                input_per_mtok_usd: 1.0,
                output_per_mtok_usd: 4.0,
                cache_write_per_mtok_usd: Some(1.25),
                cache_read_per_mtok_usd: Some(0.1),
            },
        );
        let ledger = BudgetLedger::new(BudgetConfig {
            max_tokens: Some(1_500),
            max_cost_usd: Some(0.01),
            pricing,
        });
        let reqs = vec![TokenUsage {
            input_tokens: 600,
            cache_write_tokens: 100,
            cache_read_tokens: 200,
            output_tokens: 400,
            reasoning_tokens: 300, // inclusive subset of output_tokens
        }];
        let (cost, exhausted) = ledger.record_usage(Some("demo-model"), None, &reqs);
        // Raw total = 600 + 100 + 200 + 400 = 1300 (NOT 1600!)
        assert_eq!(ledger.snapshot().total_tokens, 1_300);
        assert!(exhausted.is_none());
        assert!(cost.unwrap() > 0.002 && cost.unwrap() < 0.003);

        let (_, exhausted2) = ledger.record_usage(
            Some("demo-model"),
            None,
            &[TokenUsage {
                input_tokens: 150,
                output_tokens: 100,
                ..TokenUsage::default()
            }],
        );
        assert!(
            exhausted2
                .as_deref()
                .is_some_and(|s| s.contains("token budget exhausted"))
        );
    }

    #[test]
    fn budget_validates_nonpositive_limits_falls_back_on_alias_and_fails_closed_on_missing_usage() {
        assert!(BudgetLedger::validate_limits(Some(0), None, Some(5000), Some(2.0)).is_err());
        assert!(BudgetLedger::validate_limits(None, Some(0.0), Some(5000), Some(2.0)).is_err());
        assert!(BudgetLedger::validate_limits(None, Some(-1.0), Some(5000), Some(2.0)).is_err());
        assert!(
            BudgetLedger::validate_limits(None, Some(f64::NAN), Some(5000), Some(2.0)).is_err()
        );
        assert!(BudgetLedger::validate_limits(None, None, Some(0), None).is_err());
        assert!(BudgetLedger::validate_limits(None, None, None, Some(-0.5)).is_err());

        // Configured alias `[pricing.opus]` resolves when runtime server reports `claude-opus-4-6`.
        let mut pricing = BTreeMap::new();
        pricing.insert(
            "opus".into(),
            ModelPricing {
                input_per_mtok_usd: 5.0,
                output_per_mtok_usd: 25.0,
                cache_write_per_mtok_usd: None,
                cache_read_per_mtok_usd: None,
            },
        );
        let alias_ledger = BudgetLedger::new(BudgetConfig {
            max_tokens: None,
            max_cost_usd: Some(1.0),
            pricing,
        });
        let (cost, ex) = alias_ledger.record_usage(
            Some("claude-opus-4-6"),
            Some("opus"),
            &[TokenUsage {
                input_tokens: 1000,
                output_tokens: 200,
                ..TokenUsage::default()
            }],
        );
        assert!(cost.is_some_and(|c| c > 0.009 && c < 0.011));
        assert!(ex.is_none());

        // Zero-usage turn under an active cap fails closed instead of running unlimited.
        let zero_ledger = BudgetLedger::new(BudgetConfig {
            max_tokens: Some(1000),
            max_cost_usd: None,
            pricing: BTreeMap::new(),
        });
        let (_, ex_zero) = zero_ledger.record_usage(Some("local"), None, &[]);
        assert!(
            ex_zero
                .as_deref()
                .is_some_and(|s| s.contains("no token usage telemetry"))
        );
    }

    #[test]
    fn max_cost_preflight_fails_closed_on_unpriced_model() {
        let ledger = BudgetLedger::new(BudgetConfig {
            max_tokens: None,
            max_cost_usd: Some(1.0),
            pricing: BTreeMap::new(),
        });
        let drv = DriverConfig::OpenAiCompat {
            base_url: "http://127.0.0.1:8080/v1".into(),
            api_key_env: None,
            billing_exempt: false,
            model: "unpriced-local".into(),
            model_family: None,
            max_tokens: None,
            stream: Some(true),
            read_timeout_secs: None,
            temperature: None,
            seed: None,
            reasoning_effort_mode: None,
            max_tokens_param: None,
            extra_body: None,
        };
        let err = ledger
            .preflight_models(&[("dev driver", &drv, None)])
            .expect_err("must fail closed on unpriced model");
        assert!(err.to_string().contains("unpriced-local"));
    }
}
