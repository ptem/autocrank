use crate::manuscript::{ManuscriptVerdict, ManuscriptVerifyReceipt};
use crate::model::{
    CardKind, CheckFailureEntry, CheckReceipt, EvidenceFile, ExcerptVerifyMethod,
    ExcerptVerifyReceipt, HumanSignoff, RefereeRecord, is_dead_end_cx_witness,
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
    fn walk(base: &Path, dir: &Path, hits: &mut Vec<String>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut paths: Vec<_> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        paths.sort();
        for p in paths {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if p.is_dir() {
                if name.starts_with('.')
                    || matches!(name, "blobs" | "cache" | "target" | "__pycache__" | "site")
                {
                    continue;
                }
                walk(base, &p, hits);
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
        "library/excerpts",
        "library/transcripts",
        ".evidence",
    ] {
        let p = root.join(dir);
        if p.is_dir() {
            walk(root, &p, &mut hits);
        }
    }
    let idx = root.join("library/index.toml");
    if idx.is_file()
        && let Ok(text) = fs::read_to_string(&idx)
        && has_conflict_markers(&text)
    {
        hits.push("library/index.toml".to_string());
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
    /// `.evidence/<t>/<card>.json` (`EvidenceFile`)
    CardEvidenceJson,
    /// `.evidence/_manuscripts/<t>/<slug>-<hash8>.json` (and legacy `.evidence/<t>/manuscript-<slug>.json`)
    ManuscriptReceiptJson,
    /// `.evidence/_excerpts/<source>/<slug>.json` (`ExcerptVerifyReceipt`)
    ExcerptReceiptJson,
}

pub fn classify_structured_path(rel_path: &str) -> Option<StructuredFileKind> {
    let p = rel_path.trim_start_matches("./");
    if p == "conventions.toml" {
        return Some(StructuredFileKind::ConventionsToml);
    }
    if p == "library/index.toml" {
        return Some(StructuredFileKind::SourcesToml);
    }
    if let Some(rest) = p.strip_prefix("threads/") {
        let parts: Vec<&str> = rest.split('/').collect();
        if parts.len() == 2 {
            match parts[1] {
                "conventions.toml" => return Some(StructuredFileKind::ConventionsToml),
                "sources.toml" => return Some(StructuredFileKind::SourcesToml),
                "routes.toml" => return Some(StructuredFileKind::RoutesToml),
                _ => {}
            }
        }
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
            && Path::new(parts[2])
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json"))
        {
            return Some(StructuredFileKind::ManuscriptReceiptJson);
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
    if kind == StructuredFileKind::ManuscriptReceiptJson {
        let p = rel_path.trim_start_matches("./");
        if let Some(rest) = p.strip_prefix(".evidence/") {
            let parts: Vec<&str> = rest.split('/').collect();
            if parts.len() == 2 {
                let stem = Path::new(parts[1])
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default();
                if root
                    .join("threads")
                    .join(parts[0])
                    .join("cards")
                    .join(format!("{stem}.md"))
                    .is_file()
                {
                    return Some(StructuredFileKind::CardEvidenceJson);
                }
            }
        }
    }
    Some(kind)
}

impl StructuredFileKind {
    pub fn toml_table_key(self) -> Option<&'static str> {
        match self {
            Self::ConventionsToml => Some("symbols"),
            Self::SourcesToml => Some("sources"),
            Self::RoutesToml => Some("routes"),
            Self::CardEvidenceJson | Self::ManuscriptReceiptJson | Self::ExcerptReceiptJson => None,
        }
    }
}

/// Key-level 3-way TOML merger for registry tables (`[symbols]`, `[sources]`, `[routes]`).
/// Disjoint key additions merge cleanly even when adjacent alphabetically; conflicting edits to
/// the exact same key return `MergeOutcome::Conflict` rather than silently overwriting.
pub fn merge_toml_table_3way(
    base: Option<&str>,
    ours: Option<&str>,
    theirs: Option<&str>,
    table_key: &str,
) -> Result<MergeOutcome<String>> {
    if ours.is_none() && theirs.is_none() {
        return Ok(MergeOutcome::Deleted);
    }
    if ours == base && theirs.is_none() {
        return Ok(MergeOutcome::Deleted);
    }
    if theirs == base && ours.is_none() {
        return Ok(MergeOutcome::Deleted);
    }

    let parse_tbl =
        |raw: Option<&str>, label: &str| -> Result<toml::map::Map<String, toml::Value>> {
            match raw {
                None => Ok(toml::map::Map::new()),
                Some(s) if s.trim().is_empty() => Ok(toml::map::Map::new()),
                Some(s) => {
                    let val: toml::Value =
                        toml::from_str(s).with_context(|| format!("parse {label} TOML"))?;
                    Ok(val.as_table().cloned().unwrap_or_default())
                }
            }
        };

    let b_root = parse_tbl(base, "base")?;
    let o_root = parse_tbl(ours, "ours")?;
    let t_root = parse_tbl(theirs, "theirs")?;

    let mut conflicts = Vec::new();
    let mut merged_root = toml::map::Map::new();

    // Merge non-registry top-level keys conservatively (3-way exact equality).
    let mut top_keys: BTreeSet<String> = BTreeSet::new();
    for m in [&b_root, &o_root, &t_root] {
        for k in m.keys() {
            if k != table_key {
                top_keys.insert(k.clone());
            }
        }
    }
    for k in top_keys {
        let bv = b_root.get(&k);
        let ov = o_root.get(&k);
        let tv = t_root.get(&k);
        if ov == tv {
            if let Some(v) = ov {
                merged_root.insert(k, v.clone());
            }
        } else if ov == bv {
            if let Some(v) = tv {
                merged_root.insert(k, v.clone());
            }
        } else if tv == bv {
            if let Some(v) = ov {
                merged_root.insert(k, v.clone());
            }
        } else {
            conflicts.push(format!("conflicting edits to top-level key `{k}`"));
        }
    }

    // Merge the keyed registry table entry-by-entry.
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
        let bv = b_sub.get(&k);
        let ov = o_sub.get(&k);
        let tv = t_sub.get(&k);
        if ov == tv {
            if let Some(v) = ov {
                merged_sub.insert(k, v.clone());
            }
        } else if ov == bv {
            if let Some(v) = tv {
                merged_sub.insert(k, v.clone());
            }
        } else if tv == bv {
            if let Some(v) = ov {
                merged_sub.insert(k, v.clone());
            }
        } else {
            conflicts.push(format!("conflicting edits to `[{table_key}.{k}]`"));
        }
    }

    if !conflicts.is_empty() {
        return Ok(MergeOutcome::Conflict { reasons: conflicts });
    }

    if !merged_sub.is_empty() || o_root.contains_key(table_key) || t_root.contains_key(table_key) {
        merged_root.insert(table_key.to_string(), toml::Value::Table(merged_sub));
    }

    let rendered = toml::to_string_pretty(&toml::Value::Table(merged_root))
        .context("serialize merged TOML")?;
    Ok(MergeOutcome::Clean(rendered))
}

fn referee_passes_eq(a: &EvidenceFile, b: &EvidenceFile) -> bool {
    a.all_referee_passes() == b.all_referee_passes()
}

fn cmp_referee_pass_tie(a: &RefereeRecord, b: &RefereeRecord) -> std::cmp::Ordering {
    a.claim_hash
        .cmp(&b.claim_hash)
        .then_with(|| a.verdict.severity().cmp(&b.verdict.severity()))
        .then_with(|| a.reviewer.cmp(&b.reviewer))
        .then_with(|| a.driver.cmp(&b.driver))
        .then_with(|| a.model.cmp(&b.model))
        .then_with(|| a.notes.cmp(&b.notes))
        .then_with(|| a.check_file_hashes.cmp(&b.check_file_hashes))
        .then_with(|| a.is_check_only_gap().cmp(&b.is_check_only_gap()))
}

fn cmp_check_tie(a: &CheckReceipt, b: &CheckReceipt) -> std::cmp::Ordering {
    a.ran_at
        .cmp(&b.ran_at)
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
    legacy_merkle_hash: Option<&str>,
) -> bool {
    current_merkle_hash == Some(hash) || legacy_merkle_hash == Some(hash)
}

fn pick_check_receipt(
    o: &CheckReceipt,
    t: &CheckReceipt,
    current_merkle_hash: Option<&str>,
    legacy_merkle_hash: Option<&str>,
    current_file_hash: Option<&str>,
) -> CheckReceipt {
    let is_current = |r: &CheckReceipt| -> bool {
        hash_matches_current(&r.claim_hash, current_merkle_hash, legacy_merkle_hash)
            && current_file_hash.is_some_and(|fh| r.file_hash == fh)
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
    // conservative merge: a failing check NEVER gets overwritten by a passing check.
    let same_rev = o.claim_hash == t.claim_hash || (oc && tc);
    if same_rev && o.file_hash == t.file_hash && o.passed != t.passed {
        return if !o.passed { o.clone() } else { t.clone() };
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
    current_merkle_hash: Option<&str>,
    legacy_merkle_hash: Option<&str>,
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

    let any_current = all
        .iter()
        .any(|p| hash_matches_current(&p.claim_hash, current_merkle_hash, legacy_merkle_hash));
    if any_current {
        all.retain(|p| {
            hash_matches_current(&p.claim_hash, current_merkle_hash, legacy_merkle_hash)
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
    // Apply the same commutative check-only GAP supersession rule as `record_referee_pass_with_context`:
    // drop a check-only GAP iff a strictly newer non-precheck pass on the same revision audited
    // different `check_file_hashes`. Mathematical proof GAPs, ABSTAINs, FAILs, and legacy untagged
    // GAPs always survive.
    let snapshot: Vec<RefereeRecord> = all.clone();
    all.retain(|p| {
        if !p.is_check_only_gap() {
            return true;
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

    let governing = deduped
        .iter()
        .max_by(|a, b| {
            a.verdict
                .severity()
                .cmp(&b.verdict.severity())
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
    legacy_merkle_hash: Option<&str>,
) -> HumanSignoff {
    let oc = hash_matches_current(&o.claim_hash, current_merkle_hash, legacy_merkle_hash);
    let tc = hash_matches_current(&t.claim_hash, current_merkle_hash, legacy_merkle_hash);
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
        .then_with(|| t.waived_referee_gap_hash.cmp(&o.waived_referee_gap_hash))
    {
        std::cmp::Ordering::Greater => t.clone(),
        _ => o.clone(),
    }
}

/// Hash-aware, epistemically conservative 3-way merger for `.evidence/<thread>/<card>.json`.
/// Must run AFTER card and check-script merges so `current_merkle_hash`, `legacy_merkle_hash`,
/// and `current_check_hashes` reflect the post-merge workspace state.
fn merge_extra_json_maps(
    base: &BTreeMap<String, serde_json::Value>,
    ours: &BTreeMap<String, serde_json::Value>,
    theirs: &BTreeMap<String, serde_json::Value>,
) -> std::result::Result<BTreeMap<String, serde_json::Value>, Vec<String>> {
    let mut keys: BTreeSet<&String> = BTreeSet::new();
    for m in [base, ours, theirs] {
        for k in m.keys() {
            keys.insert(k);
        }
    }
    let mut merged = BTreeMap::new();
    let mut conflicts = Vec::new();
    for k in keys {
        let bv = base.get(k);
        let ov = ours.get(k);
        let tv = theirs.get(k);
        if ov == tv {
            if let Some(v) = ov {
                merged.insert(k.clone(), v.clone());
            }
        } else if ov == bv {
            if let Some(v) = tv {
                merged.insert(k.clone(), v.clone());
            }
        } else if tv == bv {
            if let Some(v) = ov {
                merged.insert(k.clone(), v.clone());
            }
        } else {
            conflicts.push(format!("conflicting extra receipt field `{k}`"));
        }
    }
    if conflicts.is_empty() {
        Ok(merged)
    } else {
        Err(conflicts)
    }
}

pub fn merge_evidence_3way(
    base: Option<&EvidenceFile>,
    ours: Option<&EvidenceFile>,
    theirs: Option<&EvidenceFile>,
    current_merkle_hash: Option<&str>,
    legacy_merkle_hash: Option<&str>,
    current_check_hashes: &BTreeMap<String, String>,
    card_kind: Option<CardKind>,
) -> MergeOutcome<EvidenceFile> {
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
            && *extra == c.extra
    };
    if let (Some(o), None) = (ours, theirs) {
        if base.is_some_and(|bv| ev_eq(o, bv)) {
            return MergeOutcome::Deleted;
        }
        return MergeOutcome::Clean(o.clone());
    }
    if let (None, Some(t)) = (ours, theirs) {
        if base.is_some_and(|bv| ev_eq(t, bv)) {
            return MergeOutcome::Deleted;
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
        let bv = b.checks.get(*cid);
        let ov = o.checks.get(*cid);
        let tv = t.checks.get(*cid);
        if ov == tv {
            if let Some(r) = ov {
                merged_checks.insert((*cid).clone(), r.clone());
            }
        } else if ov == bv {
            if let Some(r) = tv {
                merged_checks.insert((*cid).clone(), r.clone());
            }
        } else if tv == bv {
            if let Some(r) = ov {
                merged_checks.insert((*cid).clone(), r.clone());
            }
        } else if let (Some(or), Some(tr)) = (ov, tv) {
            let cur_fh = current_check_hashes.get(*cid).map(String::as_str);
            merged_checks.insert(
                (*cid).clone(),
                pick_check_receipt(or, tr, current_merkle_hash, legacy_merkle_hash, cur_fh),
            );
        } else if let Some(r) = ov.or(tv) {
            merged_checks.insert((*cid).clone(), r.clone());
        }
    }

    // 2. Merge `referee` and `referee_passes` (preserving concurrent independent passes conservatively).
    let (merged_referee, merged_referee_passes) =
        if o.referee == t.referee && referee_passes_eq(o, t) {
            (o.referee.clone(), o.referee_passes.clone())
        } else if o.referee == b.referee && referee_passes_eq(o, b) {
            (t.referee.clone(), t.referee_passes.clone())
        } else if t.referee == b.referee && referee_passes_eq(t, b) {
            (o.referee.clone(), o.referee_passes.clone())
        } else {
            merge_referee_passes(o, t, current_merkle_hash, legacy_merkle_hash)
        };

    // 3. Merge `human_signoff`.
    let merged_signoff = if o.human_signoff == t.human_signoff {
        o.human_signoff.clone()
    } else if o.human_signoff == b.human_signoff {
        t.human_signoff.clone()
    } else if t.human_signoff == b.human_signoff {
        o.human_signoff.clone()
    } else if let (Some(oh), Some(th)) = (&o.human_signoff, &t.human_signoff) {
        Some(pick_human_signoff(
            oh,
            th,
            current_merkle_hash,
            legacy_merkle_hash,
        ))
    } else {
        o.human_signoff.clone().or_else(|| t.human_signoff.clone())
    };

    // 4. Merge `locked_statement_hash` — conflict if both sides changed it differently.
    let merged_lock = if o.locked_statement_hash == t.locked_statement_hash {
        o.locked_statement_hash.clone()
    } else if o.locked_statement_hash == b.locked_statement_hash {
        t.locked_statement_hash.clone()
    } else if t.locked_statement_hash == b.locked_statement_hash {
        o.locked_statement_hash.clone()
    } else {
        return MergeOutcome::Conflict {
            reasons: vec![format!(
                "conflicting statement lock changes (ours={:?}, theirs={:?})",
                o.locked_statement_hash, t.locked_statement_hash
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
    let is_cx_witness =
        |r: &CheckReceipt| card_kind.is_some_and(|k| is_dead_end_cx_witness(k, r.kind));
    let mut maybe_backfill = |r: &CheckReceipt| {
        if r.passed || is_cx_witness(r) {
            return;
        }
        if !merged_check_failure_history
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
        locked_statement_hash: merged_lock,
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
        return match ours.or(theirs) {
            Some(v) => MergeOutcome::Clean(v.clone()),
            None => MergeOutcome::Deleted,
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

/// Hash-aware 3-way merger for `.evidence/_excerpts/<source>/<slug>.json`.
pub fn merge_excerpt_receipt_3way(
    base: Option<&ExcerptVerifyReceipt>,
    ours: Option<&ExcerptVerifyReceipt>,
    theirs: Option<&ExcerptVerifyReceipt>,
    current_body_hash: Option<&str>,
) -> MergeOutcome<ExcerptVerifyReceipt> {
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
        return match ours.or(theirs) {
            Some(v) => MergeOutcome::Clean(v.clone()),
            None => MergeOutcome::Deleted,
        };
    };
    let empty_extra = BTreeMap::new();
    let b_extra = base.map(|x| &x.extra).unwrap_or(&empty_extra);
    let merged_extra = match merge_extra_json_maps(b_extra, &o.extra, &t.extra) {
        Ok(m) => m,
        Err(reasons) => return MergeOutcome::Conflict { reasons },
    };
    let oc = current_body_hash.is_some_and(|h| o.body_hash == h);
    let tc = current_body_hash.is_some_and(|h| t.body_hash == h);
    let method_rank = |m: ExcerptVerifyMethod| -> u8 {
        match m {
            ExcerptVerifyMethod::HumanVerified => 2,
            ExcerptVerifyMethod::OpenedTexExact => 1,
        }
    };
    let mut winner = if oc && !tc {
        o.clone()
    } else if tc && !oc {
        t.clone()
    } else if oc && tc && o.method != t.method {
        if o.method == ExcerptVerifyMethod::HumanVerified {
            o.clone()
        } else {
            t.clone()
        }
    } else if (
        t.verified_at,
        method_rank(t.method),
        &t.body_hash,
        &t.signed_by,
        &t.source_id,
        &t.excerpt_slug,
    ) > (
        o.verified_at,
        method_rank(o.method),
        &o.body_hash,
        &o.signed_by,
        &o.source_id,
        &o.excerpt_slug,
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
    use crate::model::CheckKind;
    use crate::model::{
        RefereeHistoryEntry, RefereeVerdict, StatementAction, StatementHistoryEntry,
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
        });

        let MergeOutcome::Clean(merged) = merge_evidence_3way(
            None,
            Some(&ours),
            Some(&theirs),
            Some("H1"),
            None,
            &cur_files,
            None,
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
            }),
            ..Default::default()
        };
        let MergeOutcome::Clean(merged_leg) = merge_evidence_3way(
            None,
            Some(&ours),
            Some(&legacy_fail),
            Some("H1"),
            Some("H1_LEGACY"),
            &cur_files,
            None,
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
                Some("H1"),
                None,
                &cur_files,
                None,
            ),
            MergeOutcome::Conflict { .. }
        ));
        // One side locking while other untouched succeeds cleanly.
        lock_a.locked_statement_hash = Some("S1".into());
        let MergeOutcome::Clean(locked) = merge_evidence_3way(
            Some(&EvidenceFile::default()),
            Some(&lock_a),
            Some(&EvidenceFile::default()),
            Some("H1"),
            None,
            &cur_files,
            None,
        ) else {
            panic!("expected single-side lock to merge cleanly");
        };
        assert_eq!(locked.locked_statement_hash.as_deref(), Some("S1"));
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
            git_sha: Some("sha1".into()),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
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
            git_sha: Some("sha2".into()),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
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
        let MergeOutcome::Clean(m_ot) = merge_evidence_3way(
            None,
            Some(&ours),
            Some(&theirs),
            Some("H2"),
            None,
            &cur_files,
            None,
        ) else {
            panic!("expected clean merge");
        };
        let MergeOutcome::Clean(m_to) = merge_evidence_3way(
            None,
            Some(&theirs),
            Some(&ours),
            Some("H2"),
            None,
            &cur_files,
            None,
        ) else {
            panic!("expected clean commutative merge");
        };
        assert_eq!(m_ot.referee_history.len(), 2);
        assert_eq!(m_ot.statement_history.len(), 2);
        assert_eq!(m_ot.referee_history, m_to.referee_history);
        assert_eq!(m_ot.statement_history, m_to.statement_history);

        // Modify/delete check: adding statement_history on ours vs deleting on theirs MUST NOT delete.
        let base = EvidenceFile::default();
        let MergeOutcome::Clean(kept) = merge_evidence_3way(
            Some(&base),
            Some(&ours),
            None,
            Some("H2"),
            None,
            &cur_files,
            None,
        ) else {
            panic!("expected modified history to survive remote deletion");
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

        let MergeOutcome::Clean(m_ot) = merge_evidence_3way(
            None,
            Some(&legacy_fail_side),
            Some(&fixed_pass_side),
            Some("H2"),
            None,
            &cur_files,
            Some(CardKind::Claim),
        ) else {
            panic!("expected clean merge");
        };
        let MergeOutcome::Clean(m_to) = merge_evidence_3way(
            None,
            Some(&fixed_pass_side),
            Some(&legacy_fail_side),
            Some("H2"),
            None,
            &cur_files,
            Some(CardKind::Claim),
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
            Some("H2"),
            None,
            &cur_files,
            Some(CardKind::DeadEnd),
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
            Some("H2"),
            None,
            &cur_files,
            Some(CardKind::Claim),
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
            Some("H2"),
            None,
            &cur_files,
            Some(CardKind::Claim),
        ) else {
            panic!("expected clean remote check delete merge");
        };
        assert!(!m_del_chk.checks.contains_key("cx"));
        assert_eq!(m_del_chk.check_failure_history.len(), 1);

        let base_empty = EvidenceFile::default();
        let MergeOutcome::Clean(m_keep_file) = merge_evidence_3way(
            Some(&base_empty),
            Some(&restamp_side),
            None,
            Some("H2"),
            None,
            &cur_files,
            Some(CardKind::Claim),
        ) else {
            panic!("expected added check_failure_history to survive remote file deletion");
        };
        assert_eq!(m_keep_file.check_failure_history.len(), 1);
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
            }),
            ..Default::default()
        };
        // Tied timestamp: deterministic commutative tie-break by signed_by.
        let hs_a = mk_hs(Some("Alice"), t0);
        let hs_b = mk_hs(Some("Bob"), t0);
        let MergeOutcome::Clean(m_ab) = merge_evidence_3way(
            None,
            Some(&hs_a),
            Some(&hs_b),
            Some("H1"),
            None,
            &cur_files,
            Some(CardKind::Claim),
        ) else {
            panic!("expected clean signoff merge");
        };
        let MergeOutcome::Clean(m_ba) = merge_evidence_3way(
            None,
            Some(&hs_b),
            Some(&hs_a),
            Some("H1"),
            None,
            &cur_files,
            Some(CardKind::Claim),
        ) else {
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
        let empty_chks: BTreeMap<String, String> = BTreeMap::new();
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
        let MergeOutcome::Clean(m_ab) = merge_evidence_3way(
            None,
            Some(&ours),
            Some(&theirs),
            Some("H1"),
            None,
            &empty_chks,
            None,
        ) else {
            panic!("expected clean merge");
        };
        let MergeOutcome::Clean(m_ba) = merge_evidence_3way(
            None,
            Some(&theirs),
            Some(&ours),
            Some("H1"),
            None,
            &empty_chks,
            None,
        ) else {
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
        let MergeOutcome::Clean(m_math_ab) = merge_evidence_3way(
            None,
            Some(&ours_math),
            Some(&theirs),
            Some("H1"),
            None,
            &empty_chks,
            None,
        ) else {
            panic!("expected clean math gap merge");
        };
        let MergeOutcome::Clean(m_math_ba) = merge_evidence_3way(
            None,
            Some(&theirs),
            Some(&ours_math),
            Some("H1"),
            None,
            &empty_chks,
            None,
        ) else {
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
        let MergeOutcome::Clean(m_abst) = merge_evidence_3way(
            None,
            Some(&ours_abst),
            Some(&theirs),
            Some("H1"),
            None,
            &empty_chks,
            None,
        ) else {
            panic!("expected clean abstain merge");
        };
        assert_eq!(
            m_abst.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Abstain
        );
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
        fs::write(root.join("flake.nix"), conflict).unwrap();
        fs::write(root.join("lean-toolchain"), conflict).unwrap();

        let hits = scan_workspace_conflict_markers(root);
        assert!(hits.contains(&"formal/Proof.lean".to_string()), "{hits:?}");
        assert!(
            hits.contains(&"threads/main/notes/refs.bib".to_string()),
            "{hits:?}"
        );
        assert!(hits.contains(&"lakefile.toml".to_string()), "{hits:?}");
        assert!(hits.contains(&"flake.nix".to_string()), "{hits:?}");
        assert!(hits.contains(&"lean-toolchain".to_string()), "{hits:?}");
        assert!(
            !hits.iter().any(|h| h.contains(".lake")),
            "hidden .lake files must not be scanned: {hits:?}"
        );
    }

    #[test]
    fn all_four_mergers_are_commutative_and_cover_extra_referee_and_toml_edges() {
        let t0 = chrono::DateTime::from_timestamp(1_700_000_000, 0).unwrap();
        let t1 = t0 + Duration::seconds(10);

        // 1. `merge_evidence_3way`: tied-timestamp check receipts (including duration_ms-only diff),
        //    tied-timestamp referee passes, all-stale referee passes, precheck supersession,
        //    dual-failure check_failure_history backfill, and `extra` 3-way merge + conflict.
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

        let mk_ref = |hash: &str, verdict: RefereeVerdict, reviewer: &str, ts| RefereeRecord {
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
        };

        let mut ev_o = EvidenceFile::default();
        ev_o.checks.insert("c1".into(), chk_a.clone());
        ev_o.checks.insert("c2".into(), chk_fail_a);
        ev_o.referee = Some(mk_ref("H_OLD_A", RefereeVerdict::Pass, "alpha", t0));
        ev_o.extra.insert("only_o".into(), serde_json::json!(1));
        ev_o.human_signoff = Some(HumanSignoff {
            claim_hash: "H1".into(),
            signed_at: t0,
            note: "note-a".into(),
            had_override_warnings: Vec::new(),
            waived_referee_gap_hash: None,
            signed_by: Some("alice".into()),
        });

        let mut ev_t = EvidenceFile::default();
        ev_t.checks.insert("c1".into(), chk_b.clone());
        ev_t.checks.insert("c2".into(), chk_fail_b);
        ev_t.referee = Some(mk_ref("H_OLD_B", RefereeVerdict::Gap, "beta", t0));
        ev_t.extra.insert("only_t".into(), serde_json::json!(2));
        ev_t.human_signoff = Some(HumanSignoff {
            claim_hash: "H1".into(),
            signed_at: t0,
            note: "note-b".into(),
            had_override_warnings: Vec::new(),
            waived_referee_gap_hash: None,
            signed_by: Some("bob".into()),
        });

        let check_hashes = BTreeMap::from([("c1".into(), "F1".into()), ("c2".into(), "F2".into())]);
        let ev_ab = merge_evidence_3way(
            None,
            Some(&ev_o),
            Some(&ev_t),
            Some("H1"),
            None,
            &check_hashes,
            Some(CardKind::Claim),
        );
        let ev_ba = merge_evidence_3way(
            None,
            Some(&ev_t),
            Some(&ev_o),
            Some("H1"),
            None,
            &check_hashes,
            Some(CardKind::Claim),
        );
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
            referee: Some(mk_ref(
                "H1",
                RefereeVerdict::Gap,
                crate::model::PRECHECK_REVIEWER_ID,
                t1,
            )),
            ..Default::default()
        };
        let real_ev = EvidenceFile {
            referee: Some(mk_ref("H1", RefereeVerdict::Pass, "claude-ref", t0)),
            ..Default::default()
        };
        let MergeOutcome::Clean(sup_ab) = merge_evidence_3way(
            None,
            Some(&pre_ev),
            Some(&real_ev),
            Some("H1"),
            None,
            &BTreeMap::new(),
            Some(CardKind::Claim),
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
            merge_evidence_3way(
                None,
                Some(&cx_o),
                Some(&cx_t),
                None,
                None,
                &BTreeMap::new(),
                None
            ),
            MergeOutcome::Conflict { .. }
        ));

        // 2. `merge_manuscript_3way`: `extra` forward-compat merge + conflict + tied-timestamp commutativity.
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

        // 3. `merge_excerpt_receipt_3way`: HumanVerified beats OpenedTexExact + tied stale commutativity + extra conflict.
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

        // 4. `merge_toml_table_3way`: commutativity + clean delete + modify/delete conflict + top-level conflict.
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
}
