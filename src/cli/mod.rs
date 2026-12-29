pub(crate) mod cards;
pub(crate) mod cards_extract;
pub(crate) mod cook;
pub(crate) mod crystallize;
pub(crate) mod doctor;
pub(crate) mod manuscript;
pub(crate) mod manuscript_audit;
pub(crate) mod manuscript_ops;
pub(crate) mod manuscript_struct;
pub(crate) mod ops;
pub(crate) mod referee;
pub(crate) mod serve;
pub(crate) mod source;
pub(crate) mod spool;
pub(crate) mod sync;
pub(crate) mod telemetry;
pub(crate) mod threads;
pub(crate) mod triage;
pub(crate) mod trust;
pub(crate) mod upgrade;

use crate::merkle::CardKey;
use crate::model::{EffortLevel, VerificationMode};
use crate::workspace::Workspace;
use anyhow::{Result, anyhow, bail};
use clap::ValueEnum;
use std::io::IsTerminal;
use std::path::PathBuf;

/// Enforce an interactive human-only CLI gate using the live stdin TTY and process environment.
pub(crate) fn require_human_tty(action: &str) -> Result<()> {
    crate::library::check_human_only_gate(action, std::io::stdin().is_terminal(), |k| {
        std::env::var(k).ok()
    })
}

/// Enforce an interactive human-only CLI gate when stdin may be piped (e.g. `pbpaste | autocrank
/// referee record ... --stdin`): accepts a real human terminal on stdin or stderr while still
/// rejecting agent shells (`AGENT_ENV_VARS`) and non-interactive automated subprocesses.
pub(crate) fn require_human_tty_for_piped(action: &str) -> Result<()> {
    let has_tty = std::io::stdin().is_terminal() || std::io::stderr().is_terminal();
    crate::library::check_human_only_gate(action, has_tty, |k| std::env::var(k).ok())
}

/// Resolve whether metered API billing is permitted for a CLI invocation.
///
/// Explicit `--allow-api-billing` overrides fail closed without an interactive human TTY.
/// Ambient `AUTOCRANK_ALLOW_API_BILLING=1` in a non-interactive or agent session falls back to
/// Quota-only with a warning instead of aborting subscription-CLI runs.
pub(crate) fn resolve_allow_api_billing_cli(
    eff: &crate::settings::EffectiveSettings,
    cli_flag: bool,
) -> Result<bool> {
    resolve_allow_api_billing_inner(
        eff.driver_billing,
        cli_flag,
        crate::settings::allow_api_billing_env(),
        || require_human_tty("allow API billing"),
    )
}

fn resolve_allow_api_billing_inner(
    mode: crate::settings::DriverBillingMode,
    cli_flag: bool,
    env_override: bool,
    check_human_tty: impl FnOnce() -> Result<()>,
) -> Result<bool> {
    if mode == crate::settings::DriverBillingMode::AllowApiKey {
        return Ok(true);
    }
    if cli_flag {
        check_human_tty()?;
        return Ok(true);
    }
    if env_override {
        if check_human_tty().is_ok() {
            return Ok(true);
        }
        eprintln!(
            "[billing] ignoring `AUTOCRANK_ALLOW_API_BILLING` in non-interactive or agent session; staying in Quota-only mode (enable Allow API keys in Settings -> Drivers & Sync for headless runs)."
        );
    }
    Ok(false)
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum ModeArg {
    Informal,
    Hybrid,
    Formal,
}

impl From<ModeArg> for VerificationMode {
    fn from(m: ModeArg) -> Self {
        match m {
            ModeArg::Informal => VerificationMode::Informal,
            ModeArg::Hybrid => VerificationMode::Hybrid,
            ModeArg::Formal => VerificationMode::Formal,
        }
    }
}

pub(crate) fn resolve_root(explicit: Option<PathBuf>) -> Result<PathBuf> {
    match explicit {
        Some(p) => Ok(p),
        None => Workspace::find_root(&std::env::current_dir()?),
    }
}

pub(crate) fn validate_thread_filter(ws: &Workspace, thread: Option<&str>) -> Result<()> {
    if let Some(tf) = thread
        && !ws.threads.contains_key(tf)
    {
        bail!("unknown thread `{tf}`");
    }
    Ok(())
}

pub(crate) fn resolve_for_card_arg(
    ws: &Workspace,
    thread: Option<&str>,
    raw_for: &str,
    check_thread_conflict: bool,
) -> Result<CardKey> {
    let raw_t = raw_for.trim();
    if let Some((t_part, c_part)) = raw_t.split_once('/') {
        if check_thread_conflict
            && let Some(explicit_t) = thread
            && explicit_t != t_part
        {
            bail!(
                "conflicting `--thread {explicit_t}` and `--for {t_part}/{c_part}` (omit `--thread` or pass `--thread {t_part}`)"
            );
        }
        let Some(td) = ws.threads.get(t_part) else {
            if check_thread_conflict {
                bail!("unknown card `{t_part}/{c_part}`");
            }
            bail!("unknown thread `{t_part}` in `--for {raw_t}`");
        };
        if !td.claims.contains_key(c_part) {
            bail!("unknown card `{t_part}/{c_part}`");
        }
        Ok(CardKey::new(t_part, c_part))
    } else if let Some(tf) = thread {
        if ws.card(tf, raw_t).is_none() {
            bail!("unknown card `{tf}/{raw_t}`");
        }
        Ok(CardKey::new(tf, raw_t))
    } else {
        let matches: Vec<CardKey> = ws
            .threads
            .iter()
            .filter(|(_, td)| td.claims.contains_key(raw_t))
            .map(|(t_slug, _)| CardKey::new(t_slug, raw_t))
            .collect();
        match matches.as_slice() {
            [only] => Ok(only.clone()),
            [] => bail!("unknown card `{raw_t}`"),
            many => {
                let list: Vec<String> = many
                    .iter()
                    .map(|k| format!("{}/{}", k.thread, k.card))
                    .collect();
                bail!(
                    "ambiguous card `{raw_t}` (matches: {}); specify `<thread>/{raw_t}`",
                    list.join(", ")
                );
            }
        }
    }
}

pub(crate) fn resolve_prompt_args(
    role_flag: Option<String>,
    args: &[String],
) -> Result<(String, String, Option<String>)> {
    match (role_flag, args) {
        (Some(r), [t]) => Ok((r, t.clone(), None)),
        (Some(r), [t, c]) => Ok((r, t.clone(), Some(c.clone()))),
        (Some(_), [_, _, ..]) => bail!(
            "too many positional arguments when `--role` is passed; expected `<THREAD> [CLAIM]`"
        ),
        (Some(_), []) => {
            bail!(
                "missing `<THREAD>` argument; expected `autocrank prompt --role <ROLE> <THREAD> [CLAIM]`"
            )
        }
        (None, [r, t]) => Ok((r.clone(), t.clone(), None)),
        (None, [r, t, c]) => Ok((r.clone(), t.clone(), Some(c.clone()))),
        (None, [_]) => bail!(
            "missing `<THREAD>` argument; expected `autocrank prompt <ROLE> <THREAD> [CLAIM]` or `--role <ROLE> <THREAD> [CLAIM]`"
        ),
        (None, []) => {
            bail!("missing arguments; expected `autocrank prompt <ROLE> <THREAD> [CLAIM]`")
        }
        (None, [_, _, _, ..]) => {
            bail!("too many positional arguments; expected `<ROLE> <THREAD> [CLAIM]`")
        }
    }
}

pub(crate) fn parse_effort_flag(
    flag_name: &str,
    raw: Option<&str>,
    default: EffortLevel,
) -> Result<EffortLevel> {
    match raw {
        Some(v) => EffortLevel::parse(v).ok_or_else(|| {
            anyhow!("invalid `{flag_name}` value `{v}` (expected low | medium | high | max)")
        }),
        None => Ok(default),
    }
}

pub(crate) fn parse_optional_effort_flag(
    flag_name: &str,
    raw: Option<&str>,
) -> Result<Option<EffortLevel>> {
    match raw {
        Some(v) => EffortLevel::parse(v).map(Some).ok_or_else(|| {
            anyhow!("invalid `{flag_name}` value `{v}` (expected low | medium | high | max)")
        }),
        None => Ok(None),
    }
}

pub(crate) fn resolve_driver_name(explicit: Option<String>, default: Option<String>) -> String {
    explicit.or(default).unwrap_or_else(|| "claude-code".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::CardKind;
    use crate::workspace::{create_card_with_seed, create_thread, init_workspace};

    #[test]
    fn resolve_driver_name_prefers_explicit_then_default_then_claude_code() {
        assert_eq!(
            resolve_driver_name(Some("codex".into()), Some("gemini".into())),
            "codex"
        );
        assert_eq!(resolve_driver_name(None, Some("gemini".into())), "gemini");
        assert_eq!(resolve_driver_name(None, None), "claude-code");
    }

    #[test]
    fn parse_effort_flags_accept_valid_values_and_reject_invalid() {
        assert_eq!(
            parse_effort_flag("--effort", None, EffortLevel::Medium).unwrap(),
            EffortLevel::Medium
        );
        assert_eq!(
            parse_effort_flag("--effort", Some("high"), EffortLevel::Low).unwrap(),
            EffortLevel::High
        );
        assert_eq!(
            parse_effort_flag("--effort", Some("MAX"), EffortLevel::Low).unwrap(),
            EffortLevel::Max
        );
        let err = parse_effort_flag("--effort", Some("ultra"), EffortLevel::Low).unwrap_err();
        assert!(err.to_string().contains("--effort"));

        assert_eq!(parse_optional_effort_flag("--e", None).unwrap(), None);
        assert_eq!(
            parse_optional_effort_flag("--e", Some("low")).unwrap(),
            Some(EffortLevel::Low)
        );
        assert!(parse_optional_effort_flag("--e", Some("nope")).is_err());
    }

    #[test]
    fn resolve_prompt_args_handles_flag_and_positional_forms() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        assert_eq!(
            resolve_prompt_args(Some("referee".into()), &s(&["main"])).unwrap(),
            ("referee".into(), "main".into(), None)
        );
        assert_eq!(
            resolve_prompt_args(Some("referee".into()), &s(&["main", "c1"])).unwrap(),
            ("referee".into(), "main".into(), Some("c1".into()))
        );
        assert!(resolve_prompt_args(Some("referee".into()), &s(&[])).is_err());
        assert!(resolve_prompt_args(Some("referee".into()), &s(&["main", "c1", "x"])).is_err());

        assert_eq!(
            resolve_prompt_args(None, &s(&["scout", "main"])).unwrap(),
            ("scout".into(), "main".into(), None)
        );
        assert_eq!(
            resolve_prompt_args(None, &s(&["scout", "main", "c1"])).unwrap(),
            ("scout".into(), "main".into(), Some("c1".into()))
        );
        assert!(resolve_prompt_args(None, &s(&[])).is_err());
        assert!(resolve_prompt_args(None, &s(&["scout"])).is_err());
        assert!(resolve_prompt_args(None, &s(&["scout", "main", "c1", "x"])).is_err());
    }

    #[test]
    fn validate_thread_filter_and_resolve_for_card_arg_cover_conflicts_and_ambiguity() {
        let dir = tempfile::tempdir().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
        create_thread(dir.path(), "t2", "T2", "Q2?", VerificationMode::Hybrid).unwrap();
        create_card_with_seed(
            dir.path(),
            "t1",
            "Unique card",
            CardKind::Claim,
            Some("unique"),
            None,
            None,
        )
        .unwrap();
        create_card_with_seed(
            dir.path(),
            "t1",
            "Shared card",
            CardKind::Claim,
            Some("shared"),
            None,
            None,
        )
        .unwrap();
        create_card_with_seed(
            dir.path(),
            "t2",
            "Shared card two",
            CardKind::Claim,
            Some("shared"),
            None,
            None,
        )
        .unwrap();
        let ws = Workspace::load(dir.path()).unwrap();

        assert!(validate_thread_filter(&ws, None).is_ok());
        assert!(validate_thread_filter(&ws, Some("t1")).is_ok());
        assert!(validate_thread_filter(&ws, Some("missing")).is_err());

        // Qualified thread/card with conflict enforcement on vs off.
        assert_eq!(
            resolve_for_card_arg(&ws, Some("t1"), "t1/unique", true).unwrap(),
            CardKey::new("t1", "unique")
        );
        let conflict = resolve_for_card_arg(&ws, Some("t2"), "t1/unique", true).unwrap_err();
        assert!(conflict.to_string().contains("conflicting `--thread t2`"));
        assert_eq!(
            resolve_for_card_arg(&ws, Some("t2"), "t1/unique", false).unwrap(),
            CardKey::new("t1", "unique")
        );

        // Missing thread / card errors.
        assert!(
            resolve_for_card_arg(&ws, None, "nope/unique", true)
                .unwrap_err()
                .to_string()
                .contains("unknown card `nope/unique`")
        );
        assert!(
            resolve_for_card_arg(&ws, None, "nope/unique", false)
                .unwrap_err()
                .to_string()
                .contains("unknown thread `nope`")
        );
        assert!(resolve_for_card_arg(&ws, None, "t1/nope", true).is_err());

        // Bare card with explicit thread filter.
        assert_eq!(
            resolve_for_card_arg(&ws, Some("t2"), "shared", true).unwrap(),
            CardKey::new("t2", "shared")
        );
        assert!(resolve_for_card_arg(&ws, Some("t2"), "unique", true).is_err());

        // Bare card across workspace: unique resolves, missing errors, duplicate reports ambiguity.
        assert_eq!(
            resolve_for_card_arg(&ws, None, "unique", true).unwrap(),
            CardKey::new("t1", "unique")
        );
        assert!(resolve_for_card_arg(&ws, None, "missing", true).is_err());
        let ambig = resolve_for_card_arg(&ws, None, "shared", true).unwrap_err();
        let msg = ambig.to_string();
        assert!(msg.contains("ambiguous card `shared`"));
        assert!(msg.contains("t1/shared") && msg.contains("t2/shared"));
    }

    #[test]
    fn resolve_allow_api_billing_gates_flag_and_degrades_ambient_env_without_tty() {
        use crate::settings::DriverBillingMode;
        let ok_tty = || Ok(());
        let no_tty = || Err(anyhow!("non-interactive"));

        assert!(
            resolve_allow_api_billing_inner(DriverBillingMode::AllowApiKey, false, false, no_tty)
                .unwrap()
        );
        assert!(
            !resolve_allow_api_billing_inner(DriverBillingMode::QuotaOnly, false, false, no_tty)
                .unwrap()
        );
        // Explicit `--allow-api-billing` fails closed without an interactive human TTY.
        assert!(
            resolve_allow_api_billing_inner(DriverBillingMode::QuotaOnly, true, false, no_tty)
                .is_err()
        );
        assert!(
            resolve_allow_api_billing_inner(DriverBillingMode::QuotaOnly, true, false, ok_tty)
                .unwrap()
        );
        // Ambient `AUTOCRANK_ALLOW_API_BILLING=1` degrades safely to Quota-only without TTY
        // instead of aborting subscription-CLI runs, and activates with an interactive TTY.
        assert!(
            !resolve_allow_api_billing_inner(DriverBillingMode::QuotaOnly, false, true, no_tty)
                .unwrap()
        );
        assert!(
            resolve_allow_api_billing_inner(DriverBillingMode::QuotaOnly, false, true, ok_tty)
                .unwrap()
        );
    }
}
