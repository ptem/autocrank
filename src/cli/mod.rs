pub(crate) mod doctor;
pub(crate) mod referee;
pub(crate) mod source;
pub(crate) mod sync;

use crate::merkle::CardKey;
use crate::model::EffortLevel;
use crate::workspace::Workspace;
use anyhow::{Result, anyhow, bail};
use std::path::PathBuf;

pub(crate) fn resolve_root(explicit: Option<PathBuf>) -> Result<PathBuf> {
    match explicit {
        Some(p) => Ok(p),
        None => Workspace::find_root(&std::env::current_dir()?),
    }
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
