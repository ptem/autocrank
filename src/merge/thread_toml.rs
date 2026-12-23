use super::{MergeOutcome, StructuredFileKind, merge_toml_tables_3way};
use crate::model::{ThreadConfig, ThreadStatus};
use anyhow::{Context, Result, anyhow};
use std::collections::{BTreeMap, BTreeSet};

fn merge_string_set_3way(base: &[String], ours: &[String], theirs: &[String]) -> Vec<String> {
    let b: BTreeSet<&str> = base.iter().map(String::as_str).collect();
    let o: BTreeSet<&str> = ours.iter().map(String::as_str).collect();
    let t: BTreeSet<&str> = theirs.iter().map(String::as_str).collect();
    let mut out: BTreeSet<String> = BTreeSet::new();
    for s in o.intersection(&t) {
        out.insert((*s).to_string());
    }
    for s in o.difference(&b) {
        out.insert((*s).to_string());
    }
    for s in t.difference(&b) {
        out.insert((*s).to_string());
    }
    out.into_iter().collect()
}

fn merge_scalar<T: PartialEq>(
    name: &str,
    base: Option<&T>,
    ours: T,
    theirs: T,
    conflicts: &mut Vec<String>,
) -> T {
    if ours == theirs || base.is_some_and(|b| *b == theirs) {
        ours
    } else if base.is_some_and(|b| *b == ours) {
        theirs
    } else {
        conflicts.push(format!("divergent edits to `thread.toml` field `{name}`"));
        ours
    }
}

fn merge_map_3way<V: PartialEq + Clone>(
    label: &str,
    base: Option<&BTreeMap<String, V>>,
    ours: &BTreeMap<String, V>,
    theirs: &BTreeMap<String, V>,
    conflicts: &mut Vec<String>,
) -> BTreeMap<String, V> {
    let mut keys: BTreeSet<&str> = BTreeSet::new();
    if let Some(bm) = base {
        keys.extend(bm.keys().map(String::as_str));
    }
    keys.extend(ours.keys().map(String::as_str));
    keys.extend(theirs.keys().map(String::as_str));

    let mut out = BTreeMap::new();
    for k in keys {
        let bv = base.and_then(|m| m.get(k));
        let ov = ours.get(k);
        let tv = theirs.get(k);
        let chosen = if ov == tv {
            ov.cloned()
        } else if ov == bv {
            tv.cloned()
        } else if tv == bv {
            ov.cloned()
        } else {
            conflicts.push(format!("divergent edits to `thread.toml` {label} `{k}`"));
            ov.cloned()
        };
        if let Some(v) = chosen {
            out.insert(k.to_string(), v);
        }
    }
    out
}

/// Dispatch 3-way TOML merge for any structured TOML file (`conventions.toml`, `sources.toml`,
/// `routes.toml`, `library/index.toml`, or `threads/<t>/thread.toml`).
pub fn merge_structured_toml_3way(
    kind: StructuredFileKind,
    base: Option<&str>,
    ours: Option<&str>,
    theirs: Option<&str>,
) -> Result<MergeOutcome<String>> {
    if kind == StructuredFileKind::ThreadToml {
        return merge_thread_toml_3way(base, ours, theirs);
    }
    let table_keys = kind
        .toml_table_keys()
        .ok_or_else(|| anyhow!("not a structured TOML kind: {kind:?}"))?;
    merge_toml_tables_3way(base, ours, theirs, table_keys)
}

/// Commutative, idempotent 3-way field merger for `threads/<t>/thread.toml`.
/// Fails closed on empty/malformed TOML, preserves unknown `extra` keys, and flags semantic
/// conflicts when one branch settles a thread while the other changes its verification `mode`.
pub fn merge_thread_toml_3way(
    base: Option<&str>,
    ours: Option<&str>,
    theirs: Option<&str>,
) -> Result<MergeOutcome<String>> {
    let parse_cfg = |raw: Option<&str>, label: &str| -> Result<Option<ThreadConfig>> {
        match raw {
            None => Ok(None),
            Some(s) => {
                let cfg: ThreadConfig =
                    toml::from_str(s).with_context(|| format!("parse {label} thread.toml"))?;
                Ok(Some(cfg))
            }
        }
    };
    let b = parse_cfg(base, "base")?;
    let o = parse_cfg(ours, "ours")?;
    let t = parse_cfg(theirs, "theirs")?;

    match (b, o, t) {
        (_, None, None) => Ok(MergeOutcome::Deleted),
        (Some(bv), Some(ov), None) => {
            if ov == bv {
                Ok(MergeOutcome::Deleted)
            } else {
                Ok(MergeOutcome::Conflict {
                    reasons: vec!["thread.toml modified locally but deleted remotely".into()],
                })
            }
        }
        (Some(bv), None, Some(tv)) => {
            if tv == bv {
                Ok(MergeOutcome::Deleted)
            } else {
                Ok(MergeOutcome::Conflict {
                    reasons: vec!["thread.toml deleted locally but modified remotely".into()],
                })
            }
        }
        (None, Some(ov), None) => Ok(MergeOutcome::Clean(toml::to_string_pretty(&ov)?)),
        (None, None, Some(tv)) => Ok(MergeOutcome::Clean(toml::to_string_pretty(&tv)?)),
        (bv_opt, Some(ov), Some(tv)) => {
            let mut conflicts: Vec<String> = Vec::new();
            let title = merge_scalar(
                "title",
                bv_opt.as_ref().map(|x| &x.title),
                ov.title,
                tv.title,
                &mut conflicts,
            );
            let question = merge_scalar(
                "question",
                bv_opt.as_ref().map(|x| &x.question),
                ov.question,
                tv.question,
                &mut conflicts,
            );
            let mode = merge_scalar(
                "mode",
                bv_opt.as_ref().map(|x| &x.mode),
                ov.mode,
                tv.mode,
                &mut conflicts,
            );
            let status = merge_scalar(
                "status",
                bv_opt.as_ref().map(|x| &x.status),
                ov.status,
                tv.status,
                &mut conflicts,
            );
            let pdf_compiler = merge_scalar(
                "pdf_compiler",
                bv_opt.as_ref().map(|x| &x.pdf_compiler),
                ov.pdf_compiler,
                tv.pdf_compiler,
                &mut conflicts,
            );

            // Semantic conflict guard: settling on one branch while changing verification mode
            // on the other would produce an inconsistently settled thread.
            if status == ThreadStatus::Settled
                && let Some(ref bv) = bv_opt
                && bv.status != ThreadStatus::Settled
                && mode != bv.mode
                && ov.status != tv.status
                && ov.mode != tv.mode
            {
                conflicts.push(
                    "concurrent `status = settled` and `mode` change in `thread.toml`".into(),
                );
            }

            let empty: &[String] = &[];
            let tools = merge_string_set_3way(
                bv_opt.as_ref().map_or(empty, |x| x.tools.as_slice()),
                &ov.tools,
                &tv.tools,
            );
            let exports = merge_string_set_3way(
                bv_opt.as_ref().map_or(empty, |x| x.exports.as_slice()),
                &ov.exports,
                &tv.exports,
            );
            let imports = merge_string_set_3way(
                bv_opt.as_ref().map_or(empty, |x| x.imports.as_slice()),
                &ov.imports,
                &tv.imports,
            );
            let runners = merge_map_3way(
                "runner",
                bv_opt.as_ref().map(|x| &x.runners),
                &ov.runners,
                &tv.runners,
                &mut conflicts,
            );
            let extra = merge_map_3way(
                "extra key",
                bv_opt.as_ref().map(|x| &x.extra),
                &ov.extra,
                &tv.extra,
                &mut conflicts,
            );

            if !conflicts.is_empty() {
                return Ok(MergeOutcome::Conflict { reasons: conflicts });
            }
            let merged = ThreadConfig {
                title,
                question,
                mode,
                status,
                exports,
                imports,
                tools,
                runners,
                pdf_compiler,
                extra,
            };
            Ok(MergeOutcome::Clean(toml::to_string_pretty(&merged)?))
        }
    }
}
