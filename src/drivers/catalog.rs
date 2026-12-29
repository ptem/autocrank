use super::{
    CliFamily, DriverConfig, DriversFile, LOCAL_MODELS_PROBE_TIMEOUT, TokenUsage,
    agy_model_disallows_effort_flag, classify_driver_error, cli_flag_value, detect_cli_family,
    dev_driver_unattended_flag_description, format_usage_compact, http_driver_client,
    infer_model_family, is_driver_runnable, is_probe_binary_blocked,
};
use crate::subprocess::{RunOutcome, run_command_bounded};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;
use tokio::process::Command;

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
/// `claude` or if the probe times out / does not return valid JSON. When `allow_api_billing` is
/// `false`, strips ambient API/cloud billing env vars so the probe reflects subscription auth.
pub async fn probe_claude_cli_auth(bin: &str, allow_api_billing: bool) -> Option<ClaudeAuthStatus> {
    if detect_cli_family(bin) != CliFamily::Claude {
        return None;
    }
    let mut cmd = Command::new(bin);
    cmd.args(["auth", "status", "--json"]);
    if !allow_api_billing {
        for var in super::cli::QUOTA_ONLY_SCRUB_ENV_VARS {
            cmd.env_remove(var);
        }
    }
    let RunOutcome::Completed { stdout, stderr, .. } =
        run_command_bounded(cmd, None, Some(Duration::from_secs(2)), None)
            .await
            .ok()?
    else {
        return None;
    };
    let stdout = String::from_utf8_lossy(&stdout);
    let stderr = String::from_utf8_lossy(&stderr);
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
    pub model_family: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tier_note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u64>,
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

impl DriverModelInfo {
    fn new(
        id: impl Into<String>,
        label: impl Into<String>,
        source: &str,
        tier_note: Option<String>,
        effort_baked: bool,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            source: source.to_string(),
            model_family: None,
            tier_note,
            context_length: None,
            effort_baked,
            ledger_runs: 0,
            ledger_ok_rate: None,
            ledger_avg_wall_s: None,
            ledger_avg_tokens: None,
            cooldown: None,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DriverCatalogEntry {
    pub name: String,
    pub kind: String,
    /// CLI harness family (`"claude"`, `"codex"`, `"agy"`, `"gemini"`, `"custom"`, `"openai_compat"`, `"anthropic"`).
    pub family: String,
    /// Resolved underlying model family (e.g. `"anthropic"`, `"openai"`, `"google"`), or `None` when ambiguous.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_family: Option<String>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detected_context_length: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub probe_warnings: Vec<String>,
    pub models: Vec<DriverModelInfo>,
}

#[derive(Default)]
struct LedgerModelAgg {
    runs: usize,
    ok_runs: usize,
    total_wall_ms: u64,
    total_usage: TokenUsage,
    usage_runs: usize,
}

fn is_known_model_variant_suffix(suffix: &str) -> bool {
    if matches!(
        suffix,
        "low" | "medium" | "high" | "xhigh" | "max" | "latest"
    ) {
        return true;
    }
    let b = suffix.as_bytes();
    if b.len() == 8 && b.iter().all(u8::is_ascii_digit) {
        return true;
    }
    if b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[8..10].iter().all(u8::is_ascii_digit)
    {
        return true;
    }
    false
}

/// Match two model slugs across case differences and known effort/dated-snapshot suffixes
/// (`-low`, `-medium`, `-high`, `-xhigh`, `-max`, `-latest`, `-YYYYMMDD`, `-YYYY-MM-DD`), while
/// keeping distinct model families/tiers separate (e.g. `o3` != `o3-mini`,
/// `claude-opus-4-6` != `claude-opus-4-6-thinking`).
pub(crate) fn model_matches_key(model_id: &str, key: &str) -> bool {
    if model_id.eq_ignore_ascii_case(key) {
        return true;
    }
    let m_low = model_id.to_ascii_lowercase();
    let k_low = key.to_ascii_lowercase();
    if let Some(rest) = m_low.strip_prefix(&format!("{k_low}-"))
        && is_known_model_variant_suffix(rest)
    {
        return true;
    }
    if let Some(rest) = k_low.strip_prefix(&format!("{m_low}-"))
        && is_known_model_variant_suffix(rest)
    {
        return true;
    }
    false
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

/// Probe configured drivers for live/preset model catalogs, auth/billing status, preloaded
/// `.ledger/` telemetry, and any active provider cooldowns. Zero LLM generation tokens are spent.
pub async fn probe_driver_catalog(
    ws_root: &Path,
    drivers: &DriversFile,
    cooldowns: &BTreeMap<(String, String), String>,
    ledger_entries: &[crate::model::RunLedgerEntry],
    allow_api_billing: bool,
) -> Vec<DriverCatalogEntry> {
    probe_driver_catalog_optional_ws(
        Some(ws_root),
        drivers,
        cooldowns,
        ledger_entries,
        allow_api_billing,
    )
    .await
}

fn aggregate_ledger_models(
    ledger_entries: &[crate::model::RunLedgerEntry],
) -> BTreeMap<(String, String), LedgerModelAgg> {
    let mut agg_by_driver_model: BTreeMap<(String, String), LedgerModelAgg> = BTreeMap::new();
    for entry in ledger_entries {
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
        if entry.is_success_outcome() {
            bucket.ok_runs += 1;
        }
        bucket.total_wall_ms += entry.wall_ms;
        if !entry.requests.is_empty() {
            bucket.usage_runs += 1;
            for req in &entry.requests {
                bucket.total_usage += req;
            }
        }
    }
    agg_by_driver_model
}

struct CliCatalogProbeCtx<'a> {
    ws_root: Option<&'a Path>,
    anthropic_key_set: bool,
    allow_api_billing: bool,
}

fn codex_env_auth_status(allow_api_billing: bool) -> Option<String> {
    if !std::env::var("OPENAI_API_KEY").is_ok_and(|v| !v.trim().is_empty()) {
        return None;
    }
    Some(if allow_api_billing {
        "CLI ready (OPENAI_API_KEY set)".into()
    } else {
        "CLI ready (OPENAI_API_KEY stripped in Subscriptions-only mode)".into()
    })
}

fn codex_preset_models() -> Vec<DriverModelInfo> {
    [
        ("gpt-5.4", "GPT-5.4", "Flagship reasoning"),
        ("gpt-5.3-codex", "GPT-5.3 Codex", "Coding & proof scripts"),
        ("o3", "o3", "Deep math reasoning"),
        ("o4-mini", "o4-mini", "Fast reasoning"),
    ]
    .into_iter()
    .map(|(id, label, note)| DriverModelInfo::new(id, label, "preset", Some(note.into()), false))
    .collect()
}

async fn probe_cli_catalog(
    name: String,
    cmd: Vec<String>,
    runnable: bool,
    unattended_flag: Option<String>,
    default_cooldown: Option<String>,
    ctx: CliCatalogProbeCtx<'_>,
) -> DriverCatalogEntry {
    let bin = cmd.first().cloned().unwrap_or_default();
    let family = detect_cli_family(&bin);
    let configured_model = cli_flag_value(&cmd, "--model")
        .or_else(|| cli_flag_value(&cmd, "-m"))
        .map(|s| s.to_string());
    let mut models: Vec<DriverModelInfo> = Vec::new();
    let probe_blocked = is_probe_binary_blocked(ctx.ws_root, &bin);
    let mut auth_ok = runnable && !probe_blocked;
    let mut auth_status = if probe_blocked {
        format!("Blocked during read-only probe (`{bin}` is relative or inside workspace)")
    } else if runnable {
        format!("CLI ready (`{bin}`)")
    } else {
        format!("Missing binary `{bin}` on PATH")
    };
    let mut billing_note: Option<String> = None;
    let supports_effort = matches!(
        family,
        CliFamily::Claude | CliFamily::Codex | CliFamily::Agy
    );

    if runnable && !probe_blocked {
        match family {
            CliFamily::Agy => {
                match super::detect_agy_byok_provider() {
                    Ok(Some((path, provider))) => {
                        billing_note = Some(format!(
                            "{} sets modelProvider=\"{provider}\" (BYOK API billing; blocked in Quota-only mode).",
                            path.display()
                        ));
                    }
                    Err(e) => {
                        billing_note = Some(format!(
                            "Could not parse agy settings.json ({e}); blocked in Quota-only mode."
                        ));
                    }
                    Ok(None) => {}
                }
                let mut probe_cmd = Command::new(&bin);
                probe_cmd.arg("models");
                if !ctx.allow_api_billing {
                    for var in super::cli::QUOTA_ONLY_SCRUB_ENV_VARS {
                        probe_cmd.env_remove(var);
                    }
                }
                match run_command_bounded(probe_cmd, None, Some(Duration::from_secs(4)), None).await
                {
                    Ok(RunOutcome::Completed { status, stdout, .. }) if status.success() => {
                        let parsed = parse_agy_models_output(&String::from_utf8_lossy(&stdout));
                        if parsed.is_empty() {
                            auth_status = "CLI ready (`agy models` returned empty list)".into();
                        } else {
                            auth_status = format!("CLI ready · {} live models", parsed.len());
                            for (id, label) in parsed {
                                let baked = agy_model_disallows_effort_flag(&id);
                                let tier_note = describe_agy_model_tier(&id);
                                models.push(DriverModelInfo::new(
                                    id, label, "live", tier_note, baked,
                                ));
                            }
                        }
                    }
                    Ok(RunOutcome::Completed { status, stderr, .. }) => {
                        let err = String::from_utf8_lossy(&stderr);
                        let classified = classify_driver_error(&err);
                        auth_ok = false;
                        auth_status = format!(
                            "`agy models` failed (exit {:?}): {}",
                            status.code(),
                            classified.short_line
                        );
                    }
                    _ => {
                        auth_status = "CLI ready (`agy models` timed out; type custom slug)".into();
                    }
                }
            }
            CliFamily::Claude => {
                if let Some(st) = probe_claude_cli_auth(&bin, ctx.allow_api_billing).await {
                    if st.logged_in {
                        auth_ok = true;
                        auth_status = format!("Logged in ({})", st.auth_method);
                        if ctx.anthropic_key_set {
                            billing_note = Some(if ctx.allow_api_billing {
                                "ANTHROPIC_API_KEY is exported — `claude` bills API instead of Pro/Max subscription."
                                    .into()
                            } else {
                                "ANTHROPIC_API_KEY is exported (stripped in Subscriptions-only mode)."
                                    .into()
                            });
                        }
                    } else if ctx.anthropic_key_set && ctx.allow_api_billing {
                        auth_ok = true;
                        auth_status = "API key (ANTHROPIC_API_KEY)".into();
                        billing_note = Some(
                            "Using metered ANTHROPIC_API_KEY (not logged into claude.ai).".into(),
                        );
                    } else if ctx.anthropic_key_set {
                        auth_ok = false;
                        auth_status =
                            "Not logged in (Subscriptions-only mode strips ANTHROPIC_API_KEY)"
                                .into();
                        billing_note = Some(
                            "Run `claude auth login` or enable Allow API keys in Settings.".into(),
                        );
                    } else {
                        auth_ok = false;
                        auth_status = "Not logged in — run `claude auth login`".into();
                    }
                } else if ctx.anthropic_key_set {
                    billing_note = Some(if ctx.allow_api_billing {
                        "ANTHROPIC_API_KEY is exported — `claude` bills API instead of Pro/Max subscription."
                            .into()
                    } else {
                        "ANTHROPIC_API_KEY is exported (stripped in Subscriptions-only mode)."
                            .into()
                    });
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
                    models.push(DriverModelInfo::new(
                        id,
                        label,
                        "preset",
                        Some(note.into()),
                        false,
                    ));
                }
            }
            CliFamily::Codex => {
                if let Some(st) = codex_env_auth_status(ctx.allow_api_billing) {
                    auth_status = st;
                }
                models.extend(codex_preset_models());
            }
            CliFamily::Gemini => {
                for (id, label, note) in [
                    ("gemini-2.5-pro", "Gemini 2.5 Pro", "Reasoning tier"),
                    (
                        "gemini-2.5-flash",
                        "Gemini 2.5 Flash",
                        "Fast / higher quota",
                    ),
                ] {
                    models.push(DriverModelInfo::new(
                        id,
                        label,
                        "preset",
                        Some(note.into()),
                        false,
                    ));
                }
            }
            CliFamily::Custom => {}
        }
    }

    if let Some(ref cm) = configured_model
        && !models.iter().any(|m| m.id == *cm)
    {
        models.insert(
            0,
            DriverModelInfo::new(
                cm.clone(),
                format!("{cm} (configured)"),
                "configured",
                Some("Pinned in drivers.toml".into()),
                family == CliFamily::Agy && agy_model_disallows_effort_flag(cm),
            ),
        );
    }

    DriverCatalogEntry {
        name,
        kind: "cli".into(),
        family: family.as_str().into(),
        model_family: None,
        runnable,
        auth_ok,
        auth_status,
        billing_note,
        default_model: configured_model,
        supports_effort,
        unattended_flag,
        default_cooldown,
        detected_context_length: None,
        probe_warnings: Vec::new(),
        models,
    }
}

const RECOMMENDED_MIN_CONTEXT_TOKENS: u64 = 32_768;

fn extract_model_context_length(item: &serde_json::Value) -> Option<u64> {
    item.get("max_model_len")
        .or_else(|| item.get("context_length"))
        .or_else(|| item.get("max_context_length"))
        .or_else(|| item.get("meta").and_then(|m| m.get("n_ctx_train")))
        .and_then(|v| v.as_u64())
        .filter(|&n| n > 0)
}

fn origin_base_url(base_url: &str) -> Option<String> {
    let parsed = url::Url::parse(base_url).ok()?;
    let host = parsed.host_str()?;
    let port_suffix = parsed.port().map(|p| format!(":{p}")).unwrap_or_default();
    Some(format!("{}://{host}{port_suffix}", parsed.scheme()))
}

async fn probe_llama_server_props(
    client: &reqwest::Client,
    origin: &str,
    bearer: Option<&str>,
) -> Option<u64> {
    let url = format!("{origin}/props");
    let mut req = client.get(&url);
    if let Some(k) = bearer {
        req = req.bearer_auth(k);
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = super::read_bounded_http_body(resp, 512 * 1024, &url, None)
        .await
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    v.get("default_generation_settings")
        .and_then(|d| d.get("n_ctx"))
        .or_else(|| v.get("n_ctx"))
        .and_then(|x| x.as_u64())
        .filter(|&n| n > 0)
}

async fn probe_ollama_context(client: &reqwest::Client, origin: &str, model: &str) -> Option<u64> {
    let ps_url = format!("{origin}/api/ps");
    if let Ok(resp) = client.get(&ps_url).send().await
        && resp.status().is_success()
        && let Ok(bytes) = super::read_bounded_http_body(resp, 512 * 1024, &ps_url, None).await
        && let Ok(v) = serde_json::from_slice::<serde_json::Value>(&bytes)
        && let Some(arr) = v.get("models").and_then(|m| m.as_array())
    {
        for entry in arr {
            let name = entry
                .get("name")
                .or_else(|| entry.get("model"))
                .and_then(|s| s.as_str())
                .unwrap_or("");
            if (name == model || name.starts_with(&format!("{model}:")))
                && let Some(ctx) = entry
                    .get("context_length")
                    .and_then(|x| x.as_u64())
                    .filter(|&n| n > 0)
            {
                return Some(ctx);
            }
        }
    }
    let show_url = format!("{origin}/api/show");
    let resp = client
        .post(&show_url)
        .json(&serde_json::json!({ "name": model }))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = super::read_bounded_http_body(resp, 1024 * 1024, &show_url, None)
        .await
        .ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    if let Some(params) = v.get("parameters").and_then(|p| p.as_str()) {
        for line in params.lines() {
            let mut toks = line.split_whitespace();
            if toks.next() == Some("num_ctx")
                && let Some(n) = toks.next().and_then(|s| s.parse::<u64>().ok())
                && n > 0
            {
                return Some(n);
            }
        }
    }
    v.get("model_info")
        .and_then(|m| m.as_object())
        .and_then(|obj| {
            obj.iter()
                .find(|(k, _)| k.ends_with(".context_length"))
                .and_then(|(_, val)| val.as_u64())
        })
        .filter(|&n| n > 0)
}

struct OpenAiCompatProbeInput {
    name: String,
    metered: bool,
    base_url: String,
    model: String,
    api_key_env: Option<String>,
    max_tokens: Option<u32>,
    billing_exempt: bool,
    runnable: bool,
    allow_api_billing: bool,
    unattended_flag: Option<String>,
    default_cooldown: Option<String>,
}

async fn probe_openai_compat_catalog(input: OpenAiCompatProbeInput) -> DriverCatalogEntry {
    let OpenAiCompatProbeInput {
        name,
        metered,
        base_url,
        model,
        api_key_env,
        max_tokens,
        billing_exempt,
        runnable,
        allow_api_billing,
        unattended_flag,
        default_cooldown,
    } = input;
    let is_local = crate::drivers::is_loopback_http_url(&base_url);
    let display_base_url = crate::drivers::redact_url_for_display(&base_url);
    let bearer_key = api_key_env
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|env_name| std::env::var(env_name).ok())
        .filter(|v| !v.trim().is_empty());

    let auth_status = match api_key_env.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(k) if runnable => format!("API key set (`{k}`)"),
        Some(k) => format!("Missing env `{k}`"),
        None if runnable => format!("Local server reachable ({display_base_url})"),
        None => format!("Local server unreachable ({display_base_url})"),
    };
    let mut models = vec![DriverModelInfo::new(
        model.clone(),
        format!("{model} (default)"),
        "configured",
        Some(if is_local {
            "Local OpenAI-compat endpoint".into()
        } else {
            "Configured in drivers.toml".into()
        }),
        false,
    )];

    let mut detected_context_length: Option<u64> = None;
    let mut live_ids: Vec<String> = Vec::new();
    let mut probe_warnings: Vec<String> = Vec::new();

    if let Some(mt) = max_tokens
        && mt <= 4096
    {
        probe_warnings.push(format!(
            "configured max_tokens ({mt}) is <= 4096 and may truncate reasoning models"
        ));
    }

    let can_http_probe = runnable && (is_local || billing_exempt || allow_api_billing);
    if can_http_probe && let Ok(client) = http_driver_client(LOCAL_MODELS_PROBE_TIMEOUT, is_local) {
        let url = format!("{}/models", base_url.trim_end_matches('/'));
        let probe_fut = async {
            let mut req = client.get(&url);
            if let Some(ref k) = bearer_key {
                req = req.bearer_auth(k);
            }
            let resp = req.send().await.ok()?;
            if !resp.status().is_success() {
                return None;
            }
            let bytes = super::read_bounded_http_body(resp, 2 * 1024 * 1024, &url, None)
                .await
                .ok()?;
            serde_json::from_slice::<serde_json::Value>(&bytes).ok()
        };
        if let Ok(Some(v)) = tokio::time::timeout(LOCAL_MODELS_PROBE_TIMEOUT, probe_fut).await
            && let Some(arr) = v.get("data").and_then(|d| d.as_array())
        {
            for item in arr {
                let Some(id) = item.get("id").and_then(|s| s.as_str()) else {
                    continue;
                };
                live_ids.push(id.to_string());
                let ctx = extract_model_context_length(item);
                if id == model
                    && let Some(c) = ctx
                {
                    detected_context_length = Some(c);
                    if let Some(first) = models.first_mut() {
                        first.context_length = Some(c);
                    }
                }
                if !models.iter().any(|m| m.id == id) {
                    let mut info = DriverModelInfo::new(
                        id,
                        id,
                        "live",
                        Some(if is_local {
                            "Loaded on local server".into()
                        } else {
                            "Listed by endpoint /v1/models".into()
                        }),
                        false,
                    );
                    info.context_length = ctx;
                    models.push(info);
                }
            }
        }

        if (is_local || billing_exempt)
            && detected_context_length.is_none()
            && let Some(origin) = origin_base_url(&base_url)
        {
            let extra_ctx = tokio::time::timeout(LOCAL_MODELS_PROBE_TIMEOUT, async {
                if let Some(c) =
                    probe_llama_server_props(&client, &origin, bearer_key.as_deref()).await
                {
                    return Some(c);
                }
                probe_ollama_context(&client, &origin, &model).await
            })
            .await
            .ok()
            .flatten();
            if let Some(c) = extra_ctx {
                detected_context_length = Some(c);
                if let Some(first) = models.first_mut() {
                    first.context_length = Some(c);
                }
            }
        }
    }

    if let Some(ctx) = detected_context_length
        && ctx < RECOMMENDED_MIN_CONTEXT_TOKENS
    {
        probe_warnings.push(format!(
            "detected context length ({ctx}) is below the {RECOMMENDED_MIN_CONTEXT_TOKENS} token floor recommended for reasoning audits"
        ));
    }
    if (is_local || billing_exempt)
        && !live_ids.is_empty()
        && !live_ids.iter().any(|id| id == &model)
    {
        probe_warnings.push(format!(
            "configured default model `{model}` not found in endpoint `/v1/models` ({} model(s) loaded)",
            live_ids.len()
        ));
    }

    let billing_note = if billing_exempt {
        Some("Self-hosted endpoint (`billing_exempt = true`, allowed in Quota-only mode)".into())
    } else if !metered {
        Some("Local keyless endpoint (no API billing)".into())
    } else if api_key_env
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
    {
        Some("Metered API endpoint (blocked in Quota-only mode)".into())
    } else {
        Some("Remote endpoint (blocked in Quota-only mode)".into())
    };
    let base_low = base_url.to_ascii_lowercase();
    let supports_effort = base_low.contains("api.openai.com")
        || base_low.contains("openrouter.ai")
        || super::openai_compat::is_gpt_oss_model(&model);
    DriverCatalogEntry {
        name,
        kind: "openai_compat".into(),
        family: "openai_compat".into(),
        model_family: None,
        runnable,
        auth_ok: runnable,
        auth_status,
        billing_note,
        default_model: Some(model),
        supports_effort,
        unattended_flag,
        default_cooldown,
        detected_context_length,
        probe_warnings,
        models,
    }
}

fn probe_anthropic_catalog(
    name: String,
    model: String,
    api_key_env: String,
    runnable: bool,
    unattended_flag: Option<String>,
    default_cooldown: Option<String>,
) -> DriverCatalogEntry {
    let auth_status = if runnable {
        format!("API key set (`{api_key_env}`)")
    } else {
        format!("Missing env `{api_key_env}`")
    };
    let mut models = vec![DriverModelInfo::new(
        model.clone(),
        format!("{model} (default)"),
        "configured",
        Some("Configured in drivers.toml".into()),
        false,
    )];
    for (id, label, note) in [
        ("claude-opus-4-6", "Claude Opus 4.6", "Flagship reasoning"),
        (
            "claude-sonnet-4-6",
            "Claude Sonnet 4.6",
            "Balanced reasoning",
        ),
        ("claude-haiku-4-5", "Claude Haiku 4.5", "Fast / low cost"),
    ] {
        if !models.iter().any(|m| m.id == id) {
            models.push(DriverModelInfo::new(
                id,
                label,
                "preset",
                Some(note.into()),
                false,
            ));
        }
    }
    DriverCatalogEntry {
        name,
        kind: "anthropic".into(),
        family: "anthropic".into(),
        model_family: None,
        runnable,
        auth_ok: runnable,
        auth_status,
        billing_note: Some("Metered Anthropic API".into()),
        default_model: Some(model),
        supports_effort: true,
        unattended_flag,
        default_cooldown,
        detected_context_length: None,
        probe_warnings: Vec::new(),
        models,
    }
}

fn enrich_catalog_entry(
    entry: &mut DriverCatalogEntry,
    drivers: &DriversFile,
    agg_by_driver_model: &BTreeMap<(String, String), LedgerModelAgg>,
    cooldowns: &BTreeMap<(String, String), String>,
) {
    // Merge any historical models from `.ledger/` not already listed
    let ledger_models_for_drv: Vec<String> = agg_by_driver_model
        .keys()
        .filter(|(d, _)| d == &entry.name)
        .map(|(_, m)| m.clone())
        .collect();
    for lm in ledger_models_for_drv {
        if !entry.models.iter().any(|m| model_matches_key(&m.id, &lm)) {
            let effort_baked = entry.family == "agy" && agy_model_disallows_effort_flag(&lm);
            entry.models.push(DriverModelInfo::new(
                lm.clone(),
                lm,
                "ledger",
                Some("Seen in local run ledger".into()),
                effort_baked,
            ));
        }
    }

    let drv_cfg_opt = drivers.drivers.get(&entry.name);
    entry.model_family = infer_model_family(entry.default_model.as_deref(), drv_cfg_opt);

    // Enrich each model with matching ledger stats, inferred model family, and cooldowns
    for m in &mut entry.models {
        m.model_family = infer_model_family(Some(&m.id), drv_cfg_opt);
        let mut total_runs = 0usize;
        let mut total_ok = 0usize;
        let mut total_wall = 0u64;
        let mut total_usage = TokenUsage::default();
        let mut usage_runs = 0usize;
        for ((d, lm), agg) in agg_by_driver_model {
            if d == &entry.name && model_matches_key(&m.id, lm) {
                total_runs += agg.runs;
                total_ok += agg.ok_runs;
                total_wall += agg.total_wall_ms;
                total_usage += &agg.total_usage;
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
                    input_tokens: total_usage.input_tokens / usage_runs as u64,
                    cache_write_tokens: total_usage.cache_write_tokens / usage_runs as u64,
                    cache_read_tokens: total_usage.cache_read_tokens / usage_runs as u64,
                    output_tokens: total_usage.output_tokens / usage_runs as u64,
                    reasoning_tokens: total_usage.reasoning_tokens / usage_runs as u64,
                };
                m.ledger_avg_tokens = Some(format_usage_compact(&u));
            }
        }
        m.cooldown = find_cooldown_for_model(&entry.name, &m.id, cooldowns);
    }
}

pub async fn probe_driver_catalog_optional_ws(
    ws_root: Option<&Path>,
    drivers: &DriversFile,
    cooldowns: &BTreeMap<(String, String), String>,
    ledger_entries: &[crate::model::RunLedgerEntry],
    allow_api_billing: bool,
) -> Vec<DriverCatalogEntry> {
    let agg_by_driver_model = aggregate_ledger_models(ledger_entries);
    let anthropic_key_set = std::env::var("ANTHROPIC_API_KEY").is_ok_and(|v| !v.trim().is_empty());
    let ws_root_owned = ws_root.map(Path::to_path_buf);

    let mut handles = Vec::new();
    for (name, cfg) in &drivers.drivers {
        let name = name.clone();
        let cfg = cfg.clone();
        let cooldowns_c = cooldowns.clone();
        let ws_root_c = ws_root_owned.clone();
        handles.push(tokio::spawn(async move {
            let runnable = is_driver_runnable(&cfg);
            let metered = super::is_metered_http_driver(&cfg);
            let default_cooldown = cooldowns_c
                .get(&(name.clone(), "*".into()))
                .or_else(|| cooldowns_c.get(&(name.clone(), String::new())))
                .cloned();
            let unattended_flag =
                dev_driver_unattended_flag_description(&cfg).map(|s| s.to_string());
            match cfg {
                DriverConfig::Cli { cmd, .. } => {
                    probe_cli_catalog(
                        name,
                        cmd,
                        runnable,
                        unattended_flag,
                        default_cooldown,
                        CliCatalogProbeCtx {
                            ws_root: ws_root_c.as_deref(),
                            anthropic_key_set,
                            allow_api_billing,
                        },
                    )
                    .await
                }
                DriverConfig::OpenAiCompat {
                    base_url,
                    model,
                    api_key_env,
                    max_tokens,
                    billing_exempt,
                    ..
                } => {
                    probe_openai_compat_catalog(OpenAiCompatProbeInput {
                        name,
                        metered,
                        base_url,
                        model,
                        api_key_env,
                        max_tokens,
                        billing_exempt,
                        runnable,
                        allow_api_billing,
                        unattended_flag,
                        default_cooldown,
                    })
                    .await
                }
                DriverConfig::Anthropic {
                    model, api_key_env, ..
                } => probe_anthropic_catalog(
                    name,
                    model,
                    api_key_env,
                    runnable,
                    unattended_flag,
                    default_cooldown,
                ),
            }
        }));
    }

    let mut entries = Vec::with_capacity(handles.len());
    for h in handles {
        if let Ok(mut entry) = h.await {
            enrich_catalog_entry(&mut entry, drivers, &agg_by_driver_model, cooldowns);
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
