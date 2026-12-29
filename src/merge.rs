mod manuscript_slots;
mod thread_toml;
pub use manuscript_slots::{merge_excerpt_receipt_3way, merge_manuscript_slot_receipts_3way};
pub use thread_toml::merge_structured_toml_3way;

use crate::manuscript::{ManuscriptVerdict, ManuscriptVerifyReceipt};
use crate::model::{
    CardKind, CheckFailureEntry, CheckFailureKind, CheckReceipt, CheckSpec, EvidenceFile,
    HumanSignoff, RefereeProvenance, RefereeRecord, is_dead_end_cx_witness_receipt,
    sort_and_dedup_check_failure_history, sort_and_dedup_referee_history,
    sort_and_dedup_statement_history,
};
use anyhow::{Context, Result};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeOutcome<T> {
    Clean(T),
    Deleted,
    Conflict { reasons: Vec<String> },
}

/// Detect standard Git conflict markers at the beginning of lines.
pub fn has_conflict_markers(text: &str) -> bool {
    let mut saw_start = false;
    let mut saw_sep = false;
    for line in text.lines() {
        if line.starts_with("<<<<<<< ") || line == "<<<<<<<" {
            saw_start = true;
        } else if saw_start && line == "=======" {
            saw_sep = true;
        } else if saw_sep && (line.starts_with(">>>>>>> ") || line == ">>>>>>>") {
            return true;
        }
    }
    false
}

/// Scan workspace-tracked text files for leftover Git conflict markers (catches body conflicts
/// inside Markdown/LaTeX/TOML/scripts that TOML parsers alone would miss).
pub fn scan_workspace_conflict_markers(root: &Path) -> Vec<String> {
    const MAX_WALK_DEPTH: usize = 32;
    fn walk(base: &Path, dir: &Path, depth: usize, hits: &mut Vec<String>) {
        if depth >= MAX_WALK_DEPTH {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut items: Vec<_> = entries.filter_map(|e| e.ok()).collect();
        items.sort_by_key(|e| e.path());
        for entry in items {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let p = entry.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if ft.is_dir() {
                if name.starts_with('.') || matches!(name, "__pycache__" | "node_modules") {
                    continue;
                }
                walk(base, &p, depth + 1, hits);
            } else if p.is_file() {
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                if matches!(
                    ext,
                    "md" | "toml"
                        | "json"
                        | "tex"
                        | "typ"
                        | "bib"
                        | "py"
                        | "lean"
                        | "sh"
                        | "sage"
                        | "gp"
                        | "nix"
                        | "html"
                        | "svg"
                ) && let Ok(meta) = fs::metadata(&p)
                    && meta.len() <= 2 * 1024 * 1024
                    && let Ok(text) = fs::read_to_string(&p)
                    && has_conflict_markers(&text)
                    && let Ok(rel) = p.strip_prefix(base)
                {
                    hits.push(rel.to_string_lossy().replace('\\', "/"));
                }
            }
        }
    }

    let mut hits = Vec::new();
    for top in [
        "project.toml",
        "conventions.toml",
        "spools.toml",
        "library/index.toml",
        "lakefile.toml",
        "lakefile.lean",
        "flake.nix",
        "lean-toolchain",
    ] {
        let p = root.join(top);
        if p.is_file()
            && let Ok(text) = fs::read_to_string(&p)
            && has_conflict_markers(&text)
        {
            hits.push(top.to_string());
        }
    }
    for dir in [
        "threads",
        "formal",
        "manuscripts",
        "library/excerpts",
        "library/transcripts",
        ".evidence",
    ] {
        let p = root.join(dir);
        if fs::symlink_metadata(&p).is_ok_and(|m| m.is_dir()) {
            walk(root, &p, 0, &mut hits);
        }
    }
    hits.sort();
    hits.dedup();
    hits
}

/// Classify a workspace-relative path to determine whether a structured merger owns it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StructuredFileKind {
    /// `[symbols]` table (`conventions.toml` or `threads/<t>/conventions.toml`)
    ConventionsToml,
    /// `[sources]` table (`library/index.toml` or `threads/<t>/sources.toml`)
    SourcesToml,
    /// `[routes]` table (`threads/<t>/routes.toml`)
    RoutesToml,
    /// `threads/<t>/thread.toml` (`ThreadConfig`)
    ThreadToml,
    /// `spools.toml` (`[spools.<mount>]`)
    SpoolsToml,
    /// `.evidence/<t>/<card>.json` (`EvidenceFile`)
    CardEvidenceJson,
    /// `.evidence/_manuscripts/_slots/<slug>.json` (`ManuscriptSlotReceiptsFile`)
    ManuscriptSlotReceiptJson,
    /// `.evidence/_manuscripts/<t>/<slug>-<hash8>.json` (and legacy `.evidence/<t>/manuscript-<slug>.json`)
    ManuscriptReceiptJson,
    /// `.evidence/_excerpts/<source>/<slug>.json` (`ExcerptVerifyReceipt`)
    ExcerptReceiptJson,
    /// `.evidence/_spools/<mount>.json` (`SpoolPinsFile`)
    SpoolPinsJson,
}

pub fn classify_structured_path(rel_path: &str) -> Option<StructuredFileKind> {
    let p = rel_path.trim_start_matches("./");
    match p {
        "conventions.toml" => return Some(StructuredFileKind::ConventionsToml),
        "library/index.toml" => return Some(StructuredFileKind::SourcesToml),
        "spools.toml" => return Some(StructuredFileKind::SpoolsToml),
        _ => {}
    }
    if let Some(rest) = p.strip_prefix("threads/")
        && let Some((_, file)) = rest.split_once('/')
        && !file.contains('/')
    {
        return match file {
            "conventions.toml" => Some(StructuredFileKind::ConventionsToml),
            "sources.toml" => Some(StructuredFileKind::SourcesToml),
            "routes.toml" => Some(StructuredFileKind::RoutesToml),
            "thread.toml" => Some(StructuredFileKind::ThreadToml),
            _ => None,
        };
    }
    if let Some(rest) = p.strip_prefix(".evidence/") {
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() == 3
            && parts[0] == "_excerpts"
            && Path::new(parts[2])
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            return Some(StructuredFileKind::ExcerptReceiptJson);
        }
        if parts.len() == 3
            && parts[0] == "_manuscripts"
            && parts[1] == "_slots"
            && Path::new(parts[2])
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            return Some(StructuredFileKind::ManuscriptSlotReceiptJson);
        }
        if parts.len() == 3
            && parts[0] == "_manuscripts"
            && Path::new(parts[2])
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            return Some(StructuredFileKind::ManuscriptReceiptJson);
        }
        if parts.len() == 2
            && parts[0] == "_spools"
            && Path::new(parts[1])
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            return Some(StructuredFileKind::SpoolPinsJson);
        }
        if parts.len() == 2
            && Path::new(parts[1])
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            if parts[1].starts_with("manuscript-") {
                return Some(StructuredFileKind::ManuscriptReceiptJson);
            }
            return Some(StructuredFileKind::CardEvidenceJson);
        }
    }
    None
}

/// Classify a structured path using repository context so a real card literally slugged
/// `manuscript-*` (`threads/<thread>/cards/<stem>.md`) classifies as `CardEvidenceJson`
/// rather than a legacy `.evidence/<thread>/manuscript-*.json` manuscript receipt.
pub fn classify_structured_path_in_repo(root: &Path, rel_path: &str) -> Option<StructuredFileKind> {
    let kind = classify_structured_path(rel_path)?;
    if kind == StructuredFileKind::ManuscriptReceiptJson
        && let Some(rest) = rel_path.trim_start_matches("./").strip_prefix(".evidence/")
        && let Some((thread, file)) = rest.split_once('/')
        && !file.contains('/')
        && let Some(stem) = Path::new(file).file_stem().and_then(|s| s.to_str())
        && root
            .join(format!("threads/{thread}/cards/{stem}.md"))
            .is_file()
    {
        return Some(StructuredFileKind::CardEvidenceJson);
    }
    Some(kind)
}

impl StructuredFileKind {
    pub fn toml_table_keys(self) -> Option<&'static [&'static str]> {
        match self {
            Self::ConventionsToml => Some(&["defaults", "symbols"]),
            Self::SourcesToml => Some(&["sources"]),
            Self::RoutesToml => Some(&["routes"]),
            Self::SpoolsToml => Some(&["spools"]),
            _ => None,
        }
    }

    pub fn is_toml(self) -> bool {
        self.toml_table_keys().is_some() || self == Self::ThreadToml
    }
}

/// Key-level 3-way TOML merger for registry tables (`[symbols]`, `[defaults]`, `[sources]`,
/// `[routes]`). Disjoint key additions merge cleanly even when adjacent alphabetically;
/// conflicting edits to the exact same key return `MergeOutcome::Conflict` rather than silently
/// overwriting.
#[cfg(test)]
pub fn merge_toml_table_3way(
    base: Option<&str>,
    ours: Option<&str>,
    theirs: Option<&str>,
    table_key: &str,
) -> Result<MergeOutcome<String>> {
    merge_toml_tables_3way(base, ours, theirs, &[table_key])
}

pub fn merge_toml_tables_3way(
    base: Option<&str>,
    ours: Option<&str>,
    theirs: Option<&str>,
    table_keys: &[&str],
) -> Result<MergeOutcome<String>> {
    let parse_tbl =
        |raw: Option<&str>, label: &str| -> Result<toml::map::Map<String, toml::Value>> {
            let map = match raw {
                None => toml::map::Map::new(),
                Some(s) if s.trim().is_empty() => toml::map::Map::new(),
                Some(s) => {
                    let val: toml::Value =
                        toml::from_str(s).with_context(|| format!("parse {label} TOML"))?;
                    val.as_table().cloned().unwrap_or_default()
                }
            };
            for &tk in table_keys {
                if let Some(v) = map.get(tk)
                    && !v.is_table()
                {
                    anyhow::bail!("{label} TOML key `{tk}` must be a table");
                }
            }
            Ok(map)
        };

    let b_root = parse_tbl(base, "base")?;
    let o_root = parse_tbl(ours, "ours")?;
    let t_root = parse_tbl(theirs, "theirs")?;

    if ours.is_none() && theirs.is_none() {
        return Ok(MergeOutcome::Deleted);
    }
    if theirs.is_none() && base.is_some() {
        return if o_root == b_root {
            Ok(MergeOutcome::Deleted)
        } else {
            Ok(MergeOutcome::Conflict {
                reasons: vec!["file modified on one side and deleted on the other".to_string()],
            })
        };
    }
    if ours.is_none() && base.is_some() {
        return if t_root == b_root {
            Ok(MergeOutcome::Deleted)
        } else {
            Ok(MergeOutcome::Conflict {
                reasons: vec!["file modified on one side and deleted on the other".to_string()],
            })
        };
    }

    let mut conflicts = Vec::new();
    let mut merged_root = toml::map::Map::new();

    // Merge non-registry top-level keys conservatively (3-way exact equality).
    let mut top_keys: BTreeSet<String> = BTreeSet::new();
    for m in [&b_root, &o_root, &t_root] {
        for k in m.keys() {
            if !table_keys.contains(&k.as_str()) {
                top_keys.insert(k.clone());
            }
        }
    }
    for k in top_keys {
        match pick_3way(b_root.get(&k), o_root.get(&k), t_root.get(&k)) {
            MergePick::Take(Some(v)) => {
                merged_root.insert(k, v.clone());
            }
            MergePick::Take(None) => {}
            MergePick::Diverged(_, _) => {
                conflicts.push(format!("conflicting edits to top-level key `{k}`"));
            }
        }
    }

    // Merge each keyed registry table entry-by-entry.
    let mut pending_tables: Vec<(&str, toml::map::Map<String, toml::Value>, bool)> = Vec::new();
    for &table_key in table_keys {
        let sub_map =
            |root: &toml::map::Map<String, toml::Value>| -> toml::map::Map<String, toml::Value> {
                root.get(table_key)
                    .and_then(|v| v.as_table())
                    .cloned()
                    .unwrap_or_default()
            };
        let b_sub = sub_map(&b_root);
        let o_sub = sub_map(&o_root);
        let t_sub = sub_map(&t_root);

        let mut entry_keys: BTreeSet<String> = BTreeSet::new();
        for m in [&b_sub, &o_sub, &t_sub] {
            for k in m.keys() {
                entry_keys.insert(k.clone());
            }
        }

        let mut merged_sub = toml::map::Map::new();
        for k in entry_keys {
            match pick_3way(b_sub.get(&k), o_sub.get(&k), t_sub.get(&k)) {
                MergePick::Take(Some(v)) => {
                    merged_sub.insert(k, v.clone());
                }
                MergePick::Take(None) => {}
                MergePick::Diverged(_, _) => {
                    conflicts.push(format!("conflicting edits to `[{table_key}.{k}]`"));
                }
            }
        }

        let b_has = b_root.contains_key(table_key);
        let o_has = o_root.contains_key(table_key);
        let t_has = t_root.contains_key(table_key);
        let keep_empty_table = if o_has == t_has {
            o_has
        } else if o_has == b_has {
            t_has
        } else {
            o_has
        };
        pending_tables.push((table_key, merged_sub, keep_empty_table));
    }

    if !conflicts.is_empty() {
        return Ok(MergeOutcome::Conflict { reasons: conflicts });
    }

    for (table_key, merged_sub, keep_empty_table) in pending_tables {
        if !merged_sub.is_empty() || keep_empty_table {
            merged_root.insert(table_key.to_string(), toml::Value::Table(merged_sub));
        }
    }

    let rendered = toml::to_string_pretty(&toml::Value::Table(merged_root))
        .context("serialize merged TOML")?;
    Ok(MergeOutcome::Clean(rendered))
}

/// Commutative, idempotent 3-way merger for `.evidence/_spools/<mount>.json`.
/// Rejects Frankenspool `spool_file_sha256` skew and disagrees-with-`spools.toml` conflicts.
pub fn merge_spool_pins_3way(
    base: Option<&crate::model::SpoolPinsFile>,
    ours: Option<&crate::model::SpoolPinsFile>,
    theirs: Option<&crate::model::SpoolPinsFile>,
    expected_spool_sha256: Option<&str>,
) -> MergeOutcome<crate::model::SpoolPinsFile> {
    match (base, ours, theirs) {
        (_, None, None) => MergeOutcome::Deleted,
        (Some(b), Some(o), None) => {
            if o == b {
                MergeOutcome::Deleted
            } else {
                MergeOutcome::Conflict {
                    reasons: vec!["spool pins modified locally but deleted remotely".into()],
                }
            }
        }
        (Some(b), None, Some(t)) => {
            if t == b {
                MergeOutcome::Deleted
            } else {
                MergeOutcome::Conflict {
                    reasons: vec!["spool pins deleted locally but modified remotely".into()],
                }
            }
        }
        (None, Some(o), None) => {
            if let Some(exp) = expected_spool_sha256
                && exp != o.spool_file_sha256
            {
                MergeOutcome::Conflict {
                    reasons: vec![format!(
                        "spool pin sha256 `{}` disagrees with `spools.toml` (`{exp}`)",
                        o.spool_file_sha256
                    )],
                }
            } else {
                MergeOutcome::Clean(o.clone())
            }
        }
        (None, None, Some(t)) => {
            if let Some(exp) = expected_spool_sha256
                && exp != t.spool_file_sha256
            {
                MergeOutcome::Conflict {
                    reasons: vec![format!(
                        "spool pin sha256 `{}` disagrees with `spools.toml` (`{exp}`)",
                        t.spool_file_sha256
                    )],
                }
            } else {
                MergeOutcome::Clean(t.clone())
            }
        }
        (b_opt, Some(o), Some(t)) => {
            if o.spool_file_sha256 != t.spool_file_sha256 {
                // Only fast-forward across distinct spool file hashes when the other side is
                // completely unchanged relative to base; never synthesize pins across versions.
                let ff = if b_opt.is_some_and(|b| o == b) {
                    Some(t.clone())
                } else if b_opt.is_some_and(|b| t == b) {
                    Some(o.clone())
                } else {
                    None
                };
                return match ff {
                    Some(chosen) => {
                        if let Some(exp) = expected_spool_sha256
                            && exp != chosen.spool_file_sha256
                        {
                            MergeOutcome::Conflict {
                                reasons: vec![format!(
                                    "merged spool pin sha256 `{}` disagrees with `spools.toml` (`{exp}`)",
                                    chosen.spool_file_sha256
                                )],
                            }
                        } else {
                            MergeOutcome::Clean(chosen)
                        }
                    }
                    None => MergeOutcome::Conflict {
                        reasons: vec![
                            "divergent `spool_file_sha256` with concurrent pin/suspect edits in `.evidence/_spools/`"
                                .into(),
                        ],
                    },
                };
            }
            let mut conflicts = Vec::new();
            let pack_name = if o.pack_name == t.pack_name {
                o.pack_name.clone()
            } else if b_opt.is_some_and(|b| b.pack_name == o.pack_name) {
                t.pack_name.clone()
            } else if b_opt.is_some_and(|b| b.pack_name == t.pack_name) {
                o.pack_name.clone()
            } else {
                conflicts.push(format!(
                    "divergent spool pack_name (`{}` vs `{}`)",
                    o.pack_name, t.pack_name
                ));
                o.pack_name.clone()
            };

            let spool_file_sha256 = o.spool_file_sha256.clone();

            if let Some(exp) = expected_spool_sha256
                && exp != spool_file_sha256
            {
                conflicts.push(format!(
                    "merged spool pin sha256 `{spool_file_sha256}` disagrees with `spools.toml` (`{exp}`)"
                ));
            }

            let pins = merge_btree_map_3way(
                b_opt.map(|b| &b.pins),
                &o.pins,
                &t.pins,
                |k| format!("divergent spool pin for item `{k}`"),
                &mut conflicts,
            );
            let suspect = merge_btree_map_3way(
                b_opt.map(|b| &b.suspect),
                &o.suspect,
                &t.suspect,
                |k| format!("divergent suspect status for spool item `{k}`"),
                &mut conflicts,
            );

            if !conflicts.is_empty() {
                MergeOutcome::Conflict { reasons: conflicts }
            } else {
                MergeOutcome::Clean(crate::model::SpoolPinsFile {
                    pack_name,
                    spool_file_sha256,
                    pins,
                    suspect,
                })
            }
        }
    }
}

fn referee_passes_eq(a: &EvidenceFile, b: &EvidenceFile) -> bool {
    a.all_referee_passes() == b.all_referee_passes()
}

fn canonical_referee_slot(ev: &EvidenceFile) -> (Option<RefereeRecord>, Vec<RefereeRecord>) {
    if ev.referee_passes.len() == 1 && ev.referee.as_ref() == ev.referee_passes.first() {
        (ev.referee.clone(), Vec::new())
    } else {
        (ev.referee.clone(), ev.referee_passes.clone())
    }
}

fn provenance_rank(p: Option<RefereeProvenance>) -> u8 {
    match p {
        None => 0,
        Some(RefereeProvenance::Manual) => 1,
        Some(RefereeProvenance::DeterministicPrecheck) => 2,
        Some(RefereeProvenance::IsolatedCli) => 3,
    }
}

fn cmp_referee_pass_tie(a: &RefereeRecord, b: &RefereeRecord) -> std::cmp::Ordering {
    a.claim_hash
        .cmp(&b.claim_hash)
        .then_with(|| a.verdict.severity().cmp(&b.verdict.severity()))
        .then_with(|| a.reviewer.cmp(&b.reviewer))
        .then_with(|| a.driver.cmp(&b.driver))
        .then_with(|| a.model.cmp(&b.model))
        .then_with(|| a.model_family.cmp(&b.model_family))
        .then_with(|| a.effort.cmp(&b.effort))
        .then_with(|| a.notes.cmp(&b.notes))
        .then_with(|| a.recorded_at.cmp(&b.recorded_at))
        .then_with(|| a.check_file_hashes.cmp(&b.check_file_hashes))
        .then_with(|| a.unanchored_quote.cmp(&b.unanchored_quote))
        .then_with(|| a.proof_audit.cmp(&b.proof_audit))
        .then_with(|| a.check_audit.cmp(&b.check_audit))
        .then_with(|| a.excerpt_coverage.cmp(&b.excerpt_coverage))
        .then_with(|| a.eval_runs.cmp(&b.eval_runs))
        .then_with(|| provenance_rank(a.provenance).cmp(&provenance_rank(b.provenance)))
        .then_with(|| a.is_check_only_gap().cmp(&b.is_check_only_gap()))
}

fn cmp_check_tie(a: &CheckReceipt, b: &CheckReceipt) -> std::cmp::Ordering {
    a.ran_at
        .cmp(&b.ran_at)
        .then_with(|| a.check_id.cmp(&b.check_id))
        .then_with(|| a.kind.label().cmp(b.kind.label()))
        .then_with(|| a.claim_hash.cmp(&b.claim_hash))
        .then_with(|| a.file_hash.cmp(&b.file_hash))
        .then_with(|| a.passed.cmp(&b.passed))
        .then_with(|| a.exit_code.cmp(&b.exit_code))
        .then_with(|| a.duration_ms.cmp(&b.duration_ms))
        .then_with(|| a.stdout_tail.cmp(&b.stdout_tail))
        .then_with(|| a.stderr_tail.cmp(&b.stderr_tail))
        .then_with(|| a.lean_axioms.cmp(&b.lean_axioms))
        .then_with(|| a.lean_signature.cmp(&b.lean_signature))
        .then_with(|| a.lean_import_hashes.cmp(&b.lean_import_hashes))
        .then_with(|| a.spec_hash.cmp(&b.spec_hash))
        .then_with(|| a.failure_kind.cmp(&b.failure_kind))
}

fn manuscript_severity(v: ManuscriptVerdict) -> u8 {
    match v {
        ManuscriptVerdict::Fail => 3,
        ManuscriptVerdict::NeedsRevision => 2,
        ManuscriptVerdict::Pass => 1,
    }
}

fn hash_matches_current(
    hash: &str,
    current_merkle_hash: Option<&str>,
    legacy_merkle_hashes: &[&str],
) -> bool {
    current_merkle_hash == Some(hash) || legacy_merkle_hashes.contains(&hash)
}

fn pick_check_receipt(
    o: &CheckReceipt,
    t: &CheckReceipt,
    ctx: &EvidenceMergeCtx<'_>,
    current_file_hash: Option<&str>,
    current_spec: Option<&CheckSpec>,
) -> CheckReceipt {
    let is_current = |r: &CheckReceipt| -> bool {
        hash_matches_current(
            &r.claim_hash,
            ctx.current_merkle_hash,
            ctx.legacy_merkle_hashes,
        ) && current_file_hash.is_some_and(|fh| r.file_hash == fh)
            && current_spec
                .is_none_or(|spec| crate::merkle::is_check_receipt_valid_for_spec(spec, r))
    };
    let oc = is_current(o);
    let tc = is_current(t);
    if oc && !tc {
        return o.clone();
    }
    if tc && !oc {
        return t.clone();
    }
    // On equal currency (especially both matching post-merge (merkle_hash/legacy, file_hash)),
    // conservative merge: a failing check NEVER gets overwritten by a passing check, and a
    // mathematical counterexample NEVER gets overwritten by a runner crash.
    let same_rev = o.claim_hash == t.claim_hash || (oc && tc);
    if same_rev && o.file_hash == t.file_hash {
        if o.passed != t.passed {
            return if !o.passed { o.clone() } else { t.clone() };
        }
        if !o.passed && !t.passed {
            let o_cx = o.effective_failure_kind() == Some(CheckFailureKind::Counterexample);
            let t_cx = t.effective_failure_kind() == Some(CheckFailureKind::Counterexample);
            if o_cx != t_cx {
                return if o_cx { o.clone() } else { t.clone() };
            }
        }
    }
    if cmp_check_tie(t, o) == std::cmp::Ordering::Greater {
        t.clone()
    } else {
        o.clone()
    }
}

fn merge_referee_passes(
    o: &EvidenceFile,
    t: &EvidenceFile,
    ctx: &EvidenceMergeCtx<'_>,
) -> (Option<RefereeRecord>, Vec<RefereeRecord>) {
    let mut all: Vec<RefereeRecord> = o
        .all_referee_passes()
        .into_iter()
        .chain(t.all_referee_passes())
        .cloned()
        .collect();
    if all.is_empty() {
        return (None, Vec::new());
    }

    let any_current = all.iter().any(|p| {
        hash_matches_current(
            &p.claim_hash,
            ctx.current_merkle_hash,
            ctx.legacy_merkle_hashes,
        )
    });
    if any_current {
        all.retain(|p| {
            hash_matches_current(
                &p.claim_hash,
                ctx.current_merkle_hash,
                ctx.legacy_merkle_hashes,
            )
        });
    } else {
        let target_hash = all
            .iter()
            .max_by(|a, b| {
                a.recorded_at
                    .cmp(&b.recorded_at)
                    .then_with(|| cmp_referee_pass_tie(a, b))
            })
            .map(|p| p.claim_hash.clone())
            .unwrap_or_default();
        all.retain(|p| p.claim_hash == target_hash);
    }
    if all.iter().any(|p| !p.is_precheck()) {
        all.retain(|p| !p.is_precheck());
    }
    // Check-only GAP supersession: when post-merge `current_check_hashes` are known, a check-only
    // GAP auditing the current checks MUST survive regardless of wall-clock timestamps on stale
    // passes, and a stale check-only GAP is superseded only by a strictly newer non-precheck pass
    // matching the post-merge checks. Mathematical proof GAPs, ABSTAINs, FAILs, and legacy
    // untagged GAPs always survive.
    let snapshot: Vec<RefereeRecord> = all.clone();
    all.retain(|p| {
        if !p.is_check_only_gap() {
            return true;
        }
        if let Some(cur) = ctx.current_check_hashes {
            if p.check_file_hashes == *cur {
                return true;
            }
            return !snapshot.iter().any(|q| {
                !q.is_precheck() && q.recorded_at > p.recorded_at && q.check_file_hashes == *cur
            });
        }
        !snapshot.iter().any(|q| {
            !q.is_precheck()
                && q.recorded_at > p.recorded_at
                && q.check_file_hashes != p.check_file_hashes
        })
    });
    all.sort_by(|a, b| {
        a.recorded_at
            .cmp(&b.recorded_at)
            .then_with(|| cmp_referee_pass_tie(a, b))
    });
    let mut deduped: Vec<RefereeRecord> = Vec::new();
    for pass in all {
        if !deduped.contains(&pass) {
            deduped.push(pass);
        }
    }

    let check_match_rank = |r: &RefereeRecord| -> u8 {
        let Some(cur) = ctx.current_check_hashes else {
            return 0;
        };
        if cur.is_empty() {
            return 0;
        }
        if r.check_file_hashes == *cur {
            2
        } else if !r.check_file_hashes.is_empty() {
            // Preserve concrete mismatching check hashes ahead of empty legacy passes so a newer
            // unhashed legacy receipt never masks an unreviewed bound-check modification.
            1
        } else {
            0
        }
    };
    let governing = deduped
        .iter()
        .max_by(|a, b| {
            a.verdict
                .severity()
                .cmp(&b.verdict.severity())
                .then_with(|| check_match_rank(a).cmp(&check_match_rank(b)))
                .then_with(|| a.recorded_at.cmp(&b.recorded_at))
                .then_with(|| cmp_referee_pass_tie(a, b))
        })
        .cloned();
    let stored_passes = if deduped.len() > 1 {
        deduped
    } else {
        Vec::new()
    };
    (governing, stored_passes)
}

fn pick_human_signoff(
    o: &HumanSignoff,
    t: &HumanSignoff,
    current_merkle_hash: Option<&str>,
    legacy_merkle_hashes: &[&str],
) -> HumanSignoff {
    let oc = hash_matches_current(&o.claim_hash, current_merkle_hash, legacy_merkle_hashes);
    let tc = hash_matches_current(&t.claim_hash, current_merkle_hash, legacy_merkle_hashes);
    if oc && !tc {
        return o.clone();
    }
    if tc && !oc {
        return t.clone();
    }
    match t
        .signed_at
        .cmp(&o.signed_at)
        .then_with(|| t.claim_hash.cmp(&o.claim_hash))
        .then_with(|| t.signed_by.cmp(&o.signed_by))
        .then_with(|| t.note.cmp(&o.note))
        .then_with(|| t.had_override_warnings.cmp(&o.had_override_warnings))
        .then_with(|| t.waived_referee_gap_hash.cmp(&o.waived_referee_gap_hash))
        .then_with(|| {
            t.waived_referee_gap_hashes
                .cmp(&o.waived_referee_gap_hashes)
        }) {
        std::cmp::Ordering::Greater => t.clone(),
        _ => o.clone(),
    }
}

enum MergePick<'a, V> {
    Take(Option<&'a V>),
    Diverged(Option<&'a V>, Option<&'a V>),
}

/// Commutative, idempotent 3-way equality resolver for an optional value slot.
fn pick_3way<'a, V: PartialEq>(
    base: Option<&'a V>,
    ours: Option<&'a V>,
    theirs: Option<&'a V>,
) -> MergePick<'a, V> {
    if ours == theirs || theirs == base {
        MergePick::Take(ours)
    } else if ours == base {
        MergePick::Take(theirs)
    } else {
        MergePick::Diverged(ours, theirs)
    }
}

/// Commutative, idempotent 3-way merger for keyed `BTreeMap`s.
/// Divergent keys are omitted from the returned map and recorded in `conflicts` (all callers
/// return `MergeOutcome::Conflict` / `Err` whenever `conflicts` is non-empty).
fn merge_btree_map_3way<V: PartialEq + Clone>(
    base: Option<&BTreeMap<String, V>>,
    ours: &BTreeMap<String, V>,
    theirs: &BTreeMap<String, V>,
    conflict_msg: impl Fn(&str) -> String,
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
        match pick_3way(base.and_then(|m| m.get(k)), ours.get(k), theirs.get(k)) {
            MergePick::Take(Some(v)) => {
                out.insert(k.to_string(), v.clone());
            }
            MergePick::Take(None) => {}
            MergePick::Diverged(_, _) => {
                conflicts.push(conflict_msg(k));
            }
        }
    }
    out
}

/// Hash-aware, epistemically conservative 3-way merger for `.evidence/<thread>/<card>.json`.
/// Must run AFTER card and check-script merges so `current_merkle_hash`, `legacy_merkle_hash`,
/// and `current_check_hashes` reflect the post-merge workspace state.
pub(super) fn merge_extra_json_maps(
    base: &BTreeMap<String, serde_json::Value>,
    ours: &BTreeMap<String, serde_json::Value>,
    theirs: &BTreeMap<String, serde_json::Value>,
) -> std::result::Result<BTreeMap<String, serde_json::Value>, Vec<String>> {
    let mut conflicts = Vec::new();
    let merged = merge_btree_map_3way(
        Some(base),
        ours,
        theirs,
        |k| format!("conflicting extra receipt field `{k}`"),
        &mut conflicts,
    );
    if conflicts.is_empty() {
        Ok(merged)
    } else {
        Err(conflicts)
    }
}

/// Post-merge workspace context passed into [`merge_evidence_3way`].
#[derive(Debug, Default)]
pub struct EvidenceMergeCtx<'a> {
    pub current_merkle_hash: Option<&'a str>,
    pub legacy_merkle_hashes: &'a [&'a str],
    /// Post-merge on-disk check file hashes (`Some(&empty)` when the card exists with zero
    /// checks; `None` when absent or unknown).
    pub current_check_hashes: Option<&'a BTreeMap<String, String>>,
    /// Post-merge `[[checks]]` specs keyed by `check_id` for `kind`, `spec_hash`, and Lean axiom
    /// validation during check-receipt currency comparison.
    pub current_check_specs: Option<&'a BTreeMap<String, CheckSpec>>,
    pub card_kind: Option<CardKind>,
    /// True only when the post-merge workspace loaded cleanly and the owning card file no longer
    /// exists on disk, preventing deleted cards from resurrecting orphaned receipts.
    pub card_deleted: bool,
}

pub fn merge_evidence_3way(
    base: Option<&EvidenceFile>,
    ours: Option<&EvidenceFile>,
    theirs: Option<&EvidenceFile>,
    ctx: &EvidenceMergeCtx<'_>,
) -> MergeOutcome<EvidenceFile> {
    let EvidenceMergeCtx {
        current_merkle_hash,
        legacy_merkle_hashes,
        current_check_hashes,
        current_check_specs,
        card_kind,
        card_deleted,
    } = *ctx;
    if ours.is_none() && theirs.is_none() {
        return MergeOutcome::Deleted;
    }
    let b_def = EvidenceFile::default();
    let b = base.unwrap_or(&b_def);

    // Clean modify/delete check: if one side deleted the receipt and the other did not modify it.
    // Exhaustive destructuring ensures any newly added `EvidenceFile` field causes a compile error here.
    let ev_eq = |a: &EvidenceFile, c: &EvidenceFile| -> bool {
        let EvidenceFile {
            checks,
            check_failure_history,
            referee,
            referee_passes: _,
            referee_history,
            statement_history,
            human_signoff,
            locked_statement_hash,
            locked_interface_hash,
            locked_lean_signatures,
            extra,
        } = a;
        *checks == c.checks
            && *check_failure_history == c.check_failure_history
            && *referee == c.referee
            && referee_passes_eq(a, c)
            && *referee_history == c.referee_history
            && *statement_history == c.statement_history
            && *human_signoff == c.human_signoff
            && *locked_statement_hash == c.locked_statement_hash
            && *locked_interface_hash == c.locked_interface_hash
            && *locked_lean_signatures == c.locked_lean_signatures
            && *extra == c.extra
    };
    if let (Some(o), None) = (ours, theirs) {
        if card_deleted || base.is_some_and(|bv| ev_eq(o, bv)) {
            return MergeOutcome::Deleted;
        }
        if base.is_some() {
            return MergeOutcome::Conflict {
                reasons: vec![
                    "evidence receipt was deleted on one branch and modified on the other".into(),
                ],
            };
        }
        return MergeOutcome::Clean(o.clone());
    }
    if let (None, Some(t)) = (ours, theirs) {
        if card_deleted || base.is_some_and(|bv| ev_eq(t, bv)) {
            return MergeOutcome::Deleted;
        }
        if base.is_some() {
            return MergeOutcome::Conflict {
                reasons: vec![
                    "evidence receipt was deleted on one branch and modified on the other".into(),
                ],
            };
        }
        return MergeOutcome::Clean(t.clone());
    }

    let o = ours.unwrap_or(&b_def);
    let t = theirs.unwrap_or(&b_def);

    // 1. Merge `checks` map per `check_id`.
    let mut check_ids: BTreeSet<&String> = BTreeSet::new();
    for m in [&b.checks, &o.checks, &t.checks] {
        for k in m.keys() {
            check_ids.insert(k);
        }
    }
    let mut merged_checks = BTreeMap::new();
    for cid in &check_ids {
        match pick_3way(b.checks.get(*cid), o.checks.get(*cid), t.checks.get(*cid)) {
            MergePick::Take(Some(r)) => {
                merged_checks.insert((*cid).clone(), r.clone());
            }
            MergePick::Take(None) => {}
            MergePick::Diverged(Some(or), Some(tr)) => {
                let cur_fh = current_check_hashes
                    .and_then(|m| m.get(*cid))
                    .map(String::as_str);
                let cur_spec = current_check_specs.and_then(|m| m.get(*cid));
                merged_checks.insert(
                    (*cid).clone(),
                    pick_check_receipt(or, tr, ctx, cur_fh, cur_spec),
                );
            }
            MergePick::Diverged(ov, tv) => {
                // Delete-vs-modify conservatism: drop revoked passing receipts (`None`), but
                // preserve any surviving failing check receipt so live counterexamples are never lost.
                if let Some(r) = ov.or(tv)
                    && !r.passed
                {
                    merged_checks.insert((*cid).clone(), r.clone());
                }
            }
        }
    }

    // 2. Merge `referee` and `referee_passes` (preserving concurrent independent passes conservatively).
    let (merged_referee, merged_referee_passes) =
        if o.referee == t.referee && referee_passes_eq(o, t) {
            canonical_referee_slot(o)
        } else if o.referee == b.referee && referee_passes_eq(o, b) {
            canonical_referee_slot(t)
        } else if t.referee == b.referee && referee_passes_eq(t, b) {
            canonical_referee_slot(o)
        } else {
            merge_referee_passes(o, t, ctx)
        };

    // 3. Merge `human_signoff`.
    let merged_signoff = match pick_3way(
        b.human_signoff.as_ref(),
        o.human_signoff.as_ref(),
        t.human_signoff.as_ref(),
    ) {
        MergePick::Take(h) => h.cloned(),
        MergePick::Diverged(Some(oh), Some(th)) => Some(pick_human_signoff(
            oh,
            th,
            current_merkle_hash,
            legacy_merkle_hashes,
        )),
        // Delete-vs-modify conservatism: a revoked `human_signoff` is never resurrected.
        MergePick::Diverged(_, _) => None,
    };

    // 4. Merge `(locked_statement_hash, locked_interface_hash, locked_lean_signatures)` as one
    // atomic tuple so concurrent unlock + lock upgrade never produces a half-locked state.
    let b_lock = (
        &b.locked_statement_hash,
        &b.locked_interface_hash,
        &b.locked_lean_signatures,
    );
    let o_lock = (
        &o.locked_statement_hash,
        &o.locked_interface_hash,
        &o.locked_lean_signatures,
    );
    let t_lock = (
        &t.locked_statement_hash,
        &t.locked_interface_hash,
        &t.locked_lean_signatures,
    );
    let (merged_lock_stmt, merged_lock_iface, merged_lock_lean) = if o_lock == t_lock {
        (
            o.locked_statement_hash.clone(),
            o.locked_interface_hash.clone(),
            o.locked_lean_signatures.clone(),
        )
    } else if o_lock == b_lock {
        (
            t.locked_statement_hash.clone(),
            t.locked_interface_hash.clone(),
            t.locked_lean_signatures.clone(),
        )
    } else if t_lock == b_lock {
        (
            o.locked_statement_hash.clone(),
            o.locked_interface_hash.clone(),
            o.locked_lean_signatures.clone(),
        )
    } else {
        return MergeOutcome::Conflict {
            reasons: vec![format!(
                "conflicting statement lock changes (ours={o_lock:?}, theirs={t_lock:?})"
            )],
        };
    };

    // 5. Append-only union-dedup of `referee_history` (with legacy backfill when a side has not
    // yet migrated to `referee_history` and the other side has).
    let mut merged_referee_history =
        if !o.referee_history.is_empty() || !t.referee_history.is_empty() {
            let mut combined = o.effective_referee_history();
            combined.extend(t.effective_referee_history());
            combined
        } else {
            Vec::new()
        };
    sort_and_dedup_referee_history(&mut merged_referee_history);

    // 6. Append-only union-dedup of `statement_history`.
    let mut merged_statement_history = o.statement_history.clone();
    merged_statement_history.extend(t.statement_history.iter().cloned());
    sort_and_dedup_statement_history(&mut merged_statement_history);

    // 7. Append-only union-dedup of `check_failure_history`, plus commutative restamp-aware
    // backfill of any legacy failing non-`CX WITNESS` check receipt displaced during the merge.
    let mut merged_check_failure_history = o.check_failure_history.clone();
    merged_check_failure_history.extend(t.check_failure_history.iter().cloned());
    let pre_backfill_len = merged_check_failure_history.len();
    let is_cx_witness =
        |r: &CheckReceipt| card_kind.is_some_and(|k| is_dead_end_cx_witness_receipt(k, r));
    let mut maybe_backfill = |r: &CheckReceipt| {
        if r.passed || is_cx_witness(r) {
            return;
        }
        if !merged_check_failure_history[..pre_backfill_len]
            .iter()
            .any(|e| e.matches_receipt(r))
        {
            merged_check_failure_history.push(CheckFailureEntry::from_receipt(r, None, None));
        }
    };
    for cid in &check_ids {
        let ov = o.checks.get(*cid);
        let tv = t.checks.get(*cid);
        let chosen = merged_checks.get(*cid);
        if let (Some(or), Some(tr)) = (ov, tv)
            && !or.passed
            && !tr.passed
            && ov != tv
        {
            // Both sides recorded distinct failures: backfill both so tied timestamps stay strictly commutative.
            maybe_backfill(or);
            maybe_backfill(tr);
            continue;
        }
        for cand in [ov, tv].into_iter().flatten() {
            if !cand.passed && Some(cand) != chosen {
                maybe_backfill(cand);
            }
        }
    }
    sort_and_dedup_check_failure_history(&mut merged_check_failure_history);

    // 8. Merge preserved future extra fields conservatively key-by-key.
    let merged_extra = match merge_extra_json_maps(&b.extra, &o.extra, &t.extra) {
        Ok(m) => m,
        Err(reasons) => return MergeOutcome::Conflict { reasons },
    };

    MergeOutcome::Clean(EvidenceFile {
        checks: merged_checks,
        check_failure_history: merged_check_failure_history,
        referee: merged_referee,
        referee_passes: merged_referee_passes,
        referee_history: merged_referee_history,
        statement_history: merged_statement_history,
        human_signoff: merged_signoff,
        locked_statement_hash: merged_lock_stmt,
        locked_interface_hash: merged_lock_iface,
        locked_lean_signatures: merged_lock_lean,
        extra: merged_extra,
    })
}

/// Hash-aware, conservative 3-way merger for `.evidence/_manuscripts/<thread>/*.json`
/// (and legacy `.evidence/<thread>/manuscript-*.json` receipts).
pub fn merge_manuscript_3way(
    base: Option<&ManuscriptVerifyReceipt>,
    ours: Option<&ManuscriptVerifyReceipt>,
    theirs: Option<&ManuscriptVerifyReceipt>,
    current_file_hash: Option<&str>,
) -> MergeOutcome<ManuscriptVerifyReceipt> {
    if ours == theirs {
        return match ours {
            Some(v) => MergeOutcome::Clean(v.clone()),
            None => MergeOutcome::Deleted,
        };
    }
    if ours == base {
        return match theirs {
            Some(v) => MergeOutcome::Clean(v.clone()),
            None => MergeOutcome::Deleted,
        };
    }
    if theirs == base {
        return match ours {
            Some(v) => MergeOutcome::Clean(v.clone()),
            None => MergeOutcome::Deleted,
        };
    }
    let (Some(o), Some(t)) = (ours, theirs) else {
        // Delete-vs-modify conservatism: never resurrect a deleted passing receipt,
        // while preserving any surviving non-Pass (failing/needs-revision) audit receipt.
        return match ours.or(theirs) {
            Some(v) if v.verdict != ManuscriptVerdict::Pass => MergeOutcome::Clean(v.clone()),
            _ => MergeOutcome::Deleted,
        };
    };

    let empty_extra = BTreeMap::new();
    let b_extra = base.map(|x| &x.extra).unwrap_or(&empty_extra);
    let merged_extra = match merge_extra_json_maps(b_extra, &o.extra, &t.extra) {
        Ok(m) => m,
        Err(reasons) => return MergeOutcome::Conflict { reasons },
    };

    let oc = current_file_hash.is_some_and(|h| o.file_hash == h);
    let tc = current_file_hash.is_some_and(|h| t.file_hash == h);
    let mut winner = if oc && !tc {
        o.clone()
    } else if tc && !oc {
        t.clone()
    } else if o.file_hash == t.file_hash {
        let os = manuscript_severity(o.verdict);
        let ts = manuscript_severity(t.verdict);
        if os > ts {
            o.clone()
        } else if ts > os {
            t.clone()
        } else {
            // Equal-severity independent audits on the exact same `file_hash`: preserve the
            // deterministic union of `must_fix` and `ignorable` findings and break metadata ties
            // commutatively so `merge(o, t) == merge(t, o)` even on identical timestamps.
            let primary = if (t.verified_at, &t.reviewer, &t.summary, &t.rel_path)
                > (o.verified_at, &o.reviewer, &o.summary, &o.rel_path)
            {
                t
            } else {
                o
            };
            let mut must_fix_set = BTreeSet::new();
            for item in o.must_fix.iter().chain(t.must_fix.iter()) {
                must_fix_set.insert(item.clone());
            }
            let mut ignorable_set = BTreeSet::new();
            for item in o.ignorable.iter().chain(t.ignorable.iter()) {
                ignorable_set.insert(item.clone());
            }
            let mut merged = primary.clone();
            merged.must_fix = must_fix_set.into_iter().collect();
            merged.ignorable = ignorable_set.into_iter().collect();
            merged
        }
    } else if (
        t.verified_at,
        &t.file_hash,
        &t.reviewer,
        &t.summary,
        &t.rel_path,
        &t.must_fix,
        &t.ignorable,
    ) > (
        o.verified_at,
        &o.file_hash,
        &o.reviewer,
        &o.summary,
        &o.rel_path,
        &o.must_fix,
        &o.ignorable,
    ) {
        t.clone()
    } else {
        o.clone()
    };
    winner.extra = merged_extra;
    MergeOutcome::Clean(winner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{
        CheckKind, ExcerptVerifyMethod, ExcerptVerifyReceipt, RefereeHistoryEntry, RefereeVerdict,
        StatementAction, StatementHistoryEntry,
    };
    use chrono::{Duration, Utc};

    fn mk_check(
        id: &str,
        claim_hash: &str,
        file_hash: &str,
        passed: bool,
        offset_secs: i64,
    ) -> CheckReceipt {
        CheckReceipt {
            check_id: id.into(),
            kind: CheckKind::Falsification,
            claim_hash: claim_hash.into(),
            file_hash: file_hash.into(),
            passed,
            exit_code: if passed { 0 } else { 1 },
            duration_ms: 10,
            ran_at: Utc::now() + Duration::seconds(offset_secs),
            stdout_tail: String::new(),
            stderr_tail: String::new(),
            lean_axioms: None,
            lean_signature: None,
            lean_import_hashes: BTreeMap::new(),
            spec_hash: None,
            failure_kind: None,
        }
    }

    #[test]
    fn toml_merger_merges_adjacent_keys_and_catches_same_key_conflict() {
        let base = "[symbols.mid]\nsymbol = '$M$'\ndefinition = 'Middle.'\n";
        let ours = "[symbols.a]\nsymbol = '$A$'\ndefinition = 'A.'\n\n[symbols.mid]\nsymbol = '$M$'\ndefinition = 'Middle.'\n";
        let theirs = "[symbols.b]\nsymbol = '$B$'\ndefinition = 'B.'\n\n[symbols.mid]\nsymbol = '$M$'\ndefinition = 'Middle.'\n";

        let MergeOutcome::Clean(merged) =
            merge_toml_table_3way(Some(base), Some(ours), Some(theirs), "symbols").unwrap()
        else {
            panic!("expected clean TOML merge");
        };
        let val: toml::Value = toml::from_str(&merged).unwrap();
        let syms = val["symbols"].as_table().unwrap();
        assert!(syms.contains_key("a"));
        assert!(syms.contains_key("b"));
        assert!(syms.contains_key("mid"));

        // Same key added differently on both sides (even when text-disjoint) must conflict!
        let ours_dup = "[symbols.q]\nsymbol = '$Q_1$'\ndefinition = 'Ours.'\n\n[symbols.mid]\nsymbol = '$M$'\ndefinition = 'Middle.'\n";
        let theirs_dup = "[symbols.mid]\nsymbol = '$M$'\ndefinition = 'Middle.'\n\n[symbols.q]\nsymbol = '$Q_2$'\ndefinition = 'Theirs.'\n";
        match merge_toml_table_3way(Some(base), Some(ours_dup), Some(theirs_dup), "symbols")
            .unwrap()
        {
            MergeOutcome::Conflict { reasons } => {
                assert!(reasons.iter().any(|r| r.contains("[symbols.q]")));
            }
            other => panic!("expected conflict on duplicate key, got {other:?}"),
        }
    }

    #[test]
    fn evidence_merger_prefers_current_hash_and_conservative_verdicts() {
        let mut cur_files = BTreeMap::new();
        cur_files.insert("py1".to_string(), "F1".to_string());

        // Alice strengthened falsify script (F1) and got FAIL at T1; Bob ran stale F0 and got PASS at T2 > T1.
        let mut ours = EvidenceFile::default();
        ours.checks
            .insert("py1".into(), mk_check("py1", "H1", "F1", false, 0));
        ours.referee = Some(RefereeRecord {
            verdict: RefereeVerdict::Pass,
            claim_hash: "H1".into(),
            reviewer: "alice-ref".into(),
            driver: Some("claude-code".into()),
            model: Some("sonnet".into()),
            model_family: Some("anthropic".into()),
            effort: Some("high".into()),
            notes: "looks good".into(),
            recorded_at: Utc::now() + Duration::seconds(60),
            check_file_hashes: cur_files.clone(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        });

        let mut theirs = EvidenceFile::default();
        theirs
            .checks
            .insert("py1".into(), mk_check("py1", "H1", "F0", true, 120));
        theirs.referee = Some(RefereeRecord {
            verdict: RefereeVerdict::Gap,
            claim_hash: "H1".into(),
            reviewer: "bob-ref".into(),
            driver: Some("codex-cli".into()),
            model: Some("o3".into()),
            model_family: Some("openai".into()),
            effort: Some("high".into()),
            notes: "Step 3 is missing bound".into(),
            recorded_at: Utc::now(),
            check_file_hashes: cur_files.clone(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        });

        let MergeOutcome::Clean(merged) = merge_evidence_3way(
            None,
            Some(&ours),
            Some(&theirs),
            &EvidenceMergeCtx {
                current_merkle_hash: Some("H1"),
                current_check_hashes: Some(&cur_files),
                ..Default::default()
            },
        ) else {
            panic!("expected clean evidence merge");
        };
        // Current (H1, F1) failing check MUST beat newer stale (H1, F0) passing check!
        assert!(!merged.checks["py1"].passed);
        assert_eq!(merged.checks["py1"].file_hash, "F1");
        // Conservative referee merge: GAP MUST beat newer PASS on identical hash H1, and both passes are preserved!
        assert_eq!(
            merged.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Gap
        );
        assert_eq!(merged.referee_passes.len(), 2);

        // Legacy hash + canonical hash conservative merge: FAIL under legacy_merkle_hash
        // MUST NOT be erased by a PASS under canonical merkle_hash!
        let legacy_fail = EvidenceFile {
            referee: Some(RefereeRecord {
                verdict: RefereeVerdict::Fail,
                claim_hash: "H1_LEGACY".into(),
                reviewer: "r-legacy".into(),
                driver: None,
                model: None,
                model_family: None,
                effort: None,
                notes: "Fatal counterexample".into(),
                recorded_at: Utc::now(),
                check_file_hashes: cur_files.clone(),
                unanchored_quote: false,
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
                eval_runs: Vec::new(),
                provenance: None,
            }),
            ..Default::default()
        };
        let MergeOutcome::Clean(merged_leg) = merge_evidence_3way(
            None,
            Some(&ours),
            Some(&legacy_fail),
            &EvidenceMergeCtx {
                current_merkle_hash: Some("H1"),
                legacy_merkle_hashes: &["H1_LEGACY"],
                current_check_hashes: Some(&cur_files),
                ..Default::default()
            },
        ) else {
            panic!("expected clean legacy+canonical merge");
        };
        assert_eq!(
            merged_leg.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Fail
        );
        assert_eq!(merged_leg.referee_passes.len(), 2);

        // Conflicting statement locks MUST return Conflict!
        let mut lock_a = EvidenceFile {
            locked_statement_hash: Some("S1".into()),
            ..Default::default()
        };
        let lock_b = EvidenceFile {
            locked_statement_hash: Some("S2".into()),
            ..Default::default()
        };
        assert!(matches!(
            merge_evidence_3way(
                None,
                Some(&lock_a),
                Some(&lock_b),
                &EvidenceMergeCtx {
                    current_merkle_hash: Some("H1"),
                    current_check_hashes: Some(&cur_files),
                    ..Default::default()
                },
            ),
            MergeOutcome::Conflict { .. }
        ));
        // One side locking while other untouched succeeds cleanly.
        lock_a.locked_statement_hash = Some("S1".into());
        let MergeOutcome::Clean(locked) = merge_evidence_3way(
            Some(&EvidenceFile::default()),
            Some(&lock_a),
            Some(&EvidenceFile::default()),
            &EvidenceMergeCtx {
                current_merkle_hash: Some("H1"),
                current_check_hashes: Some(&cur_files),
                ..Default::default()
            },
        ) else {
            panic!("expected single-side lock to merge cleanly");
        };
        assert_eq!(locked.locked_statement_hash.as_deref(), Some("S1"));

        // Concurrent unlock vs v2 lock-interface upgrade must conflict (never produce orphan `(None, Some(ih))`).
        let base_v1_lock = EvidenceFile {
            locked_statement_hash: Some("S1".into()),
            ..Default::default()
        };
        let ours_unlock = EvidenceFile::default();
        let theirs_v2_lock = EvidenceFile {
            locked_statement_hash: Some("S1".into()),
            locked_interface_hash: Some("I1".into()),
            ..Default::default()
        };
        let orphan_attempt = merge_evidence_3way(
            Some(&base_v1_lock),
            Some(&ours_unlock),
            Some(&theirs_v2_lock),
            &EvidenceMergeCtx {
                card_kind: Some(CardKind::Claim),
                ..Default::default()
            },
        );
        assert!(
            matches!(orphan_attempt, MergeOutcome::Conflict { .. }),
            "concurrent unlock vs locked_interface_hash upgrade must conflict cleanly"
        );
    }

    #[test]
    fn manuscript_merger_preserves_conservative_fail_verdict() {
        let o = ManuscriptVerifyReceipt {
            rel_path: "notes/paper.tex".into(),
            file_hash: "M1".into(),
            verdict: ManuscriptVerdict::Pass,
            reviewer: "r1".into(),
            must_fix: vec![],
            ignorable: vec![],
            summary: "ok".into(),
            verified_at: Utc::now() + Duration::seconds(30),
            extra: BTreeMap::new(),
        };
        let t = ManuscriptVerifyReceipt {
            rel_path: "notes/paper.tex".into(),
            file_hash: "M1".into(),
            verdict: ManuscriptVerdict::Fail,
            reviewer: "r2".into(),
            must_fix: vec!["Missing hypothesis".into()],
            ignorable: vec![],
            summary: "fail".into(),
            verified_at: Utc::now(),
            extra: BTreeMap::new(),
        };
        let MergeOutcome::Clean(m) = merge_manuscript_3way(None, Some(&o), Some(&t), Some("M1"))
        else {
            panic!("expected clean manuscript merge");
        };
        assert_eq!(m.verdict, ManuscriptVerdict::Fail);
        assert_eq!(m.must_fix, vec!["Missing hypothesis".to_string()]);
    }

    #[test]
    fn conflict_marker_detector_catches_real_markers_only() {
        assert!(has_conflict_markers(
            "## Proof\n<<<<<<< HEAD\nA\n=======\nB\n>>>>>>> origin/main\n"
        ));
        assert!(!has_conflict_markers(
            "## Proof\nWe note $a \\ll b$ and ======= divider.\n"
        ));
    }

    #[test]
    fn classifies_structured_paths_accurately() {
        assert_eq!(
            classify_structured_path("conventions.toml"),
            Some(StructuredFileKind::ConventionsToml)
        );
        assert_eq!(
            classify_structured_path("threads/cocycles/sources.toml"),
            Some(StructuredFileKind::SourcesToml)
        );
        assert_eq!(
            classify_structured_path(".evidence/_manuscripts/main/notes-paper-tex-deadbeef.json"),
            Some(StructuredFileKind::ManuscriptReceiptJson)
        );
        assert_eq!(
            classify_structured_path(".evidence/main/manuscript-notes-paper-tex.json"),
            Some(StructuredFileKind::ManuscriptReceiptJson)
        );
        assert_eq!(
            classify_structured_path(".evidence/main/lemma-1.json"),
            Some(StructuredFileKind::CardEvidenceJson)
        );
        assert_eq!(
            classify_structured_path(".evidence/_excerpts/zanello/prop-2-2.json"),
            Some(StructuredFileKind::ExcerptReceiptJson)
        );
        assert_eq!(classify_structured_path("threads/main/cards/c1.md"), None);

        // Repo-aware classification disambiguates a real `manuscript-*` card from legacy receipts.
        let dir = tempfile::tempdir().unwrap();
        let card = dir.path().join("threads/main/cards/manuscript-intro.md");
        std::fs::create_dir_all(card.parent().unwrap()).unwrap();
        std::fs::write(&card, "---\ntitle: \"Intro\"\n---\n").unwrap();
        assert_eq!(
            classify_structured_path_in_repo(dir.path(), ".evidence/main/manuscript-intro.json"),
            Some(StructuredFileKind::CardEvidenceJson)
        );
        assert_eq!(
            classify_structured_path_in_repo(
                dir.path(),
                ".evidence/main/manuscript-notes-paper-tex.json"
            ),
            Some(StructuredFileKind::ManuscriptReceiptJson)
        );
        assert_eq!(
            classify_structured_path_in_repo(
                dir.path(),
                ".evidence/_manuscripts/main/notes-paper-tex-deadbeef.json"
            ),
            Some(StructuredFileKind::ManuscriptReceiptJson)
        );
    }

    #[test]
    fn evidence_merger_unions_histories_commutatively_and_preserves_modify_delete() {
        let t0 = Utc::now();
        let e1 = RefereeHistoryEntry {
            claim_hash: "H1".into(),
            statement_hash: Some("S1".into()),
            verdict: RefereeVerdict::Gap,
            reviewer: "driver:claude-code".into(),
            driver: Some("claude-code".into()),
            model: Some("sonnet".into()),
            model_family: Some("anthropic".into()),
            effort: Some("high".into()),
            recorded_at: t0,
            summary: "Missing bound.".into(),
            notes: None,
            git_sha: Some("sha1".into()),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
        };
        let e2 = RefereeHistoryEntry {
            claim_hash: "H2".into(),
            statement_hash: Some("S1".into()),
            verdict: RefereeVerdict::Pass,
            reviewer: "driver:codex-cli".into(),
            driver: Some("codex-cli".into()),
            model: Some("o3".into()),
            model_family: Some("openai".into()),
            effort: Some("high".into()),
            recorded_at: t0, // deliberately tied timestamp
            summary: "Clean.".into(),
            notes: None,
            git_sha: Some("sha2".into()),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
        };
        let s1 = StatementHistoryEntry {
            from_statement_hash: None,
            to_statement_hash: "S1".into(),
            recorded_at: t0,
            action: StatementAction::Lock,
            reason: None,
            fidelity: None,
            git_sha: Some("sha1".into()),
        };
        let s2 = StatementHistoryEntry {
            from_statement_hash: Some("S1".into()),
            to_statement_hash: "S2".into(),
            recorded_at: t0, // deliberately tied timestamp
            action: StatementAction::AcceptedRevision,
            reason: Some("Tightened hypothesis".into()),
            fidelity: None,
            git_sha: Some("sha2".into()),
        };

        let ours = EvidenceFile {
            referee_history: vec![e1.clone()],
            statement_history: vec![s1.clone()],
            ..Default::default()
        };
        let theirs = EvidenceFile {
            referee_history: vec![e1.clone(), e2.clone()],
            statement_history: vec![s2.clone()],
            ..Default::default()
        };
        let cur_files = BTreeMap::new();
        let ev_ctx = EvidenceMergeCtx {
            current_merkle_hash: Some("H2"),
            current_check_hashes: Some(&cur_files),
            ..Default::default()
        };
        let MergeOutcome::Clean(m_ot) =
            merge_evidence_3way(None, Some(&ours), Some(&theirs), &ev_ctx)
        else {
            panic!("expected clean merge");
        };
        let MergeOutcome::Clean(m_to) =
            merge_evidence_3way(None, Some(&theirs), Some(&ours), &ev_ctx)
        else {
            panic!("expected clean commutative merge");
        };
        assert_eq!(m_ot.referee_history.len(), 2);
        assert_eq!(m_ot.statement_history.len(), 2);
        assert_eq!(m_ot.referee_history, m_to.referee_history);
        assert_eq!(m_ot.statement_history, m_to.statement_history);

        // Modify/delete check: adding statement_history on ours vs deleting on theirs MUST conflict
        // (never silently resurrect a deleted receipt file nor drop modified history).
        let base = EvidenceFile::default();
        assert!(matches!(
            merge_evidence_3way(Some(&base), Some(&ours), None, &ev_ctx),
            MergeOutcome::Conflict { .. }
        ));
        assert!(matches!(
            merge_evidence_3way(Some(&base), None, Some(&ours), &ev_ctx),
            MergeOutcome::Conflict { .. }
        ));
        // One-sided creation (`base == None`) remains a clean merge.
        let MergeOutcome::Clean(kept) = merge_evidence_3way(None, Some(&ours), None, &ev_ctx)
        else {
            panic!("expected one-sided evidence creation to merge cleanly");
        };
        assert_eq!(kept.statement_history, vec![s1]);
    }

    #[test]
    fn evidence_merger_preserves_check_failure_history_commutatively_with_legacy_and_restamp() {
        let cur_files = BTreeMap::from([("cx".to_string(), "F2".to_string())]);

        // 1. Legacy failing receipt on `ours` (empty check_failure_history) displaced by current passing receipt on `theirs`.
        let mut legacy_fail_side = EvidenceFile::default();
        legacy_fail_side
            .checks
            .insert("cx".into(), mk_check("cx", "H1", "F1", false, 0));
        let mut fixed_pass_side = EvidenceFile::default();
        fixed_pass_side
            .checks
            .insert("cx".into(), mk_check("cx", "H2", "F2", true, 60));

        let claim_ctx = EvidenceMergeCtx {
            current_merkle_hash: Some("H2"),
            current_check_hashes: Some(&cur_files),
            card_kind: Some(CardKind::Claim),
            ..Default::default()
        };
        let MergeOutcome::Clean(m_ot) = merge_evidence_3way(
            None,
            Some(&legacy_fail_side),
            Some(&fixed_pass_side),
            &claim_ctx,
        ) else {
            panic!("expected clean merge");
        };
        let MergeOutcome::Clean(m_to) = merge_evidence_3way(
            None,
            Some(&fixed_pass_side),
            Some(&legacy_fail_side),
            &claim_ctx,
        ) else {
            panic!("expected clean commutative merge");
        };
        assert!(m_ot.checks["cx"].passed);
        assert_eq!(m_ot.check_failure_history.len(), 1);
        assert_eq!(m_ot.check_failure_history[0].claim_hash, "H1");
        assert_eq!(m_ot.check_failure_history, m_to.check_failure_history);

        // 2. DeadEnd CX WITNESS displaced receipt is NOT falsely backfilled.
        let MergeOutcome::Clean(m_dead) = merge_evidence_3way(
            None,
            Some(&legacy_fail_side),
            Some(&fixed_pass_side),
            &EvidenceMergeCtx {
                current_merkle_hash: Some("H2"),
                current_check_hashes: Some(&cur_files),
                card_kind: Some(CardKind::DeadEnd),
                ..Default::default()
            },
        ) else {
            panic!("expected clean dead-end merge");
        };
        assert!(m_dead.check_failure_history.is_empty());

        // 3. Restamped failing receipt on `ours` (checks.claim_hash = C, history = L) vs passing `theirs`: zero ghost duplicates!
        let mut restamp_side = EvidenceFile::default();
        let orig_fail = mk_check("cx", "LEGACY_L", "F1", false, 0);
        restamp_side.record_check_receipt(
            orig_fail,
            CardKind::Claim,
            Some("S_L".into()),
            Some("aaa1111".into()),
        );
        restamp_side.checks.get_mut("cx").unwrap().claim_hash = "CANON_C".into();
        let MergeOutcome::Clean(m_rs) = merge_evidence_3way(
            None,
            Some(&restamp_side),
            Some(&fixed_pass_side),
            &claim_ctx,
        ) else {
            panic!("expected clean restamp merge");
        };
        assert_eq!(
            m_rs.check_failure_history.len(),
            1,
            "restamped receipt must not duplicate on merge: {:?}",
            m_rs.check_failure_history
        );
        assert_eq!(m_rs.check_failure_history[0].claim_hash, "LEGACY_L");

        // 4. Remote deletion of check receipt + modify/delete of evidence file both preserve failures.
        let MergeOutcome::Clean(m_del_chk) = merge_evidence_3way(
            Some(&legacy_fail_side),
            Some(&legacy_fail_side),
            Some(&EvidenceFile::default()),
            &claim_ctx,
        ) else {
            panic!("expected clean remote check delete merge");
        };
        assert!(!m_del_chk.checks.contains_key("cx"));
        assert_eq!(m_del_chk.check_failure_history.len(), 1);

        let base_empty = EvidenceFile::default();
        assert!(
            matches!(
                merge_evidence_3way(Some(&base_empty), Some(&restamp_side), None, &claim_ctx),
                MergeOutcome::Conflict { .. }
            ),
            "delete-vs-modify of evidence file must pause as conflict rather than silently dropping or resurrecting"
        );
    }

    #[test]
    fn signed_by_merges_commutatively_on_human_signoff_and_excerpt_receipts() {
        let t0 = chrono::DateTime::parse_from_rfc3339("2026-04-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let cur_files = BTreeMap::new();

        let mk_hs = |who: Option<&str>, ts: chrono::DateTime<Utc>| EvidenceFile {
            human_signoff: Some(HumanSignoff {
                claim_hash: "H1".into(),
                note: "checked".into(),
                signed_at: ts,
                signed_by: who.map(String::from),
                had_override_warnings: Vec::new(),
                waived_referee_gap_hash: None,
                waived_referee_gap_hashes: Vec::new(),
            }),
            ..Default::default()
        };
        // Tied timestamp: deterministic commutative tie-break by signed_by.
        let hs_a = mk_hs(Some("Alice"), t0);
        let hs_b = mk_hs(Some("Bob"), t0);
        let hs_ctx = EvidenceMergeCtx {
            current_merkle_hash: Some("H1"),
            current_check_hashes: Some(&cur_files),
            card_kind: Some(CardKind::Claim),
            ..Default::default()
        };
        let MergeOutcome::Clean(m_ab) =
            merge_evidence_3way(None, Some(&hs_a), Some(&hs_b), &hs_ctx)
        else {
            panic!("expected clean signoff merge");
        };
        let MergeOutcome::Clean(m_ba) =
            merge_evidence_3way(None, Some(&hs_b), Some(&hs_a), &hs_ctx)
        else {
            panic!("expected clean commutative signoff merge");
        };
        assert_eq!(m_ab.human_signoff, m_ba.human_signoff);
        assert_eq!(
            m_ab.human_signoff.as_ref().unwrap().signed_by.as_deref(),
            Some("Bob")
        );

        // ExcerptVerifyReceipt: changing signed_by is detected by excerpt_receipt_eq and merges commutatively.
        let base_ex = ExcerptVerifyReceipt {
            source_id: "s1".into(),
            excerpt_slug: "thm1".into(),
            body_hash: "B1".into(),
            method: ExcerptVerifyMethod::HumanVerified,
            verified_at: t0,
            signed_by: None,
            extra: BTreeMap::new(),
        };
        let mut ex_alice = base_ex.clone();
        ex_alice.signed_by = Some("Alice".into());
        let MergeOutcome::Clean(m_ex_one) =
            merge_excerpt_receipt_3way(Some(&base_ex), Some(&base_ex), Some(&ex_alice), Some("B1"))
        else {
            panic!("expected clean excerpt merge");
        };
        assert_eq!(m_ex_one.signed_by.as_deref(), Some("Alice"));

        let mut ex_bob = base_ex.clone();
        ex_bob.signed_by = Some("Bob".into());
        let MergeOutcome::Clean(m_ex_ab) =
            merge_excerpt_receipt_3way(None, Some(&ex_alice), Some(&ex_bob), Some("B1"))
        else {
            panic!("expected clean excerpt tie merge");
        };
        let MergeOutcome::Clean(m_ex_ba) =
            merge_excerpt_receipt_3way(None, Some(&ex_bob), Some(&ex_alice), Some("B1"))
        else {
            panic!("expected clean commutative excerpt tie merge");
        };
        assert_eq!(m_ex_ab, m_ex_ba);
        assert_eq!(m_ex_ab.signed_by.as_deref(), Some("Bob"));
    }

    #[test]
    fn scan_workspace_conflict_markers_covers_library_transcripts() {
        let dir = tempfile::tempdir().unwrap();
        let tr_path = dir.path().join("library/transcripts/lecture-1.md");
        std::fs::create_dir_all(tr_path.parent().unwrap()).unwrap();
        std::fs::write(
            &tr_path,
            "=== SLIDE 1 ===\n<<<<<<< HEAD\nA\n=======\nB\n>>>>>>> origin/main\n",
        )
        .unwrap();
        let found = scan_workspace_conflict_markers(dir.path());
        assert!(
            found
                .iter()
                .any(|p| p == "library/transcripts/lecture-1.md"),
            "expected transcript conflict to be flagged, got {found:?}"
        );
    }

    #[test]
    fn merge_referee_passes_supersedes_check_only_gap_and_retains_math_gap_commutatively() {
        use crate::model::SubcheckStatus;
        let t0 = Utc::now();
        let new_chks: BTreeMap<String, String> = BTreeMap::from([("c1".into(), "new_chk".into())]);
        let new_ctx = EvidenceMergeCtx {
            current_merkle_hash: Some("H1"),
            current_check_hashes: Some(&new_chks),
            ..Default::default()
        };
        let mk = |verdict: RefereeVerdict,
                  dt_secs: i64,
                  chk_h: &str,
                  proof_audit: Option<SubcheckStatus>,
                  check_audit: Option<SubcheckStatus>| RefereeRecord {
            verdict,
            claim_hash: "H1".into(),
            reviewer: "driver:test".into(),
            driver: Some("test".into()),
            model: None,
            model_family: None,
            effort: None,
            notes: format!("{verdict} on {chk_h}"),
            recorded_at: t0 + chrono::Duration::seconds(dt_secs),
            check_file_hashes: BTreeMap::from([("c1".into(), chk_h.into())]),
            unanchored_quote: false,
            proof_audit,
            check_audit,
            excerpt_coverage: Some(SubcheckStatus::Na),
            eval_runs: Vec::new(),
            provenance: None,
        };

        // 1. Check-only GAP on old check hash is superseded by newer PASS on new check hash (commutatively)
        let ours = EvidenceFile {
            referee: Some(mk(
                RefereeVerdict::Gap,
                0,
                "old_chk",
                Some(SubcheckStatus::Pass),
                Some(SubcheckStatus::Fail),
            )),
            ..Default::default()
        };
        let theirs = EvidenceFile {
            referee: Some(mk(
                RefereeVerdict::Pass,
                10,
                "new_chk",
                Some(SubcheckStatus::Pass),
                Some(SubcheckStatus::Pass),
            )),
            ..Default::default()
        };
        let MergeOutcome::Clean(m_ab) =
            merge_evidence_3way(None, Some(&ours), Some(&theirs), &new_ctx)
        else {
            panic!("expected clean merge");
        };
        let MergeOutcome::Clean(m_ba) =
            merge_evidence_3way(None, Some(&theirs), Some(&ours), &new_ctx)
        else {
            panic!("expected clean commutative merge");
        };
        assert_eq!(m_ab.referee.as_ref().unwrap().verdict, RefereeVerdict::Pass);
        assert_eq!(m_ab.referee, m_ba.referee);

        // 2. Mathematical proof GAP (PROOF_AUDIT: FAIL) survives newer PASS on changed check hash!
        let ours_math = EvidenceFile {
            referee: Some(mk(
                RefereeVerdict::Gap,
                0,
                "old_chk",
                Some(SubcheckStatus::Fail),
                Some(SubcheckStatus::Fail),
            )),
            ..Default::default()
        };
        let MergeOutcome::Clean(m_math_ab) =
            merge_evidence_3way(None, Some(&ours_math), Some(&theirs), &new_ctx)
        else {
            panic!("expected clean math gap merge");
        };
        let MergeOutcome::Clean(m_math_ba) =
            merge_evidence_3way(None, Some(&theirs), Some(&ours_math), &new_ctx)
        else {
            panic!("expected clean commutative math gap merge");
        };
        assert_eq!(
            m_math_ab.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Gap
        );
        assert_eq!(m_math_ab.referee, m_math_ba.referee);

        // 3. ABSTAIN also survives newer PASS on changed check hash!
        let ours_abst = EvidenceFile {
            referee: Some(mk(
                RefereeVerdict::Abstain,
                0,
                "old_chk",
                Some(SubcheckStatus::Abstain),
                Some(SubcheckStatus::Pass),
            )),
            ..Default::default()
        };
        let MergeOutcome::Clean(m_abst) =
            merge_evidence_3way(None, Some(&ours_abst), Some(&theirs), &new_ctx)
        else {
            panic!("expected clean abstain merge");
        };
        assert_eq!(
            m_abst.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Abstain
        );
    }

    #[test]
    fn merge_referee_passes_retains_current_check_only_gap_over_newer_stale_pass() {
        use crate::model::SubcheckStatus;
        let t0 = Utc::now();
        let mk = |verdict: RefereeVerdict,
                  dt_secs: i64,
                  chk_h: &str,
                  proof_audit: Option<SubcheckStatus>,
                  check_audit: Option<SubcheckStatus>| RefereeRecord {
            verdict,
            claim_hash: "H1".into(),
            reviewer: "driver:test".into(),
            driver: Some("test".into()),
            model: None,
            model_family: None,
            effort: None,
            notes: format!("{verdict} on {chk_h}"),
            recorded_at: t0 + chrono::Duration::seconds(dt_secs),
            check_file_hashes: BTreeMap::from([("py1".into(), chk_h.into())]),
            unanchored_quote: false,
            proof_audit,
            check_audit,
            excerpt_coverage: Some(SubcheckStatus::Na),
            eval_runs: Vec::new(),
            provenance: None,
        };

        // 1. Check-only GAP on CURRENT F1 at t0 MUST survive newer PASS on STALE F0 at t0+10.
        let cur_f1 = BTreeMap::from([("py1".into(), "F1".into())]);
        let ctx_f1 = EvidenceMergeCtx {
            current_merkle_hash: Some("H1"),
            current_check_hashes: Some(&cur_f1),
            card_kind: Some(CardKind::Claim),
            ..Default::default()
        };
        let gap_on_f1 = EvidenceFile {
            referee: Some(mk(
                RefereeVerdict::Gap,
                0,
                "F1",
                Some(SubcheckStatus::Pass),
                Some(SubcheckStatus::Fail),
            )),
            ..Default::default()
        };
        let stale_pass_on_f0 = EvidenceFile {
            referee: Some(mk(
                RefereeVerdict::Pass,
                10,
                "F0",
                Some(SubcheckStatus::Pass),
                Some(SubcheckStatus::Pass),
            )),
            ..Default::default()
        };
        let MergeOutcome::Clean(ab) =
            merge_evidence_3way(None, Some(&gap_on_f1), Some(&stale_pass_on_f0), &ctx_f1)
        else {
            panic!("expected clean merge");
        };
        let MergeOutcome::Clean(ba) =
            merge_evidence_3way(None, Some(&stale_pass_on_f0), Some(&gap_on_f1), &ctx_f1)
        else {
            panic!("expected clean commutative merge");
        };
        assert_eq!(ab.referee.as_ref().unwrap().verdict, RefereeVerdict::Gap);
        assert_eq!(ab.referee, ba.referee);

        // 2. When disk moved to F2, a newer PASS on stale F1 must NOT drop a check-only GAP on F0.
        let cur_f2 = BTreeMap::from([("py1".into(), "F2".into())]);
        let ctx_f2 = EvidenceMergeCtx {
            current_merkle_hash: Some("H1"),
            current_check_hashes: Some(&cur_f2),
            card_kind: Some(CardKind::Claim),
            ..Default::default()
        };
        let gap_on_f0 = EvidenceFile {
            referee: Some(mk(
                RefereeVerdict::Gap,
                0,
                "F0",
                Some(SubcheckStatus::Pass),
                Some(SubcheckStatus::Fail),
            )),
            ..Default::default()
        };
        let pass_on_f1 = EvidenceFile {
            referee: Some(mk(
                RefereeVerdict::Pass,
                10,
                "F1",
                Some(SubcheckStatus::Pass),
                Some(SubcheckStatus::Pass),
            )),
            ..Default::default()
        };
        let MergeOutcome::Clean(ab2) =
            merge_evidence_3way(None, Some(&gap_on_f0), Some(&pass_on_f1), &ctx_f2)
        else {
            panic!("expected clean merge");
        };
        let MergeOutcome::Clean(ba2) =
            merge_evidence_3way(None, Some(&pass_on_f1), Some(&gap_on_f0), &ctx_f2)
        else {
            panic!("expected clean commutative merge");
        };
        assert_eq!(ab2.referee.as_ref().unwrap().verdict, RefereeVerdict::Gap);
        assert_eq!(ab2.referee, ba2.referee);
    }

    #[test]
    fn pick_check_receipt_prefers_valid_spec_hash_and_kind_commutatively() {
        use crate::model::CheckKind;
        let t0 = chrono::DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let cur_files = BTreeMap::from([("py1".into(), "F1".into())]);

        let spec_falsify_py = CheckSpec {
            id: "py1".into(),
            kind: CheckKind::Falsification,
            runner: Some("py".into()),
            path: "checks/py1.py".into(),
            target: None,
            module: None,
            fresh_checker: false,
            description: String::new(),
        };
        let spec_old_sanity = CheckSpec {
            kind: CheckKind::Sanity,
            ..spec_falsify_py.clone()
        };
        let spec_old_sh = CheckSpec {
            runner: Some("sh".into()),
            ..spec_falsify_py.clone()
        };
        let cur_specs = BTreeMap::from([("py1".into(), spec_falsify_py.clone())]);
        let ctx = EvidenceMergeCtx {
            current_merkle_hash: Some("H1"),
            current_check_hashes: Some(&cur_files),
            current_check_specs: Some(&cur_specs),
            card_kind: Some(CardKind::Claim),
            ..Default::default()
        };

        let mk_rec = |spec: &CheckSpec, passed: bool, dt_secs: i64| {
            let mut r = mk_check("py1", "H1", "F1", passed, dt_secs);
            r.kind = spec.kind;
            r.spec_hash = Some(spec.spec_hash());
            r.ran_at = t0 + chrono::Duration::seconds(dt_secs);
            if !passed {
                r.failure_kind = Some(CheckFailureKind::Counterexample);
            }
            r
        };

        // 1. Current falsification PASS beats newer stale sanity PASS (same claim_hash & file_hash).
        let cur_pass = EvidenceFile {
            checks: BTreeMap::from([("py1".into(), mk_rec(&spec_falsify_py, true, 0))]),
            ..Default::default()
        };
        let stale_sanity_pass = EvidenceFile {
            checks: BTreeMap::from([("py1".into(), mk_rec(&spec_old_sanity, true, 60))]),
            ..Default::default()
        };
        let MergeOutcome::Clean(ab) =
            merge_evidence_3way(None, Some(&cur_pass), Some(&stale_sanity_pass), &ctx)
        else {
            panic!("expected clean merge");
        };
        let MergeOutcome::Clean(ba) =
            merge_evidence_3way(None, Some(&stale_sanity_pass), Some(&cur_pass), &ctx)
        else {
            panic!("expected clean merge");
        };
        assert_eq!(ab.checks["py1"].kind, CheckKind::Falsification);
        assert_eq!(
            ab.checks["py1"].spec_hash.as_deref(),
            Some(spec_falsify_py.spec_hash().as_str())
        );
        assert_eq!(ab.checks, ba.checks);

        // 2. Current runner=py PASS beats older stale runner=sh FAIL (stale failure backfilled).
        let stale_sh_fail = EvidenceFile {
            checks: BTreeMap::from([("py1".into(), mk_rec(&spec_old_sh, false, -60))]),
            ..Default::default()
        };
        let MergeOutcome::Clean(ab2) =
            merge_evidence_3way(None, Some(&cur_pass), Some(&stale_sh_fail), &ctx)
        else {
            panic!("expected clean merge");
        };
        let MergeOutcome::Clean(ba2) =
            merge_evidence_3way(None, Some(&stale_sh_fail), Some(&cur_pass), &ctx)
        else {
            panic!("expected clean merge");
        };
        assert!(ab2.checks["py1"].passed);
        assert_eq!(
            ab2.checks["py1"].spec_hash.as_deref(),
            Some(spec_falsify_py.spec_hash().as_str())
        );
        assert_eq!(ab2.checks, ba2.checks);
        assert_eq!(ab2.check_failure_history.len(), 1);
    }

    #[test]
    fn merge_manuscript_3way_unions_equal_severity_findings_commutatively() {
        let ts1 = chrono::DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let ts2 = chrono::DateTime::parse_from_rfc3339("2026-06-01T12:05:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);

        let a = ManuscriptVerifyReceipt {
            rel_path: "notes/paper.tex".into(),
            file_hash: "H_SAME".into(),
            verdict: crate::manuscript::ManuscriptVerdict::NeedsRevision,
            reviewer: "claude".into(),
            must_fix: vec!["Theorem 2 drops compactness hypothesis".into()],
            ignorable: vec!["Typo in footnote 1".into()],
            summary: "Missing compactness in Thm 2".into(),
            verified_at: ts1,
            extra: BTreeMap::new(),
        };
        let b = ManuscriptVerifyReceipt {
            rel_path: "notes/paper.tex".into(),
            file_hash: "H_SAME".into(),
            verdict: crate::manuscript::ManuscriptVerdict::NeedsRevision,
            reviewer: "codex".into(),
            must_fix: vec![
                "Lemma 4 sign flip in Eq. (7)".into(),
                "Theorem 2 drops compactness hypothesis".into(),
            ],
            ignorable: vec!["Notation clash in Section 3".into()],
            summary: "Sign error in Lemma 4".into(),
            verified_at: ts2,
            extra: BTreeMap::new(),
        };

        let MergeOutcome::Clean(ab) =
            merge_manuscript_3way(None, Some(&a), Some(&b), Some("H_SAME"))
        else {
            panic!("expected clean merge");
        };
        let MergeOutcome::Clean(ba) =
            merge_manuscript_3way(None, Some(&b), Some(&a), Some("H_SAME"))
        else {
            panic!("expected clean commutative merge");
        };
        assert_eq!(
            ab, ba,
            "equal-severity manuscript merge must be commutative"
        );
        assert_eq!(
            ab.must_fix,
            vec![
                "Lemma 4 sign flip in Eq. (7)".to_string(),
                "Theorem 2 drops compactness hypothesis".to_string(),
            ]
        );
        assert_eq!(
            ab.ignorable,
            vec![
                "Notation clash in Section 3".to_string(),
                "Typo in footnote 1".to_string(),
            ]
        );

        // Tied timestamps on different file hashes must also remain strictly commutative.
        let mut c = a.clone();
        c.file_hash = "H_OLD_A".into();
        let mut d = b.clone();
        d.file_hash = "H_OLD_B".into();
        d.verified_at = ts1;
        let MergeOutcome::Clean(cd) =
            merge_manuscript_3way(None, Some(&c), Some(&d), Some("H_NEWER"))
        else {
            panic!("expected clean merge");
        };
        let MergeOutcome::Clean(dc) =
            merge_manuscript_3way(None, Some(&d), Some(&c), Some("H_NEWER"))
        else {
            panic!("expected clean commutative merge");
        };
        assert_eq!(
            cd, dc,
            "unequal-hash tied-timestamp merge must be commutative"
        );
    }

    #[test]
    fn scan_workspace_conflict_markers_covers_formal_bib_and_root_configs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let conflict = "<<<<<<< HEAD\na\n=======\nb\n>>>>>>> origin/main\n";
        fs::create_dir_all(root.join("formal/.lake")).unwrap();
        fs::create_dir_all(root.join("threads/main/notes")).unwrap();
        fs::write(root.join("formal/Proof.lean"), conflict).unwrap();
        fs::write(root.join("formal/.lake/ignored.lean"), conflict).unwrap();
        fs::write(root.join("threads/main/notes/refs.bib"), conflict).unwrap();
        fs::write(root.join("lakefile.toml"), conflict).unwrap();
        fs::write(root.join("spools.toml"), conflict).unwrap();
        fs::write(root.join("flake.nix"), conflict).unwrap();
        fs::write(root.join("lean-toolchain"), conflict).unwrap();

        let hits = scan_workspace_conflict_markers(root);
        assert!(hits.contains(&"formal/Proof.lean".to_string()), "{hits:?}");
        assert!(
            hits.contains(&"threads/main/notes/refs.bib".to_string()),
            "{hits:?}"
        );
        assert!(hits.contains(&"lakefile.toml".to_string()), "{hits:?}");
        assert!(hits.contains(&"spools.toml".to_string()), "{hits:?}");
        assert!(hits.contains(&"flake.nix".to_string()), "{hits:?}");
        assert!(hits.contains(&"lean-toolchain".to_string()), "{hits:?}");
        assert!(
            !hits.iter().any(|h| h.contains(".lake")),
            "hidden .lake files must not be scanned: {hits:?}"
        );
    }

    fn mk_test_referee_record(
        hash: &str,
        verdict: RefereeVerdict,
        reviewer: &str,
        ts: chrono::DateTime<chrono::Utc>,
    ) -> RefereeRecord {
        RefereeRecord {
            claim_hash: hash.into(),
            verdict,
            reviewer: reviewer.into(),
            driver: Some("claude".into()),
            model: Some("opus".into()),
            model_family: None,
            effort: None,
            recorded_at: ts,
            notes: format!("note-{reviewer}"),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            check_file_hashes: BTreeMap::new(),
            eval_runs: Vec::new(),
            provenance: None,
        }
    }

    #[test]
    fn evidence_3way_merge_is_commutative_supersedes_precheck_and_conflicts_on_extra() {
        let t0 = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let t1 = t0 + Duration::seconds(10);

        let mut chk_a = mk_check("c1", "H1", "F1", true, 0);
        chk_a.ran_at = t0;
        chk_a.duration_ms = 15;
        let mut chk_b = chk_a.clone();
        chk_b.duration_ms = 99;
        let mut chk_fail_a = mk_check("c2", "H1", "F2", false, 0);
        chk_fail_a.ran_at = t0;
        chk_fail_a.stderr_tail = "err-a".into();
        let mut chk_fail_b = mk_check("c2", "H1", "F2", false, 0);
        chk_fail_b.ran_at = t0;
        chk_fail_b.stderr_tail = "err-b".into();

        let mut ev_o = EvidenceFile::default();
        ev_o.checks.insert("c1".into(), chk_a);
        ev_o.checks.insert("c2".into(), chk_fail_a);
        ev_o.referee = Some(mk_test_referee_record(
            "H_OLD_A",
            RefereeVerdict::Pass,
            "alpha",
            t0,
        ));
        ev_o.extra.insert("only_o".into(), serde_json::json!(1));
        ev_o.human_signoff = Some(HumanSignoff {
            claim_hash: "H1".into(),
            signed_at: t0,
            note: "note-a".into(),
            had_override_warnings: Vec::new(),
            waived_referee_gap_hash: None,
            waived_referee_gap_hashes: Vec::new(),
            signed_by: Some("alice".into()),
        });

        let mut ev_t = EvidenceFile::default();
        ev_t.checks.insert("c1".into(), chk_b);
        ev_t.checks.insert("c2".into(), chk_fail_b);
        ev_t.referee = Some(mk_test_referee_record(
            "H_OLD_B",
            RefereeVerdict::Gap,
            "beta",
            t0,
        ));
        ev_t.extra.insert("only_t".into(), serde_json::json!(2));
        ev_t.human_signoff = Some(HumanSignoff {
            claim_hash: "H1".into(),
            signed_at: t0,
            note: "note-b".into(),
            had_override_warnings: Vec::new(),
            waived_referee_gap_hash: None,
            waived_referee_gap_hashes: Vec::new(),
            signed_by: Some("bob".into()),
        });

        let check_hashes = BTreeMap::from([("c1".into(), "F1".into()), ("c2".into(), "F2".into())]);
        let ev_ctx = EvidenceMergeCtx {
            current_merkle_hash: Some("H1"),
            current_check_hashes: Some(&check_hashes),
            card_kind: Some(CardKind::Claim),
            ..Default::default()
        };
        let ev_ab = merge_evidence_3way(None, Some(&ev_o), Some(&ev_t), &ev_ctx);
        let ev_ba = merge_evidence_3way(None, Some(&ev_t), Some(&ev_o), &ev_ctx);
        let (MergeOutcome::Clean(m_ab), MergeOutcome::Clean(m_ba)) = (&ev_ab, &ev_ba) else {
            panic!("expected clean commutative evidence merges");
        };
        assert_eq!(m_ab.checks, m_ba.checks);
        assert_eq!(m_ab.referee, m_ba.referee);
        assert_eq!(m_ab.referee_passes, m_ba.referee_passes);
        assert_eq!(m_ab.human_signoff, m_ba.human_signoff);
        assert_eq!(m_ab.extra, m_ba.extra);
        assert_eq!(m_ab.check_failure_history, m_ba.check_failure_history);
        assert_eq!(m_ab.checks["c1"].duration_ms, 99);
        assert_eq!(m_ab.extra.len(), 2);
        assert!(
            !m_ab.check_failure_history.is_empty(),
            "dual failing checks must backfill check_failure_history"
        );

        // Precheck superseded by real pass on same revision.
        let pre_ev = EvidenceFile {
            referee: Some(mk_test_referee_record(
                "H1",
                RefereeVerdict::Gap,
                crate::model::PRECHECK_REVIEWER_ID,
                t1,
            )),
            ..Default::default()
        };
        let real_ev = EvidenceFile {
            referee: Some(mk_test_referee_record(
                "H1",
                RefereeVerdict::Pass,
                "claude-ref",
                t0,
            )),
            ..Default::default()
        };
        let MergeOutcome::Clean(sup_ab) = merge_evidence_3way(
            None,
            Some(&pre_ev),
            Some(&real_ev),
            &EvidenceMergeCtx {
                current_merkle_hash: Some("H1"),
                card_kind: Some(CardKind::Claim),
                ..Default::default()
            },
        ) else {
            panic!("expected clean precheck supersession");
        };
        assert_eq!(
            sup_ab.referee.as_ref().map(|r| r.reviewer.as_str()),
            Some("claude-ref")
        );

        // Conflicting `extra` fields fail closed commutatively.
        let mut cx_o = EvidenceFile::default();
        cx_o.extra.insert("future_k".into(), serde_json::json!("a"));
        let mut cx_t = EvidenceFile::default();
        cx_t.extra.insert("future_k".into(), serde_json::json!("b"));
        assert!(matches!(
            merge_evidence_3way(None, Some(&cx_o), Some(&cx_t), &EvidenceMergeCtx::default()),
            MergeOutcome::Conflict { .. }
        ));
    }

    #[test]
    fn manuscript_3way_merge_is_commutative_and_conflicts_on_extra() {
        let t0 = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let mk_ms = |hash: &str, reviewer: &str, extra_k: &str, extra_v: i64| {
            let mut extra = BTreeMap::new();
            extra.insert(extra_k.into(), serde_json::json!(extra_v));
            ManuscriptVerifyReceipt {
                rel_path: "notes/paper.tex".into(),
                file_hash: hash.into(),
                verdict: ManuscriptVerdict::Pass,
                reviewer: reviewer.into(),
                must_fix: Vec::new(),
                ignorable: Vec::new(),
                summary: format!("sum-{reviewer}"),
                verified_at: t0,
                extra,
            }
        };
        let ms_a = mk_ms("M1", "alice", "ext_a", 1);
        let ms_b = mk_ms("M2", "bob", "ext_b", 2);
        let MergeOutcome::Clean(ms_ab) =
            merge_manuscript_3way(None, Some(&ms_a), Some(&ms_b), Some("M_CUR"))
        else {
            panic!("expected clean manuscript extra merge");
        };
        let MergeOutcome::Clean(ms_ba) =
            merge_manuscript_3way(None, Some(&ms_b), Some(&ms_a), Some("M_CUR"))
        else {
            panic!("expected clean manuscript extra merge");
        };
        assert_eq!(ms_ab, ms_ba);
        assert_eq!(ms_ab.extra.len(), 2);

        let ms_cx_a = mk_ms("M1", "alice", "shared", 1);
        let ms_cx_b = mk_ms("M1", "bob", "shared", 2);
        assert!(matches!(
            merge_manuscript_3way(None, Some(&ms_cx_a), Some(&ms_cx_b), Some("M1")),
            MergeOutcome::Conflict { .. }
        ));
    }

    #[test]
    fn excerpt_receipt_3way_merge_prefers_human_verified_and_conflicts_on_extra() {
        let t0 = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let mk_ex =
            |hash: &str, method: ExcerptVerifyMethod, signed: Option<&str>| ExcerptVerifyReceipt {
                source_id: "p1".into(),
                excerpt_slug: "e1".into(),
                body_hash: hash.into(),
                method,
                verified_at: t0,
                signed_by: signed.map(String::from),
                extra: BTreeMap::new(),
            };
        let ex_human = mk_ex("E1", ExcerptVerifyMethod::HumanVerified, Some("alice"));
        let ex_auto = mk_ex("E1", ExcerptVerifyMethod::OpenedTexExact, None);
        let MergeOutcome::Clean(ex_ab) =
            merge_excerpt_receipt_3way(None, Some(&ex_auto), Some(&ex_human), Some("E1"))
        else {
            panic!("expected clean excerpt merge");
        };
        let MergeOutcome::Clean(ex_ba) =
            merge_excerpt_receipt_3way(None, Some(&ex_human), Some(&ex_auto), Some("E1"))
        else {
            panic!("expected clean excerpt merge");
        };
        assert_eq!(ex_ab, ex_ba);
        assert_eq!(ex_ab.method, ExcerptVerifyMethod::HumanVerified);

        let mut ex_cx_o = ex_human.clone();
        ex_cx_o.extra.insert("k".into(), serde_json::json!(1));
        let mut ex_cx_t = ex_auto.clone();
        ex_cx_t.extra.insert("k".into(), serde_json::json!(2));
        assert!(matches!(
            merge_excerpt_receipt_3way(None, Some(&ex_cx_o), Some(&ex_cx_t), Some("E1")),
            MergeOutcome::Conflict { .. }
        ));
    }

    #[test]
    fn toml_table_3way_merge_is_commutative_and_flags_modify_delete_or_top_level_conflicts() {
        let base_toml = "[symbols]\na = { latex = \"A\" }\nb = { latex = \"B\" }\n";
        let ours_toml = "[symbols]\na = { latex = \"A\" }\nc = { latex = \"C\" }\n";
        let theirs_toml =
            "[symbols]\na = { latex = \"A\" }\nb = { latex = \"B\" }\nd = { latex = \"D\" }\n";
        let MergeOutcome::Clean(t_ab) = merge_toml_table_3way(
            Some(base_toml),
            Some(ours_toml),
            Some(theirs_toml),
            "symbols",
        )
        .unwrap() else {
            panic!("expected clean toml merge");
        };
        let MergeOutcome::Clean(t_ba) = merge_toml_table_3way(
            Some(base_toml),
            Some(theirs_toml),
            Some(ours_toml),
            "symbols",
        )
        .unwrap() else {
            panic!("expected clean commutative toml merge");
        };
        assert_eq!(t_ab, t_ba);
        assert!(!t_ab.contains("b ="), "clean delete of `b` must apply");

        let mod_b = "[symbols]\na = { latex = \"A\" }\nb = { latex = \"B2\" }\n";
        assert!(matches!(
            merge_toml_table_3way(Some(base_toml), Some(ours_toml), Some(mod_b), "symbols")
                .unwrap(),
            MergeOutcome::Conflict { .. }
        ));

        let top_a = "version = 1\n[symbols]\na = { latex = \"A\" }\n";
        let top_b = "version = 2\n[symbols]\na = { latex = \"A\" }\n";
        assert!(matches!(
            merge_toml_table_3way(Some(base_toml), Some(top_a), Some(top_b), "symbols").unwrap(),
            MergeOutcome::Conflict { .. }
        ));
    }

    struct XorShift64(u64);

    impl XorShift64 {
        fn new(seed: u64) -> Self {
            Self(seed.max(1))
        }

        fn next_u64(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn usize(&mut self, bound: usize) -> usize {
            (self.next_u64() as usize) % bound
        }

        fn bool(&mut self) -> bool {
            self.next_u64() & 1 == 1
        }

        fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
            &items[self.usize(items.len())]
        }
    }

    fn evidence_exact_eq(a: &EvidenceFile, b: &EvidenceFile) -> bool {
        let EvidenceFile {
            checks,
            check_failure_history,
            referee,
            referee_passes,
            referee_history,
            statement_history,
            human_signoff,
            locked_statement_hash,
            locked_interface_hash,
            locked_lean_signatures,
            extra,
        } = a;
        *checks == b.checks
            && *check_failure_history == b.check_failure_history
            && *referee == b.referee
            && *referee_passes == b.referee_passes
            && *referee_history == b.referee_history
            && *statement_history == b.statement_history
            && *human_signoff == b.human_signoff
            && *locked_statement_hash == b.locked_statement_hash
            && *locked_interface_hash == b.locked_interface_hash
            && *locked_lean_signatures == b.locked_lean_signatures
            && *extra == b.extra
    }

    fn assert_outcome_eq<T: std::fmt::Debug>(
        a: &MergeOutcome<T>,
        b: &MergeOutcome<T>,
        eq: impl Fn(&T, &T) -> bool,
        ctx: &str,
    ) {
        match (a, b) {
            (MergeOutcome::Clean(x), MergeOutcome::Clean(y)) => {
                assert!(eq(x, y), "{ctx}: Clean mismatch\nleft={x:?}\nright={y:?}");
            }
            (MergeOutcome::Deleted, MergeOutcome::Deleted) => {}
            (MergeOutcome::Conflict { reasons: r1 }, MergeOutcome::Conflict { reasons: r2 }) => {
                assert!(
                    !r1.is_empty() && r1.len() == r2.len(),
                    "{ctx}: Conflict reason count mismatch\nleft={r1:?}\nright={r2:?}"
                );
            }
            _ => panic!("{ctx}: variant mismatch\nleft={a:?}\nright={b:?}"),
        }
    }

    fn gen_check_receipt(
        rng: &mut XorShift64,
        base_ts: chrono::DateTime<Utc>,
        cid: &str,
    ) -> CheckReceipt {
        let hashes = ["H1", "H2", "H3"];
        let fhashes = ["F1", "F2"];
        let kinds = [
            CheckKind::Falsification,
            CheckKind::Sanity,
            CheckKind::FormalProof,
        ];
        let spec_hashes = [None, Some("S1"), Some("S2")];
        let passed = rng.bool();
        let mut lean_import_hashes = BTreeMap::new();
        if rng.bool() {
            lean_import_hashes.insert("A.lean".into(), (*rng.pick(&fhashes)).into());
        }
        CheckReceipt {
            check_id: if rng.usize(4) == 0 {
                "alt".into()
            } else {
                cid.into()
            },
            kind: *rng.pick(&kinds),
            claim_hash: (*rng.pick(&hashes)).into(),
            file_hash: (*rng.pick(&fhashes)).into(),
            passed,
            exit_code: if passed { 0 } else { (rng.usize(2) + 1) as i32 },
            duration_ms: (rng.usize(3) * 10) as u64,
            ran_at: base_ts + Duration::seconds((rng.usize(3) * 10) as i64),
            stdout_tail: (*rng.pick(&["", "ok", "err"])).into(),
            stderr_tail: (*rng.pick(&["", "boom"])).into(),
            lean_axioms: if rng.bool() {
                None
            } else {
                Some(vec![(*rng.pick(&["propext", "Quot.sound"])).into()])
            },
            lean_signature: (*rng.pick(&[None, Some("thm")])).map(str::to_string),
            lean_import_hashes,
            spec_hash: (*rng.pick(&spec_hashes)).map(str::to_string),
            failure_kind: if passed {
                None
            } else {
                *rng.pick(&[
                    None,
                    Some(CheckFailureKind::Counterexample),
                    Some(CheckFailureKind::RunnerError),
                ])
            },
        }
    }

    fn gen_referee_record(rng: &mut XorShift64, base_ts: chrono::DateTime<Utc>) -> RefereeRecord {
        let hashes = ["H1", "H2", "H3"];
        let verdicts = [
            RefereeVerdict::Pass,
            RefereeVerdict::Abstain,
            RefereeVerdict::Gap,
            RefereeVerdict::Fail,
        ];
        let subchecks = [
            None,
            Some(crate::model::SubcheckStatus::Pass),
            Some(crate::model::SubcheckStatus::Fail),
            Some(crate::model::SubcheckStatus::Abstain),
            Some(crate::model::SubcheckStatus::Na),
        ];
        let reviewers = ["rev-a", "rev-b", crate::model::PRECHECK_REVIEWER_ID];
        let mut check_file_hashes = BTreeMap::new();
        if rng.bool() {
            check_file_hashes.insert("c1".into(), (*rng.pick(&["F1", "F2"])).into());
        }
        let eval_runs = if rng.bool() {
            vec![crate::model::RefereeEvalRun {
                lang: (*rng.pick(&["python", "sage"])).into(),
                code: (*rng.pick(&["print(1+1)", "assert False"])).into(),
                exit_code: *rng.pick(&[Some(0), Some(1), None]),
                timed_out: rng.bool(),
                duration_ms: (rng.usize(4) * 50) as u64,
                stdout_tail: (*rng.pick(&["", "2\n", "cx=5\n"])).into(),
                stderr_tail: (*rng.pick(&["", "AssertionError"])).into(),
                sandbox: (*rng.pick(&["bwrap", "seatbelt"])).into(),
            }]
        } else {
            Vec::new()
        };
        RefereeRecord {
            verdict: *rng.pick(&verdicts),
            claim_hash: (*rng.pick(&hashes)).into(),
            reviewer: (*rng.pick(&reviewers)).into(),
            driver: (*rng.pick(&[None, Some("claude"), Some("codex")])).map(str::to_string),
            model: (*rng.pick(&[None, Some("m1"), Some("m2")])).map(str::to_string),
            model_family: (*rng.pick(&[None, Some("famA"), Some("famB")])).map(str::to_string),
            effort: (*rng.pick(&[None, Some("low"), Some("high")])).map(str::to_string),
            notes: (*rng.pick(&["ok", "gap note"])).into(),
            recorded_at: base_ts + Duration::seconds((rng.usize(3) * 10) as i64),
            check_file_hashes,
            unanchored_quote: rng.bool(),
            proof_audit: *rng.pick(&subchecks),
            check_audit: *rng.pick(&subchecks),
            excerpt_coverage: *rng.pick(&subchecks),
            eval_runs,
            provenance: None,
        }
    }

    fn gen_evidence(
        rng: &mut XorShift64,
        base_ts: chrono::DateTime<Utc>,
        canonical: bool,
    ) -> EvidenceFile {
        let mut checks = BTreeMap::new();
        for cid in ["c1", "c2"] {
            if rng.bool() {
                checks.insert(cid.into(), gen_check_receipt(rng, base_ts, cid));
            }
        }
        let (referee, referee_passes) = match rng.usize(4) {
            0 => (None, Vec::new()),
            1 => {
                let r = gen_referee_record(rng, base_ts);
                let passes = if !canonical && rng.bool() {
                    vec![r.clone()]
                } else {
                    Vec::new()
                };
                (Some(r), passes)
            }
            2 => {
                let r1 = gen_referee_record(rng, base_ts);
                let r2 = gen_referee_record(rng, base_ts);
                if canonical {
                    let mut v = vec![r1.clone(), r2];
                    v.sort_by(|a, b| {
                        a.recorded_at
                            .cmp(&b.recorded_at)
                            .then_with(|| cmp_referee_pass_tie(a, b))
                    });
                    v.dedup();
                    let gov = v
                        .iter()
                        .max_by(|a, b| {
                            a.verdict
                                .severity()
                                .cmp(&b.verdict.severity())
                                .then_with(|| a.recorded_at.cmp(&b.recorded_at))
                                .then_with(|| cmp_referee_pass_tie(a, b))
                        })
                        .cloned();
                    let stored = if v.len() > 1 { v } else { Vec::new() };
                    (gov, stored)
                } else {
                    (Some(r1.clone()), vec![r1, r2])
                }
            }
            _ => {
                let r = gen_referee_record(rng, base_ts);
                (Some(r), Vec::new())
            }
        };
        let human_signoff = if rng.bool() {
            Some(HumanSignoff {
                claim_hash: (*rng.pick(&["H1", "H2", "H3"])).into(),
                note: (*rng.pick(&["ok", "waived"])).into(),
                signed_at: base_ts + Duration::seconds((rng.usize(3) * 10) as i64),
                signed_by: (*rng.pick(&[None, Some("alice"), Some("bob")])).map(str::to_string),
                had_override_warnings: match rng.usize(3) {
                    0 => Vec::new(),
                    1 => vec!["w1".into()],
                    _ => vec!["w2".into()],
                },
                waived_referee_gap_hash: (*rng.pick(&[None, Some("G1")])).map(str::to_string),
                waived_referee_gap_hashes: Vec::new(),
            })
        } else {
            None
        };
        let locked_statement_hash =
            (*rng.pick(&[None, Some("L1"), Some("L2")])).map(str::to_string);
        let locked_interface_hash = if locked_statement_hash.is_some() {
            (*rng.pick(&[None, Some("I1"), Some("I2")])).map(str::to_string)
        } else {
            None
        };
        let mut referee_history = Vec::new();
        for _ in 0..rng.usize(3) {
            let rec = gen_referee_record(rng, base_ts);
            referee_history.push(RefereeHistoryEntry::from_record(
                &rec,
                (*rng.pick(&[None, Some("ST1")])).map(str::to_string),
                None,
            ));
        }
        let mut statement_history = Vec::new();
        for _ in 0..rng.usize(3) {
            statement_history.push(StatementHistoryEntry {
                from_statement_hash: (*rng.pick(&[None, Some("ST1")])).map(str::to_string),
                to_statement_hash: (*rng.pick(&["ST1", "ST2"])).into(),
                recorded_at: base_ts + Duration::seconds((rng.usize(3) * 10) as i64),
                action: *rng.pick(&[
                    StatementAction::Lock,
                    StatementAction::Unlock,
                    StatementAction::AcceptedRevision,
                ]),
                reason: (*rng.pick(&[None, Some("r1")])).map(str::to_string),
                fidelity: None,
                git_sha: None,
            });
        }
        let mut check_failure_history = Vec::new();
        for _ in 0..rng.usize(3) {
            let cid = *rng.pick(&["c1", "c2"]);
            let mut r = gen_check_receipt(rng, base_ts, cid);
            r.passed = false;
            check_failure_history.push(CheckFailureEntry::from_receipt(
                &r,
                (*rng.pick(&[None, Some("ST1")])).map(str::to_string),
                (*rng.pick(&[None, Some("g1")])).map(str::to_string),
            ));
        }
        if canonical {
            sort_and_dedup_referee_history(&mut referee_history);
            sort_and_dedup_statement_history(&mut statement_history);
            sort_and_dedup_check_failure_history(&mut check_failure_history);
        }
        let mut extra = BTreeMap::new();
        for k in ["k1", "k2"] {
            match rng.usize(3) {
                1 => {
                    extra.insert(k.into(), serde_json::json!(1));
                }
                2 => {
                    extra.insert(k.into(), serde_json::json!(2));
                }
                _ => {}
            }
        }
        let mut locked_lean_signatures = BTreeMap::new();
        if locked_statement_hash.is_some() && rng.bool() {
            locked_lean_signatures.insert("lean1".into(), format!("thm : Nat -> {}", rng.usize(3)));
        }
        EvidenceFile {
            checks,
            check_failure_history,
            referee,
            referee_passes,
            referee_history,
            statement_history,
            human_signoff,
            locked_statement_hash,
            locked_interface_hash,
            locked_lean_signatures,
            extra,
        }
    }

    fn gen_manuscript(
        rng: &mut XorShift64,
        base_ts: chrono::DateTime<Utc>,
    ) -> ManuscriptVerifyReceipt {
        let mut extra = BTreeMap::new();
        if rng.bool() {
            extra.insert("k".into(), serde_json::json!(rng.usize(2)));
        }
        ManuscriptVerifyReceipt {
            rel_path: (*rng.pick(&["notes/a.tex", "notes/b.tex"])).into(),
            file_hash: (*rng.pick(&["M1", "M2", "M3"])).into(),
            verdict: *rng.pick(&[
                ManuscriptVerdict::Pass,
                ManuscriptVerdict::NeedsRevision,
                ManuscriptVerdict::Fail,
            ]),
            reviewer: (*rng.pick(&["rev1", "rev2"])).into(),
            must_fix: match rng.usize(3) {
                0 => Vec::new(),
                1 => vec!["fix1".into()],
                _ => vec!["fix2".into()],
            },
            ignorable: match rng.usize(2) {
                0 => Vec::new(),
                _ => vec!["nit1".into()],
            },
            summary: (*rng.pick(&["s1", "s2"])).into(),
            verified_at: base_ts + Duration::seconds((rng.usize(3) * 10) as i64),
            extra,
        }
    }

    fn gen_excerpt_receipt(
        rng: &mut XorShift64,
        base_ts: chrono::DateTime<Utc>,
    ) -> ExcerptVerifyReceipt {
        let mut extra = BTreeMap::new();
        if rng.bool() {
            extra.insert("k".into(), serde_json::json!(rng.usize(2)));
        }
        ExcerptVerifyReceipt {
            source_id: (*rng.pick(&["p1", "p2"])).into(),
            excerpt_slug: (*rng.pick(&["e1", "e2"])).into(),
            body_hash: (*rng.pick(&["E1", "E2", "E3"])).into(),
            method: *rng.pick(&[
                ExcerptVerifyMethod::OpenedTexExact,
                ExcerptVerifyMethod::HumanVerified,
            ]),
            verified_at: base_ts + Duration::seconds((rng.usize(3) * 10) as i64),
            signed_by: (*rng.pick(&[None, Some("alice"), Some("bob")])).map(str::to_string),
            extra,
        }
    }

    fn gen_toml_doc(rng: &mut XorShift64) -> Option<String> {
        if rng.usize(5) == 0 {
            return None;
        }
        let mut s = String::new();
        match rng.usize(3) {
            1 => s.push_str("version = 1\n"),
            2 => s.push_str("version = 2\n"),
            _ => {}
        }
        let has_table = rng.usize(4) != 0;
        if has_table {
            s.push_str("[symbols]\n");
            for k in ["a", "b", "c"] {
                match rng.usize(3) {
                    1 => s.push_str(&format!("{k} = {{ symbol = \"{k}1\" }}\n")),
                    2 => s.push_str(&format!("{k} = {{ symbol = \"{k}2\" }}\n")),
                    _ => {}
                }
            }
        }
        Some(s)
    }

    #[test]
    fn property_evidence_merge_commutativity_idempotence_and_conservatism() {
        let mut rng = XorShift64::new(0xA070_C8A4_0201_2026);
        let base_ts = Utc::now();
        let kinds = [None, Some(CardKind::Claim), Some(CardKind::DeadEnd)];
        let leg_opts: [&[&str]; 4] = [&[], &["H2"], &["H3"], &["H2", "H3"]];

        for iter in 0..400 {
            let b = if rng.usize(4) == 0 {
                None
            } else {
                Some(gen_evidence(&mut rng, base_ts, false))
            };
            let o = if rng.usize(5) == 0 {
                None
            } else {
                Some(gen_evidence(&mut rng, base_ts, false))
            };
            let t = if rng.usize(5) == 0 {
                None
            } else {
                Some(gen_evidence(&mut rng, base_ts, false))
            };
            let cur_h = *rng.pick(&[None, Some("H1"), Some("H2")]);
            let leg_h = *rng.pick(&leg_opts);
            let mut cur_checks = BTreeMap::new();
            cur_checks.insert("c1".into(), (*rng.pick(&["F1", "F2"])).into());
            let kind = *rng.pick(&kinds);

            let prop_ctx = EvidenceMergeCtx {
                current_merkle_hash: cur_h,
                legacy_merkle_hashes: leg_h,
                current_check_hashes: Some(&cur_checks),
                card_kind: kind,
                ..Default::default()
            };

            // 1. Strict commutativity: merge(b, o, t) == merge(b, t, o).
            let ab = merge_evidence_3way(b.as_ref(), o.as_ref(), t.as_ref(), &prop_ctx);
            let ba = merge_evidence_3way(b.as_ref(), t.as_ref(), o.as_ref(), &prop_ctx);
            assert_outcome_eq(&ab, &ba, evidence_exact_eq, &format!("ev commute #{iter}"));

            // 2. Epistemic conservatism on concurrent check merges: a current failing check on
            // the same (claim_hash, file_hash) must never be overwritten by a passing check.
            if let (Some(ov), Some(tv), MergeOutcome::Clean(merged)) = (&o, &t, &ab) {
                for (cid, cfh) in &cur_checks {
                    if let (Some(oc), Some(tc), Some(mc)) = (
                        ov.checks.get(cid),
                        tv.checks.get(cid),
                        merged.checks.get(cid),
                    ) {
                        let bv = b.as_ref().and_then(|x| x.checks.get(cid));
                        let concurrent = Some(oc) != bv && Some(tc) != bv && oc != tc;
                        let oc_cur = hash_matches_current(&oc.claim_hash, cur_h, leg_h)
                            && oc.file_hash == *cfh;
                        let tc_cur = hash_matches_current(&tc.claim_hash, cur_h, leg_h)
                            && tc.file_hash == *cfh;
                        if concurrent && oc_cur && tc_cur && (!oc.passed || !tc.passed) {
                            assert!(
                                !mc.passed,
                                "ev conservatism #{iter}: passing check overwrote failing check"
                            );
                        }
                    }
                }
            }

            // 3. Canonical idempotence & identity (non-history fields + monotonic histories).
            let bc = gen_evidence(&mut rng, base_ts, true);
            let ac = gen_evidence(&mut rng, base_ts, true);
            let idem = merge_evidence_3way(Some(&bc), Some(&ac), Some(&ac), &prop_ctx);
            assert_outcome_eq(
                &idem,
                &MergeOutcome::Clean(ac.clone()),
                evidence_exact_eq,
                &format!("ev idempotence #{iter}"),
            );

            let ident = merge_evidence_3way(Some(&bc), Some(&ac), Some(&bc), &prop_ctx);
            let MergeOutcome::Clean(m) = ident else {
                panic!("ev identity #{iter}: expected Clean, got {ident:?}");
            };
            assert_eq!(m.checks, ac.checks, "ev identity checks #{iter}");
            assert_eq!(m.referee, ac.referee, "ev identity referee #{iter}");
            assert_eq!(
                m.referee_passes, ac.referee_passes,
                "ev identity referee_passes #{iter}"
            );
            assert_eq!(
                m.human_signoff, ac.human_signoff,
                "ev identity signoff #{iter}"
            );
            assert_eq!(
                m.locked_statement_hash, ac.locked_statement_hash,
                "ev identity lock #{iter}"
            );
            assert_eq!(m.extra, ac.extra, "ev identity extra #{iter}");
            for sh in ac.statement_history.iter().chain(&bc.statement_history) {
                assert!(
                    m.statement_history.contains(sh),
                    "ev identity dropped statement_history #{iter}"
                );
            }
            for cf in ac
                .check_failure_history
                .iter()
                .chain(&bc.check_failure_history)
            {
                assert!(
                    m.check_failure_history
                        .iter()
                        .any(|x| x.same_failure_payload(cf)),
                    "ev identity dropped check_failure_history #{iter}"
                );
            }
        }
    }

    #[test]
    fn property_manuscript_and_excerpt_and_toml_mergers_satisfy_algebraic_laws() {
        let mut rng = XorShift64::new(0xB17E_5EED_0201_2026);
        let base_ts = Utc::now();

        for iter in 0..300 {
            // 1. Manuscript receipts: commutativity, idempotence, identity, conservatism.
            let mb = if rng.usize(4) == 0 {
                None
            } else {
                Some(gen_manuscript(&mut rng, base_ts))
            };
            let mo = if rng.usize(5) == 0 {
                None
            } else {
                Some(gen_manuscript(&mut rng, base_ts))
            };
            let mt = if rng.usize(5) == 0 {
                None
            } else {
                Some(gen_manuscript(&mut rng, base_ts))
            };
            let cur_mf = *rng.pick(&[None, Some("M1"), Some("M2")]);
            let m_ab = merge_manuscript_3way(mb.as_ref(), mo.as_ref(), mt.as_ref(), cur_mf);
            let m_ba = merge_manuscript_3way(mb.as_ref(), mt.as_ref(), mo.as_ref(), cur_mf);
            assert_outcome_eq(&m_ab, &m_ba, |x, y| x == y, &format!("ms commute #{iter}"));
            let m_idem = merge_manuscript_3way(mb.as_ref(), mo.as_ref(), mo.as_ref(), cur_mf);
            let expected_mo = match &mo {
                Some(v) => MergeOutcome::Clean(v.clone()),
                None => MergeOutcome::Deleted,
            };
            assert_outcome_eq(
                &m_idem,
                &expected_mo,
                |x, y| x == y,
                &format!("ms idem #{iter}"),
            );
            let m_id = merge_manuscript_3way(mb.as_ref(), mo.as_ref(), mb.as_ref(), cur_mf);
            assert_outcome_eq(
                &m_id,
                &expected_mo,
                |x, y| x == y,
                &format!("ms id #{iter}"),
            );
            if let (Some(o), Some(t), MergeOutcome::Clean(w)) = (&mo, &mt, &m_ab)
                && mo != mb
                && mt != mb
                && cur_mf.is_some_and(|h| o.file_hash == h && t.file_hash == h)
            {
                assert!(
                    manuscript_severity(w.verdict)
                        >= manuscript_severity(o.verdict).max(manuscript_severity(t.verdict)),
                    "ms conservatism #{iter}"
                );
            }

            // 2. Excerpt verification receipts: commutativity, idempotence, identity, HumanVerified precedence.
            let eb = if rng.usize(4) == 0 {
                None
            } else {
                Some(gen_excerpt_receipt(&mut rng, base_ts))
            };
            let eo = if rng.usize(5) == 0 {
                None
            } else {
                Some(gen_excerpt_receipt(&mut rng, base_ts))
            };
            let et = if rng.usize(5) == 0 {
                None
            } else {
                Some(gen_excerpt_receipt(&mut rng, base_ts))
            };
            let cur_ef = *rng.pick(&[None, Some("E1"), Some("E2")]);
            let e_ab = merge_excerpt_receipt_3way(eb.as_ref(), eo.as_ref(), et.as_ref(), cur_ef);
            let e_ba = merge_excerpt_receipt_3way(eb.as_ref(), et.as_ref(), eo.as_ref(), cur_ef);
            assert_outcome_eq(&e_ab, &e_ba, |x, y| x == y, &format!("ex commute #{iter}"));
            let expected_eo = match &eo {
                Some(v) => MergeOutcome::Clean(v.clone()),
                None => MergeOutcome::Deleted,
            };
            let e_idem = merge_excerpt_receipt_3way(eb.as_ref(), eo.as_ref(), eo.as_ref(), cur_ef);
            assert_outcome_eq(
                &e_idem,
                &expected_eo,
                |x, y| x == y,
                &format!("ex idem #{iter}"),
            );
            let e_id = merge_excerpt_receipt_3way(eb.as_ref(), eo.as_ref(), eb.as_ref(), cur_ef);
            assert_outcome_eq(
                &e_id,
                &expected_eo,
                |x, y| x == y,
                &format!("ex id #{iter}"),
            );
            if let (Some(o), Some(t), MergeOutcome::Clean(w)) = (&eo, &et, &e_ab)
                && eo != eb
                && et != eb
                && cur_ef.is_some_and(|h| o.body_hash == h && t.body_hash == h)
                && (o.method == ExcerptVerifyMethod::HumanVerified
                    || t.method == ExcerptVerifyMethod::HumanVerified)
            {
                assert_eq!(
                    w.method,
                    ExcerptVerifyMethod::HumanVerified,
                    "ex human pref #{iter}"
                );
            }

            // 3. TOML table merger: commutativity, idempotence, identity (comparing parsed toml::Value).
            let tb = gen_toml_doc(&mut rng);
            let to = gen_toml_doc(&mut rng);
            let tt = gen_toml_doc(&mut rng);
            let toml_eq = |x: &String, y: &String| -> bool {
                let vx: toml::Value = toml::from_str(x).unwrap();
                let vy: toml::Value = toml::from_str(y).unwrap();
                vx == vy
            };
            let t_ab =
                merge_toml_table_3way(tb.as_deref(), to.as_deref(), tt.as_deref(), "symbols")
                    .unwrap();
            let t_ba =
                merge_toml_table_3way(tb.as_deref(), tt.as_deref(), to.as_deref(), "symbols")
                    .unwrap();
            assert_outcome_eq(&t_ab, &t_ba, toml_eq, &format!("toml commute #{iter}"));

            let expected_to = match &to {
                Some(s) => MergeOutcome::Clean(s.clone()),
                None => MergeOutcome::Deleted,
            };
            let t_idem =
                merge_toml_table_3way(tb.as_deref(), to.as_deref(), to.as_deref(), "symbols")
                    .unwrap();
            assert_outcome_eq(
                &t_idem,
                &expected_to,
                toml_eq,
                &format!("toml idem #{iter}"),
            );

            let t_id =
                merge_toml_table_3way(tb.as_deref(), to.as_deref(), tb.as_deref(), "symbols")
                    .unwrap();
            assert_outcome_eq(&t_id, &expected_to, toml_eq, &format!("toml id #{iter}"));
        }
    }

    #[test]
    fn regression_merge_tie_breakers_canonical_passes_backfill_and_fail_closed_inputs() {
        let t0 = Utc::now();

        // 1. Check tie-break on check_id, kind, spec_hash, and failure_kind + conservative Counterexample > RunnerError.
        let c_base = mk_check("c1", "H1", "F1", true, 0);
        for mut c_other in [c_base.clone(), c_base.clone(), c_base.clone()]
            .into_iter()
            .enumerate()
            .map(|(i, mut c)| {
                match i {
                    0 => c.check_id = "c2".into(),
                    1 => c.kind = CheckKind::Sanity,
                    _ => c.spec_hash = Some("S1".into()),
                }
                c
            })
        {
            c_other.ran_at = c_base.ran_at;
            let empty_ctx = EvidenceMergeCtx::default();
            assert_eq!(
                pick_check_receipt(&c_base, &c_other, &empty_ctx, None, None),
                pick_check_receipt(&c_other, &c_base, &empty_ctx, None, None),
                "pick_check_receipt must be commutative on all CheckReceipt fields"
            );
        }
        let mut c_cx = mk_check("c1", "H1", "F1", false, 0);
        c_cx.failure_kind = Some(CheckFailureKind::Counterexample);
        let mut c_err = mk_check("c1", "H1", "F1", false, 60);
        c_err.failure_kind = Some(CheckFailureKind::RunnerError);
        let h1_ctx = EvidenceMergeCtx {
            current_merkle_hash: Some("H1"),
            ..Default::default()
        };
        let p_ab = pick_check_receipt(&c_cx, &c_err, &h1_ctx, Some("F1"), None);
        let p_ba = pick_check_receipt(&c_err, &c_cx, &h1_ctx, Some("F1"), None);
        assert_eq!(
            p_ab, c_cx,
            "earlier Counterexample must beat later RunnerError"
        );
        assert_eq!(
            p_ab, p_ba,
            "Counterexample vs RunnerError must be commutative"
        );

        // 2. Referee pass tie-break on model_family, effort, unanchored_quote, and subcheck fields.
        let r_base = RefereeRecord {
            verdict: RefereeVerdict::Pass,
            claim_hash: "H1".into(),
            reviewer: "rev".into(),
            driver: Some("claude".into()),
            model: Some("m1".into()),
            model_family: None,
            effort: None,
            notes: "ok".into(),
            recorded_at: t0,
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        };
        for i in 0..6 {
            let mut r_other = r_base.clone();
            match i {
                0 => r_other.model_family = Some("anthropic".into()),
                1 => r_other.effort = Some("high".into()),
                2 => r_other.unanchored_quote = true,
                3 => r_other.proof_audit = Some(crate::model::SubcheckStatus::Pass),
                4 => r_other.check_audit = Some(crate::model::SubcheckStatus::Fail),
                _ => r_other.excerpt_coverage = Some(crate::model::SubcheckStatus::Na),
            }
            assert_ne!(
                cmp_referee_pass_tie(&r_base, &r_other),
                std::cmp::Ordering::Equal,
                "cmp_referee_pass_tie must distinguish field variant {i}"
            );
            assert_eq!(
                cmp_referee_pass_tie(&r_base, &r_other),
                cmp_referee_pass_tie(&r_other, &r_base).reverse()
            );
        }

        // 3. HumanSignoff tie-break on had_override_warnings.
        let h_a = HumanSignoff {
            claim_hash: "H1".into(),
            note: "ok".into(),
            signed_at: t0,
            signed_by: Some("alice".into()),
            had_override_warnings: vec!["w1".into()],
            waived_referee_gap_hash: None,
            waived_referee_gap_hashes: Vec::new(),
        };
        let mut h_b = h_a.clone();
        h_b.had_override_warnings = vec!["w2".into()];
        assert_eq!(
            pick_human_signoff(&h_a, &h_b, Some("H1"), &[]),
            pick_human_signoff(&h_b, &h_a, Some("H1"), &[])
        );

        // 4. Canonical single-pass referee_passes ([] vs [r]) merges commutatively.
        let ev_empty_passes = EvidenceFile {
            referee: Some(r_base.clone()),
            referee_passes: Vec::new(),
            ..EvidenceFile::default()
        };
        let ev_singleton_passes = EvidenceFile {
            referee: Some(r_base.clone()),
            referee_passes: vec![r_base],
            ..EvidenceFile::default()
        };
        let s_ctx = EvidenceMergeCtx {
            current_merkle_hash: Some("H1"),
            card_kind: Some(CardKind::Claim),
            ..Default::default()
        };
        let MergeOutcome::Clean(m1) = merge_evidence_3way(
            None,
            Some(&ev_empty_passes),
            Some(&ev_singleton_passes),
            &s_ctx,
        ) else {
            panic!("expected clean referee merge");
        };
        let MergeOutcome::Clean(m2) = merge_evidence_3way(
            None,
            Some(&ev_singleton_passes),
            Some(&ev_empty_passes),
            &s_ctx,
        ) else {
            panic!("expected clean referee merge");
        };
        assert!(evidence_exact_eq(&m1, &m2));
        assert!(m1.referee_passes.is_empty());

        // 5. Dual distinct failing checks with identical ran_at but distinct claim_hash both backfill.
        let mut fail_a = mk_check("c1", "H1", "F1", false, 0);
        fail_a.ran_at = t0;
        let mut fail_b = fail_a.clone();
        fail_b.claim_hash = "H2".into();
        let ev_fa = EvidenceFile {
            checks: BTreeMap::from([("c1".into(), fail_a)]),
            ..EvidenceFile::default()
        };
        let ev_fb = EvidenceFile {
            checks: BTreeMap::from([("c1".into(), fail_b)]),
            ..EvidenceFile::default()
        };
        let fb_ctx = EvidenceMergeCtx {
            card_kind: Some(CardKind::Claim),
            ..Default::default()
        };
        let MergeOutcome::Clean(fb_ab) =
            merge_evidence_3way(None, Some(&ev_fa), Some(&ev_fb), &fb_ctx)
        else {
            panic!("expected clean backfill merge");
        };
        let MergeOutcome::Clean(fb_ba) =
            merge_evidence_3way(None, Some(&ev_fb), Some(&ev_fa), &fb_ctx)
        else {
            panic!("expected clean backfill merge");
        };
        assert!(evidence_exact_eq(&fb_ab, &fb_ba));
        assert_eq!(fb_ab.check_failure_history.len(), 2);

        // 6. TOML merger: fail closed on corrupt TOML even on delete path, reject non-table scalar,
        // and do not resurrect an empty deleted [symbols] table.
        assert!(
            merge_toml_table_3way(Some("bad = ["), Some("bad = ["), None, "symbols").is_err(),
            "corrupt TOML must fail closed even when ours == base and theirs is None"
        );
        assert!(
            merge_toml_table_3way(
                Some("[symbols]\n"),
                Some("symbols = \"corrupt\"\n"),
                Some("[symbols]\n"),
                "symbols"
            )
            .is_err(),
            "non-table scalar at table_key must fail closed"
        );
        let MergeOutcome::Clean(no_resurrect) = merge_toml_table_3way(
            Some("version = 1\n[symbols]\n"),
            Some("version = 1\n"),
            Some("version = 1\n[symbols]\n"),
            "symbols",
        )
        .unwrap() else {
            panic!("expected clean TOML merge");
        };
        let parsed: toml::Value = toml::from_str(&no_resurrect).unwrap();
        assert!(
            parsed.get("symbols").is_none(),
            "deleting empty [symbols] must not resurrect it: {no_resurrect:?}"
        );

        // 7. Corrupt receipt JSON fails closed across EvidenceFile, ManuscriptVerifyReceipt, ExcerptVerifyReceipt.
        for bad in ["{", "{\"checks\": \"wrong\"}", "{\"referee\": 42}", "null"] {
            assert!(serde_json::from_str::<EvidenceFile>(bad).is_err());
            assert!(serde_json::from_str::<ManuscriptVerifyReceipt>(bad).is_err());
            assert!(serde_json::from_str::<ExcerptVerifyReceipt>(bad).is_err());
        }
    }

    #[test]
    fn thread_toml_3way_merge_algebra() {
        // ThreadToml 3-way merger is commutative, idempotent, merges exports/imports sets,
        // preserves unknown extra keys, merges [runners], and conflicts on diverging edits.
        assert_eq!(
            classify_structured_path("threads/t1/thread.toml"),
            Some(StructuredFileKind::ThreadToml)
        );
        let base_t = "title = \"T\"\nquestion = \"Q\"\nmode = \"hybrid\"\nexports = [\"a\"]\nimports = [\"base\"]\n";
        let ours_t = "title = \"T\"\nquestion = \"Q\"\nmode = \"hybrid\"\nexports = [\"a\", \"b\"]\nimports = [\"base\"]\n";
        let theirs_t = "title = \"T\"\nquestion = \"Q\"\nmode = \"hybrid\"\nexports = [\"a\", \"c\"]\nimports = [\"base\", \"aux\"]\n";
        let MergeOutcome::Clean(m_ot) = merge_structured_toml_3way(
            StructuredFileKind::ThreadToml,
            Some(base_t),
            Some(ours_t),
            Some(theirs_t),
        )
        .unwrap() else {
            panic!("expected clean thread.toml merge");
        };
        let MergeOutcome::Clean(m_to) = merge_structured_toml_3way(
            StructuredFileKind::ThreadToml,
            Some(base_t),
            Some(theirs_t),
            Some(ours_t),
        )
        .unwrap() else {
            panic!("expected commutative clean thread.toml merge");
        };
        assert_eq!(m_ot, m_to, "thread.toml merge must be commutative");
        let parsed_t: crate::model::ThreadConfig = toml::from_str(&m_ot).unwrap();
        assert_eq!(parsed_t.exports, vec!["a", "b", "c"]);
        assert_eq!(parsed_t.imports, vec!["aux", "base"]);

        let ours_status =
            "title = \"T\"\nquestion = \"Q\"\nmode = \"hybrid\"\nstatus = \"settled\"\n";
        let theirs_status =
            "title = \"T\"\nquestion = \"Q\"\nmode = \"hybrid\"\nstatus = \"parked\"\n";
        assert!(matches!(
            merge_structured_toml_3way(
                StructuredFileKind::ThreadToml,
                Some(base_t),
                Some(ours_status),
                Some(theirs_status)
            )
            .unwrap(),
            MergeOutcome::Conflict { .. }
        ));

        // 9. Extended thread.toml algebra: empty fail-closed, idempotency, unknown `extra` keys,
        //    `[runners]` map merge/conflict, one-sided set removals, delete/modify, and semantic
        //    `settled` + `mode` conflict guard.
        assert!(
            merge_structured_toml_3way(
                StructuredFileKind::ThreadToml,
                Some(base_t),
                Some(""),
                Some(theirs_t)
            )
            .is_err(),
            "empty/truncated thread.toml must fail closed"
        );
        let MergeOutcome::Clean(idem) = merge_structured_toml_3way(
            StructuredFileKind::ThreadToml,
            Some(base_t),
            Some(ours_t),
            Some(ours_t),
        )
        .unwrap() else {
            panic!("idempotent merge must be clean");
        };
        let parsed_idem: crate::model::ThreadConfig = toml::from_str(&idem).unwrap();
        let parsed_ours: crate::model::ThreadConfig = toml::from_str(ours_t).unwrap();
        assert_eq!(parsed_idem, parsed_ours);

        // One-sided removal from exports/imports + unknown extra keys + [runners] merge
        let base_ext = "title = \"T\"\nquestion = \"Q\"\nmode = \"hybrid\"\nexports = [\"a\", \"b\"]\nimports = [\"base\", \"old\"]\ncustom_flag = \"v1\"\n[runners]\npython = [\"python3\"]\n";
        let ours_ext = "title = \"T\"\nquestion = \"Q\"\nmode = \"hybrid\"\nexports = [\"a\"]\nimports = [\"base\", \"old\"]\ncustom_flag = \"v1\"\nours_extra = 7\n[runners]\npython = [\"python3\"]\nsage = [\"sage\"]\n";
        let theirs_ext = "title = \"T\"\nquestion = \"Q\"\nmode = \"hybrid\"\nexports = [\"a\", \"b\", \"c\"]\nimports = [\"base\"]\ncustom_flag = \"v2\"\n[runners]\npython = [\"python3\"]\ngp = [\"gp\"]\n";
        let MergeOutcome::Clean(m_ext) = merge_structured_toml_3way(
            StructuredFileKind::ThreadToml,
            Some(base_ext),
            Some(ours_ext),
            Some(theirs_ext),
        )
        .unwrap() else {
            panic!("expected clean extended thread.toml merge");
        };
        let parsed_ext: crate::model::ThreadConfig = toml::from_str(&m_ext).unwrap();
        assert_eq!(parsed_ext.exports, vec!["a", "c"]);
        assert_eq!(parsed_ext.imports, vec!["base"]);
        assert_eq!(
            parsed_ext.extra.get("custom_flag").and_then(|v| v.as_str()),
            Some("v2")
        );
        assert_eq!(
            parsed_ext
                .extra
                .get("ours_extra")
                .and_then(|v| v.as_integer()),
            Some(7)
        );
        assert!(parsed_ext.runners.contains_key("sage") && parsed_ext.runners.contains_key("gp"));

        // Diverging [runners] entry conflicts
        let ours_r =
            "title = \"T\"\nquestion = \"Q\"\nmode = \"hybrid\"\n[runners]\npython = [\"py1\"]\n";
        let theirs_r =
            "title = \"T\"\nquestion = \"Q\"\nmode = \"hybrid\"\n[runners]\npython = [\"py2\"]\n";
        assert!(matches!(
            merge_structured_toml_3way(
                StructuredFileKind::ThreadToml,
                Some(base_ext),
                Some(ours_r),
                Some(theirs_r)
            )
            .unwrap(),
            MergeOutcome::Conflict { .. }
        ));

        // Clean delete vs modify/delete conflict
        assert!(matches!(
            merge_structured_toml_3way(
                StructuredFileKind::ThreadToml,
                Some(base_t),
                Some(base_t),
                None
            )
            .unwrap(),
            MergeOutcome::Deleted
        ));
        assert!(matches!(
            merge_structured_toml_3way(
                StructuredFileKind::ThreadToml,
                Some(base_t),
                Some(ours_t),
                None
            )
            .unwrap(),
            MergeOutcome::Conflict { .. }
        ));

        // Concurrent status=settled + mode change conflicts semantically
        let ours_settle =
            "title = \"T\"\nquestion = \"Q\"\nmode = \"hybrid\"\nstatus = \"settled\"\n";
        let theirs_mode = "title = \"T\"\nquestion = \"Q\"\nmode = \"formal\"\n";
        assert!(matches!(
            merge_structured_toml_3way(
                StructuredFileKind::ThreadToml,
                Some(base_t),
                Some(ours_settle),
                Some(theirs_mode)
            )
            .unwrap(),
            MergeOutcome::Conflict { .. }
        ));
    }

    #[test]
    fn conventions_toml_merges_defaults_and_symbols_disjointly_and_conflicts_on_assumptions() {
        let base = "standing_assumptions = \"Fix prime p.\"\n\n[defaults]\nrings = \"commutative_unital\"\n\n[symbols.G]\nsymbol = \"$G$\"\ndefinition = \"Group\"\n";
        let ours = "standing_assumptions = \"Fix prime p.\"\n\n[defaults]\nrings = \"commutative_unital\"\nfrobenius = \"geometric\"\n\n[symbols.G]\nsymbol = \"$G$\"\ndefinition = \"Group\"\n\n[symbols.A]\nsymbol = \"$A$\"\ndefinition = \"Ring\"\n";
        let theirs = "standing_assumptions = \"Fix prime p.\"\n\n[defaults]\nrings = \"commutative_unital\"\ncohomology_indexing = \"cohomological\"\n\n[symbols.G]\nsymbol = \"$G$\"\ndefinition = \"Group\"\n\n[symbols.B]\nsymbol = \"$B$\"\ndefinition = \"Module\"\n";

        let MergeOutcome::Clean(ab) = merge_structured_toml_3way(
            StructuredFileKind::ConventionsToml,
            Some(base),
            Some(ours),
            Some(theirs),
        )
        .unwrap() else {
            panic!("disjoint [defaults] and [symbols] additions must merge cleanly");
        };
        let MergeOutcome::Clean(ba) = merge_structured_toml_3way(
            StructuredFileKind::ConventionsToml,
            Some(base),
            Some(theirs),
            Some(ours),
        )
        .unwrap() else {
            panic!("merge must be commutative");
        };
        assert_eq!(ab, ba);
        let parsed: crate::model::ConventionsFile = toml::from_str(&ab).unwrap();
        assert_eq!(
            parsed.defaults.get("frobenius").map(String::as_str),
            Some("geometric")
        );
        assert_eq!(
            parsed
                .defaults
                .get("cohomology_indexing")
                .map(String::as_str),
            Some("cohomological")
        );
        assert!(parsed.symbols.contains_key("A") && parsed.symbols.contains_key("B"));

        // Conflicting edits to `standing_assumptions` must conflict conservatively.
        let ours_sa = "standing_assumptions = \"Fix odd prime p.\"\n";
        let theirs_sa = "standing_assumptions = \"Fix prime p > 3.\"\n";
        assert!(matches!(
            merge_structured_toml_3way(
                StructuredFileKind::ConventionsToml,
                Some(base),
                Some(ours_sa),
                Some(theirs_sa)
            )
            .unwrap(),
            MergeOutcome::Conflict { .. }
        ));
    }

    #[test]
    fn spool_pins_merge_commutatively_and_reject_frankenspool_sha_skew() {
        let base = serde_json::json!({
            "schema_version": 1,
            "mount": "stacks",
            "pack_name": "stacks",
            "spool_file_sha256": "aaaa",
            "pins": {},
            "suspect": {}
        })
        .to_string();
        let ours = serde_json::json!({
            "schema_version": 1,
            "mount": "stacks",
            "pack_name": "stacks",
            "spool_file_sha256": "aaaa",
            "pins": {
                "01MB": {
                    "kind": "theorem",
                    "state": "external",
                    "interface_hash": "h1",
                    "title": "Proper base change",
                    "locator": "Tag 01MB",
                    "scope_id": "root",
                    "pinned_at": "2026-01-01T00:00:00Z"
                }
            },
            "suspect": {}
        })
        .to_string();
        let theirs = serde_json::json!({
            "schema_version": 1,
            "mount": "stacks",
            "pack_name": "stacks",
            "spool_file_sha256": "aaaa",
            "pins": {
                "02AA": {
                    "kind": "definition",
                    "state": "external",
                    "interface_hash": "h2",
                    "title": "Smooth morphism",
                    "locator": "Tag 02AA",
                    "scope_id": "root",
                    "pinned_at": "2026-01-01T00:00:00Z"
                }
            },
            "suspect": {}
        })
        .to_string();

        let base: crate::model::SpoolPinsFile = serde_json::from_str(&base).unwrap();
        let ours: crate::model::SpoolPinsFile = serde_json::from_str(&ours).unwrap();
        let theirs: crate::model::SpoolPinsFile = serde_json::from_str(&theirs).unwrap();

        let MergeOutcome::Clean(ab) =
            merge_spool_pins_3way(Some(&base), Some(&ours), Some(&theirs), Some("aaaa"))
        else {
            panic!("disjoint pins under same spool_file_sha256 must merge cleanly");
        };
        let MergeOutcome::Clean(ba) =
            merge_spool_pins_3way(Some(&base), Some(&theirs), Some(&ours), Some("aaaa"))
        else {
            panic!("spool pin merge must be commutative");
        };
        assert_eq!(ab, ba);
        assert!(ab.pins.contains_key("01MB") && ab.pins.contains_key("02AA"));

        // Different spool_file_sha256 must refuse to synthesize a Frankenspool pin file even
        // when one branch updated the spool and the other added a pin against the old spool.
        let mut updated_ours = base.clone();
        updated_ours.spool_file_sha256 = "bbbb".to_string();
        assert!(matches!(
            merge_spool_pins_3way(
                Some(&base),
                Some(&updated_ours),
                Some(&theirs),
                Some("bbbb")
            ),
            MergeOutcome::Conflict { .. }
        ));
        // Only fast-forward across spool versions when the other side is completely unchanged.
        assert!(matches!(
            merge_spool_pins_3way(Some(&base), Some(&updated_ours), Some(&base), Some("bbbb")),
            MergeOutcome::Clean(ref pf) if pf.spool_file_sha256 == "bbbb"
        ));
        // Newly added pin file must also match expected `spools.toml` hash.
        assert!(matches!(
            merge_spool_pins_3way(None, Some(&ours), None, Some("bbbb")),
            MergeOutcome::Conflict { .. }
        ));
    }

    #[test]
    fn merge_evidence_3way_referee_provenance_tie_is_commutative() {
        let mk = |prov: Option<RefereeProvenance>| EvidenceFile {
            referee: Some(RefereeRecord {
                verdict: crate::model::RefereeVerdict::Pass,
                claim_hash: "m1".to_string(),
                reviewer: "claude".to_string(),
                driver: Some("claude".to_string()),
                model: Some("opus".to_string()),
                model_family: Some("anthropic".to_string()),
                effort: Some("high".to_string()),
                notes: "LGTM".to_string(),
                recorded_at: chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
                    .unwrap()
                    .with_timezone(&chrono::Utc),
                check_file_hashes: BTreeMap::new(),
                unanchored_quote: false,
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
                eval_runs: Vec::new(),
                provenance: prov,
            }),
            ..Default::default()
        };
        let base = EvidenceFile::default();
        let legacy = mk(None);
        let manual = mk(Some(RefereeProvenance::Manual));
        let cli = mk(Some(RefereeProvenance::IsolatedCli));
        let ctx = EvidenceMergeCtx::default();

        for (a, b) in [(&legacy, &manual), (&legacy, &cli), (&manual, &cli)] {
            let MergeOutcome::Clean(ab) = merge_evidence_3way(Some(&base), Some(a), Some(b), &ctx)
            else {
                panic!(
                    "same-hash PASS referee records with different provenance must merge cleanly"
                );
            };
            let MergeOutcome::Clean(ba) = merge_evidence_3way(Some(&base), Some(b), Some(a), &ctx)
            else {
                panic!("merge must succeed in reverse order");
            };
            assert_eq!(
                ab.referee.as_ref().unwrap().provenance,
                ba.referee.as_ref().unwrap().provenance,
                "referee provenance tie-break must be commutative"
            );
            assert_eq!(
                serde_json::to_value(&ab).unwrap(),
                serde_json::to_value(&ba).unwrap()
            );
        }
    }
}
