use super::model::{
    CardRenderMode, CardSyncState, ManuscriptEngine, PaperItem, validate_manuscript_slug,
};
use super::sync::ManuscriptInspection;
use crate::merkle::{WorkspaceEvaluation, parse_card_ref, sha256_bytes};
use crate::model::CardKind;
use crate::referee::FidelityVerdict;
use crate::workspace::Workspace;
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

pub const SLOT_RECEIPTS_SCHEMA_VERSION: u32 = 1;
pub const MAX_SLOT_AUDIT_HISTORY: usize = 20;

fn default_slot_receipts_schema() -> u32 {
    SLOT_RECEIPTS_SCHEMA_VERSION
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SlotFidelityVerdict {
    Equivalent,
    Stronger,
    Weakened,
    Different,
    Abstain,
}

impl SlotFidelityVerdict {
    pub fn parse(raw: &str) -> Option<Self> {
        FidelityVerdict::parse(raw).map(Self::from)
    }

    pub fn as_upper(self) -> &'static str {
        match self {
            Self::Equivalent => "EQUIVALENT",
            Self::Stronger => "STRONGER",
            Self::Weakened => "WEAKENED",
            Self::Different => "DIFFERENT",
            Self::Abstain => "ABSTAIN",
        }
    }

    pub fn is_blocking(self) -> bool {
        matches!(self, Self::Stronger | Self::Weakened | Self::Different)
    }

    /// Epistemically conservative severity ordering for 3-way merge tie-breaking.
    pub fn severity(self) -> u8 {
        match self {
            Self::Different => 5,
            Self::Weakened => 4,
            Self::Stronger => 3,
            Self::Abstain => 2,
            Self::Equivalent => 1,
        }
    }

    pub fn ui_tone(self) -> &'static str {
        match self {
            Self::Equivalent => "ok",
            Self::Abstain => "warn",
            Self::Stronger | Self::Weakened | Self::Different => "err",
        }
    }

    pub fn modal_tone(self) -> &'static str {
        match self {
            Self::Equivalent => "success",
            Self::Abstain => "warning",
            Self::Stronger | Self::Weakened | Self::Different => "error",
        }
    }
}

impl From<FidelityVerdict> for SlotFidelityVerdict {
    fn from(v: FidelityVerdict) -> Self {
        match v {
            FidelityVerdict::Equivalent => Self::Equivalent,
            FidelityVerdict::Stronger => Self::Stronger,
            FidelityVerdict::Weakened => Self::Weakened,
            FidelityVerdict::Different => Self::Different,
            FidelityVerdict::Abstain => Self::Abstain,
        }
    }
}

impl fmt::Display for SlotFidelityVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_upper())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum SlotProofVerdict {
    Pass,
    Gap,
    Fail,
    Abstain,
}

impl SlotProofVerdict {
    pub fn parse(raw: &str) -> Option<Self> {
        let tok = crate::referee::parse_single_verdict_token(raw)?;
        match tok.as_str() {
            "PASS" => Some(Self::Pass),
            "GAP" | "NEEDS_REVISION" | "NEEDS-REVISION" => Some(Self::Gap),
            "FAIL" | "WRONG" => Some(Self::Fail),
            "ABSTAIN" | "UNVERIFIABLE" | "ABSTAINED" => Some(Self::Abstain),
            _ => None,
        }
    }

    pub fn as_upper(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Gap => "GAP",
            Self::Fail => "FAIL",
            Self::Abstain => "ABSTAIN",
        }
    }

    pub fn is_blocking(self) -> bool {
        matches!(self, Self::Gap | Self::Fail)
    }

    /// Epistemically conservative severity ordering for 3-way merge tie-breaking.
    pub fn severity(self) -> u8 {
        match self {
            Self::Fail => 4,
            Self::Gap => 3,
            Self::Abstain => 2,
            Self::Pass => 1,
        }
    }

    pub fn ui_tone(self) -> &'static str {
        match self {
            Self::Pass => "ok",
            Self::Abstain => "warn",
            Self::Gap | Self::Fail => "err",
        }
    }

    pub fn modal_tone(self) -> &'static str {
        match self {
            Self::Pass => "success",
            Self::Gap | Self::Abstain => "warning",
            Self::Fail => "error",
        }
    }
}

impl fmt::Display for SlotProofVerdict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_upper())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotFidelityRecord {
    pub card_merkle_hash: String,
    pub slot_stmt_sha12: String,
    pub preceding_defs_sha12: String,
    pub verdict: SlotFidelityVerdict,
    pub summary: String,
    #[serde(default)]
    pub notes: String,
    pub driver: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub recorded_at: DateTime<Utc>,
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl SlotFidelityRecord {
    pub fn matches_fingerprints(&self, fp: &SlotAuditFingerprints) -> bool {
        !fp.card_merkle_hash.is_empty()
            && fp.card_matches_hash(&self.card_merkle_hash)
            && self.slot_stmt_sha12 == fp.slot_stmt_sha12
            && self.preceding_defs_sha12 == fp.preceding_defs_sha12
    }

    pub fn meta_summary(&self) -> String {
        format_record_meta(&self.driver, self.model.as_deref(), self.effort.as_deref())
    }

    pub fn short_hash_tag(&self) -> String {
        format!(
            "stmt:{}",
            &self.slot_stmt_sha12[..8.min(self.slot_stmt_sha12.len())]
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotProofAuditRecord {
    pub card_merkle_hash: String,
    #[serde(default)]
    pub backing_merkle_hashes: BTreeMap<String, String>,
    pub slot_stmt_sha12: String,
    pub slot_proof_sha12: String,
    pub preceding_defs_sha12: String,
    pub verdict: SlotProofVerdict,
    pub summary: String,
    #[serde(default)]
    pub notes: String,
    pub driver: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub recorded_at: DateTime<Utc>,
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl SlotProofAuditRecord {
    pub fn matches_fingerprints(&self, fp: &SlotAuditFingerprints) -> bool {
        !fp.card_merkle_hash.is_empty()
            && fp.card_matches_hash(&self.card_merkle_hash)
            && fp.backings_match_hashes(&self.backing_merkle_hashes)
            && self.slot_stmt_sha12 == fp.slot_stmt_sha12
            && self.slot_proof_sha12 == fp.slot_proof_sha12
            && self.preceding_defs_sha12 == fp.preceding_defs_sha12
    }

    pub fn meta_summary(&self) -> String {
        format_record_meta(&self.driver, self.model.as_deref(), self.effort.as_deref())
    }

    pub fn short_hash_tag(&self) -> String {
        format!(
            "proof:{}",
            &self.slot_proof_sha12[..8.min(self.slot_proof_sha12.len())]
        )
    }
}

fn format_record_meta(driver: &str, model: Option<&str>, effort: Option<&str>) -> String {
    let mut parts = vec![driver.to_string()];
    if let Some(m) = model.filter(|s| !s.trim().is_empty()) {
        parts.push(m.trim().to_string());
    }
    if let Some(e) = effort.filter(|s| !s.trim().is_empty()) {
        parts.push(format!("effort={}", e.trim()));
    }
    parts.join(" · ")
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlotAuditEvidence {
    pub card_ref: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement_fidelity: Option<SlotFidelityRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub statement_history: Vec<SlotFidelityRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof_audit: Option<SlotProofAuditRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proof_history: Vec<SlotProofAuditRecord>,
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl SlotAuditEvidence {
    pub fn record_fidelity(&mut self, rec: SlotFidelityRecord) {
        let keep_existing = self.statement_fidelity.as_ref().is_some_and(|prev| {
            prev.card_merkle_hash == rec.card_merkle_hash
                && prev.slot_stmt_sha12 == rec.slot_stmt_sha12
                && prev.preceding_defs_sha12 == rec.preceding_defs_sha12
                && prev.verdict.severity() > rec.verdict.severity()
        });
        if keep_existing {
            if !self.statement_history.iter().any(|h| h == &rec) {
                self.statement_history.push(rec);
            }
        } else if let Some(prev) = self.statement_fidelity.replace(rec)
            && !self.statement_history.iter().any(|h| h == &prev)
        {
            self.statement_history.push(prev);
        }
        if self.statement_history.len() > MAX_SLOT_AUDIT_HISTORY {
            let drain_n = self.statement_history.len() - MAX_SLOT_AUDIT_HISTORY;
            self.statement_history.drain(..drain_n);
        }
    }

    pub fn record_proof(&mut self, rec: SlotProofAuditRecord) {
        let keep_existing = self.proof_audit.as_ref().is_some_and(|prev| {
            prev.card_merkle_hash == rec.card_merkle_hash
                && prev.backing_merkle_hashes == rec.backing_merkle_hashes
                && prev.slot_stmt_sha12 == rec.slot_stmt_sha12
                && prev.slot_proof_sha12 == rec.slot_proof_sha12
                && prev.preceding_defs_sha12 == rec.preceding_defs_sha12
                && prev.verdict.severity() > rec.verdict.severity()
        });
        if keep_existing {
            if !self.proof_history.iter().any(|h| h == &rec) {
                self.proof_history.push(rec);
            }
        } else if let Some(prev) = self.proof_audit.replace(rec)
            && !self.proof_history.iter().any(|h| h == &prev)
        {
            self.proof_history.push(prev);
        }
        if self.proof_history.len() > MAX_SLOT_AUDIT_HISTORY {
            let drain_n = self.proof_history.len() - MAX_SLOT_AUDIT_HISTORY;
            self.proof_history.drain(..drain_n);
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ManuscriptSlotReceiptsFile {
    pub schema_version: u32,
    pub manuscript_slug: String,
    pub slots: BTreeMap<String, SlotAuditEvidence>,
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl<'de> Deserialize<'de> for ManuscriptSlotReceiptsFile {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct RawSlotReceiptsFile {
            #[serde(default = "default_slot_receipts_schema")]
            schema_version: u32,
            #[serde(default)]
            manuscript_slug: String,
            #[serde(default)]
            slots: BTreeMap<String, SlotAuditEvidence>,
            #[serde(flatten, default)]
            extra: BTreeMap<String, serde_json::Value>,
        }

        let map = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
        let orig_len = map.len();
        let raw: RawSlotReceiptsFile = serde_json::from_value(serde_json::Value::Object(map))
            .map_err(serde::de::Error::custom)?;
        if orig_len > 0 && raw.extra.len() == orig_len {
            return Err(serde::de::Error::custom(
                "unrecognized ManuscriptSlotReceiptsFile JSON object (no known slot receipt fields present)",
            ));
        }
        Ok(ManuscriptSlotReceiptsFile {
            schema_version: raw.schema_version,
            manuscript_slug: raw.manuscript_slug,
            slots: raw.slots,
            extra: raw.extra,
        })
    }
}

impl ManuscriptSlotReceiptsFile {
    pub fn new(slug: &str) -> Self {
        Self {
            schema_version: SLOT_RECEIPTS_SCHEMA_VERSION,
            manuscript_slug: slug.to_string(),
            slots: BTreeMap::new(),
            extra: BTreeMap::new(),
        }
    }
}

pub fn slot_receipts_path(root: &Path, slug: &str) -> Result<PathBuf> {
    validate_manuscript_slug(slug)?;
    Ok(root
        .join(".evidence")
        .join("_manuscripts")
        .join("_slots")
        .join(format!("{slug}.json")))
}

#[cfg(test)]
pub fn load_manuscript_slot_receipts(root: &Path, slug: &str) -> ManuscriptSlotReceiptsFile {
    let Ok(path) = slot_receipts_path(root, slug) else {
        return ManuscriptSlotReceiptsFile::new(slug);
    };
    let Ok(raw) = fs::read_to_string(&path) else {
        return ManuscriptSlotReceiptsFile::new(slug);
    };
    serde_json::from_str::<ManuscriptSlotReceiptsFile>(&raw)
        .unwrap_or_else(|_| ManuscriptSlotReceiptsFile::new(slug))
}

pub fn load_manuscript_slot_receipts_strict(
    root: &Path,
    slug: &str,
) -> Result<ManuscriptSlotReceiptsFile> {
    validate_manuscript_slug(slug)?;
    let dir = crate::fsutil::verify_anchored_dir_chain(root, ".evidence/_manuscripts/_slots")?;
    let path = dir.join(format!("{slug}.json"));
    match fs::symlink_metadata(&path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ManuscriptSlotReceiptsFile::new(slug));
        }
        Err(e) => {
            return Err(e)
                .with_context(|| format!("failed stating slot audit receipts {}", path.display()));
        }
        Ok(md) if md.file_type().is_symlink() || !md.is_file() => {
            bail!(
                "refusing symlink or non-regular slot audit receipts {}",
                path.display()
            );
        }
        Ok(_) => {}
    }
    let bytes = crate::fsutil::read_regular_file_bounded(
        &path,
        crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
    )
    .with_context(|| format!("failed reading slot audit receipts {}", path.display()))?;
    let raw = String::from_utf8(bytes)
        .with_context(|| format!("failed decoding slot audit receipts {}", path.display()))?;
    serde_json::from_str::<ManuscriptSlotReceiptsFile>(&raw)
        .with_context(|| format!("failed parsing slot audit receipts {}", path.display()))
}

pub fn save_manuscript_slot_receipts(
    root: &Path,
    slug: &str,
    file: &ManuscriptSlotReceiptsFile,
) -> Result<PathBuf> {
    validate_manuscript_slug(slug)?;
    let dir = crate::fsutil::verify_anchored_dir_chain(root, ".evidence/_manuscripts/_slots")?;
    let path = dir.join(format!("{slug}.json"));
    if fs::symlink_metadata(&path).is_ok_and(|md| md.file_type().is_symlink() || !md.is_file()) {
        bail!(
            "refusing symlink or non-regular slot audit receipts {}",
            path.display()
        );
    }
    let data = serde_json::to_string_pretty(file)? + "\n";
    crate::workspace::atomic_write_bytes(&path, data.as_bytes())?;
    Ok(path)
}

#[derive(Debug, Clone)]
pub struct SlotAuditFingerprints {
    pub card_ref: String,
    pub card_merkle_hash: String,
    pub card_legacy_hashes: Vec<String>,
    pub backing_merkle_hashes: BTreeMap<String, String>,
    pub backing_legacy_hashes: BTreeMap<String, Vec<String>>,
    pub slot_stmt_sha12: String,
    pub slot_proof_sha12: String,
    pub preceding_defs_sha12: String,
    /// Statement text corresponding to `slot_stmt_sha12` (uses paired statement slot for `Proof` mode).
    pub paired_statement_text: String,
    /// Preamble macro definitions included in `preceding_defs_sha12`.
    pub preamble_macros: Vec<String>,
    /// Preceding `setup = true` prose blocks and placed `DEF` slots hashed into `preceding_defs_sha12`.
    pub preceding_setup_blocks: Vec<(String, String)>,
    /// All preceding placed statement-bearing slots (`(slot_id, heading_label, statement_tex)`).
    pub preceding_placed_statements: Vec<(String, String, String)>,
    /// Whether the paired statement slot for a `Proof`-only slot is locally modified.
    pub paired_statement_modified: bool,
}

impl SlotAuditFingerprints {
    pub fn card_matches_hash(&self, hash: &str) -> bool {
        hash == self.card_merkle_hash || self.card_legacy_hashes.iter().any(|lh| lh == hash)
    }

    pub fn backings_match_hashes(&self, rec_backings: &BTreeMap<String, String>) -> bool {
        if rec_backings.len() != self.backing_merkle_hashes.len() {
            return false;
        }
        self.backing_merkle_hashes.iter().all(|(k, cur_h)| {
            let Some(rec_h) = rec_backings.get(k) else {
                return false;
            };
            rec_h == cur_h
                || self
                    .backing_legacy_hashes
                    .get(k)
                    .is_some_and(|lhs| lhs.iter().any(|lh| lh == rec_h))
        })
    }
}

/// Upgrade legacy Merkle hashes stored in `.evidence/_manuscripts/_slots/*.json` onto current
/// canonical `merkle_hash` values when they cryptographically match `eval`'s legacy hashes.
pub fn restamp_legacy_slot_receipts(ws: &Workspace, eval: &WorkspaceEvaluation) -> Result<usize> {
    let slots_dir = ws
        .root
        .join(".evidence")
        .join("_manuscripts")
        .join("_slots");
    if !fs::symlink_metadata(&slots_dir).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
        return Ok(0);
    }
    let mut updated_slots = 0usize;
    let mut entries: Vec<_> = fs::read_dir(&slots_dir)?.filter_map(|e| e.ok()).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        if entry.file_type().is_ok_and(|ft| ft.is_symlink()) {
            continue;
        }
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(slug) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let _ev_lock =
            crate::fsutil::acquire_domain_lock(&ws.root, crate::fsutil::LockDomain::Evidence)?;
        let Ok(mut file) = load_manuscript_slot_receipts_strict(&ws.root, slug) else {
            continue;
        };
        let mut file_changed = false;
        for slot_ev in file.slots.values_mut() {
            let (th, cid) = parse_card_ref("", &slot_ev.card_ref);
            let mut slot_changed = false;
            if let Some(st) = eval.card(th, cid) {
                let legacies = st.all_legacy_hashes();
                if let Some(ref mut fid) = slot_ev.statement_fidelity
                    && legacies.contains(&fid.card_merkle_hash.as_str())
                {
                    fid.card_merkle_hash = st.merkle_hash.clone();
                    slot_changed = true;
                }
                if let Some(ref mut prf) = slot_ev.proof_audit
                    && legacies.contains(&prf.card_merkle_hash.as_str())
                {
                    prf.card_merkle_hash = st.merkle_hash.clone();
                    slot_changed = true;
                }
            }
            if let Some(ref mut prf) = slot_ev.proof_audit {
                for (bref, bh) in &mut prf.backing_merkle_hashes {
                    let (bt, bc) = parse_card_ref("", bref);
                    if let Some(bst) = eval.card(bt, bc)
                        && bst.all_legacy_hashes().contains(&bh.as_str())
                    {
                        *bh = bst.merkle_hash.clone();
                        slot_changed = true;
                    }
                }
            }
            if slot_changed {
                updated_slots += 1;
                file_changed = true;
            }
        }
        if file_changed {
            save_manuscript_slot_receipts(&ws.root, slug, &file)?;
        }
    }
    Ok(updated_slots)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotFidelityState {
    NotNeeded,
    Unchecked,
    Stale(SlotFidelityVerdict),
    Current(SlotFidelityVerdict),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotProofState {
    NotNeeded,
    Unchecked,
    Stale(SlotProofVerdict),
    Current(SlotProofVerdict),
}

#[derive(Debug, Clone)]
pub struct SlotAuditEval {
    pub statement_needs_audit: bool,
    pub proof_needs_audit: bool,
    pub statement_state: SlotFidelityState,
    pub proof_state: SlotProofState,
    pub statement_record: Option<SlotFidelityRecord>,
    pub proof_record: Option<SlotProofAuditRecord>,
}

fn normalize_text(s: &str) -> String {
    s.replace("\r\n", "\n").trim().to_string()
}

fn sha12_str(s: &str) -> String {
    sha256_bytes(s.as_bytes())[..12].to_string()
}

fn starts_preamble_macro_decl(trimmed: &str, engine: ManuscriptEngine) -> bool {
    match engine {
        ManuscriptEngine::Tex => {
            const PREFIXES: &[&str] = &[
                "\\newcommand",
                "\\renewcommand",
                "\\providecommand",
                "\\NewDocumentCommand",
                "\\RenewDocumentCommand",
                "\\ProvideDocumentCommand",
                "\\DeclareDocumentCommand",
                "\\DeclareRobustCommand",
                "\\DeclareMathOperator",
                "\\DeclarePairedDelimiter",
                "\\DeclarePairedDelimiterX",
                "\\def",
                "\\gdef",
                "\\edef",
                "\\xdef",
                "\\let",
                "\\input",
                "\\include",
            ];
            PREFIXES.iter().any(|p| {
                trimmed.strip_prefix(p).is_some_and(|rest| {
                    rest.is_empty()
                        || !rest
                            .as_bytes()
                            .first()
                            .is_some_and(|b| b.is_ascii_alphabetic())
                })
            })
        }
        ManuscriptEngine::Typst => {
            trimmed.starts_with("#let ")
                || trimmed.starts_with("#import ")
                || trimmed.starts_with("#include ")
        }
    }
}

fn preamble_delim_delta(line: &str, engine: ManuscriptEngine) -> i32 {
    let bytes = line.as_bytes();
    let mut delta = 0i32;
    let mut i = 0usize;
    while i < bytes.len() {
        if engine == ManuscriptEngine::Tex && bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        match bytes[i] {
            b'{' | b'(' | b'[' => delta += 1,
            b'}' | b')' | b']' => delta -= 1,
            _ => {}
        }
        i += 1;
    }
    delta
}

fn extract_multiline_macro_decls(
    raw: &str,
    engine: ManuscriptEngine,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<String>,
) {
    let cleaned = match engine {
        ManuscriptEngine::Tex => raw
            .replace("\r\n", "\n")
            .lines()
            .map(crate::tex_scan::strip_tex_comment_line)
            .collect::<Vec<_>>()
            .join("\n"),
        ManuscriptEngine::Typst => {
            crate::tex_scan::mask_typst_comments_only(&raw.replace("\r\n", "\n"))
        }
    };
    let mut active = String::new();
    let mut balance = 0i32;
    let mut flush = |buf: &mut String| {
        let canon = buf.split_whitespace().collect::<Vec<_>>().join(" ");
        if !canon.is_empty() && seen.insert(canon.clone()) {
            out.push(canon);
        }
        buf.clear();
    };
    for raw_line in cleaned.lines() {
        let t = raw_line.trim();
        if !active.is_empty() {
            if !t.is_empty() {
                active.push(' ');
                active.push_str(t);
                balance += preamble_delim_delta(t, engine);
            }
            if balance <= 0 {
                flush(&mut active);
                balance = 0;
            }
            continue;
        }
        if starts_preamble_macro_decl(t, engine) {
            active.push_str(t);
            balance = preamble_delim_delta(t, engine);
            if balance <= 0 {
                flush(&mut active);
                balance = 0;
            }
        }
    }
    if !active.is_empty() {
        flush(&mut active);
    }
}

/// Extract mathematical macro declarations from the manuscript preamble (including custom preamble
/// lines, multi-line definitions, xparse/\let/\def/\input, and Typst #let/#import, with comments
/// stripped) so semantic macro edits invalidate `preceding_defs_sha12` while comment edits do not.
pub fn extract_preamble_macro_lines(
    preamble: Option<&str>,
    engine: ManuscriptEngine,
    insp: &ManuscriptInspection,
) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();

    if let Some(pre) = preamble {
        extract_multiline_macro_decls(pre, engine, &mut seen, &mut lines);
    }
    if !insp.parsed.custom_preamble.is_empty() {
        let custom = insp.parsed.custom_preamble.join("\n");
        extract_multiline_macro_decls(&custom, engine, &mut seen, &mut lines);
    }

    match engine {
        ManuscriptEngine::Tex => {
            for (cmd, expansion) in &insp.macros.macros {
                let canonical = format!("{cmd} := {}", expansion.trim());
                if seen.insert(canonical.clone()) {
                    lines.push(canonical);
                }
            }
        }
        ManuscriptEngine::Typst => {
            for (name, expansion) in &insp.macros.typst_macros {
                let canonical = format!("#let {name} = {}", expansion.trim());
                if seen.insert(canonical.clone()) {
                    lines.push(canonical);
                }
            }
        }
    }
    lines
}

fn init_preceding_defs_hasher(preamble_macros: &[String]) -> Sha256 {
    let mut hasher = Sha256::new();
    hasher.update(b"preceding-defs-v1\n");
    for m in preamble_macros {
        hasher.update(b"M:");
        hasher.update(m.as_bytes());
        hasher.update(b"\n");
    }
    hasher
}

fn update_preceding_defs_hasher(hasher: &mut Sha256, label: &str, text: &str) {
    hasher.update(b"S:");
    hasher.update(label.as_bytes());
    hasher.update(b"\n");
    hasher.update(text.as_bytes());
    hasher.update(b"\n---\n");
}

fn finalize_sha12(hasher: &Sha256) -> String {
    let digest = hasher.clone().finalize();
    format!(
        "{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        digest[0], digest[1], digest[2], digest[3], digest[4], digest[5]
    )
}

/// Compute live content fingerprints for every placed card slot in $O(N)$ time (prompt-context
/// vectors are omitted for bulk evaluation; use `compute_slot_audit_fingerprints` for a single
/// slot's full prompt context).
pub fn compute_all_slot_fingerprints(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    insp: &ManuscriptInspection,
) -> BTreeMap<String, SlotAuditFingerprints> {
    compute_slot_fingerprints_inner(ws, ws_eval, insp, None)
}

/// First pass: find the canonical paired statement slot for each placed `card_ref` (preferring
/// Statement/Full over Sketch/Appendix in document order) so `Proof`-only slots hash the exact
/// statement proved in the manuscript.
fn collect_paired_statements(insp: &ManuscriptInspection) -> BTreeMap<String, (u8, String, bool)> {
    let mut paired_stmt_by_card: BTreeMap<String, (u8, String, bool)> = BTreeMap::new();
    let mut record_paired = |it: &PaperItem| {
        let PaperItem::Card {
            card, mode, slot, ..
        } = it
        else {
            return;
        };
        let rank = match mode {
            CardRenderMode::Statement | CardRenderMode::Full => 2,
            CardRenderMode::Sketch | CardRenderMode::Appendix => 1,
            CardRenderMode::Proof => return,
        };
        let slot_id = PaperItem::card_slot_id(card, *mode, slot.as_deref());
        let Some(si) = insp.slots.get(&slot_id) else {
            return;
        };
        let norm_cur = normalize_text(&si.current_statement_tex);
        let modified = matches!(
            si.state,
            CardSyncState::LocalOverride | CardSyncState::LocalConflict
        ) && (si.raw_wrapper_fallback
            || norm_cur != normalize_text(&si.fresh_statement_tex));
        let replace = paired_stmt_by_card
            .get(card)
            .is_none_or(|(prev_rank, _, _)| rank > *prev_rank);
        if replace {
            paired_stmt_by_card.insert(card.clone(), (rank, norm_cur, modified));
        }
    };
    for sec in &insp.manifest.sections {
        for it in &sec.items {
            record_paired(it);
        }
        for sub in &sec.subsections {
            for it in &sub.items {
                record_paired(it);
            }
        }
    }
    paired_stmt_by_card
}

struct FingerprintWalker<'a> {
    ws: &'a Workspace,
    ws_eval: &'a WorkspaceEvaluation,
    insp: &'a ManuscriptInspection,
    target_slot: Option<&'a str>,
    preamble_macros: Vec<String>,
    backing_map: BTreeMap<String, Vec<String>>,
    paired_stmt_by_card: BTreeMap<String, (u8, String, bool)>,
    defs_hasher: Sha256,
    setup_blocks: Vec<(String, String)>,
    placed_statements: Vec<(String, String, String)>,
    out: BTreeMap<String, SlotAuditFingerprints>,
}

impl<'a> FingerprintWalker<'a> {
    fn collect_context(&self) -> bool {
        self.target_slot.is_some()
    }

    fn resolve_paired_statement(
        &self,
        card: &str,
        mode: CardRenderMode,
        want_emit: bool,
        card_doc: Option<&crate::model::ClaimDoc>,
        slot_insp: Option<&super::model::CardSlotInspection>,
    ) -> (String, bool) {
        match mode {
            CardRenderMode::Proof => {
                if !want_emit {
                    return (String::new(), false);
                }
                if let Some((_, txt, modified)) = self.paired_stmt_by_card.get(card) {
                    (txt.clone(), *modified)
                } else {
                    let fallback = card_doc
                        .map(|d| normalize_text(&d.statement_section))
                        .unwrap_or_default();
                    (fallback, false)
                }
            }
            _ => {
                let cur = slot_insp
                    .map(|s| normalize_text(&s.current_statement_tex))
                    .unwrap_or_default();
                (cur, false)
            }
        }
    }

    fn emit_card_fingerprint(
        &mut self,
        card: &str,
        slot_id: &str,
        slot_insp: Option<&super::model::CardSlotInspection>,
        paired_statement_text: &str,
        paired_statement_modified: bool,
    ) {
        let (th, cid) = parse_card_ref("", card);
        let preceding_defs_sha12 = finalize_sha12(&self.defs_hasher);
        let card_st = self.ws_eval.card(th, cid);
        let card_merkle_hash = card_st.map(|s| s.merkle_hash.clone()).unwrap_or_default();
        let card_legacy_hashes: Vec<String> = card_st
            .map(|s| {
                s.all_legacy_hashes()
                    .into_iter()
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();

        let mut backing_merkle_hashes = BTreeMap::new();
        let mut backing_legacy_hashes = BTreeMap::new();
        if let Some(backings) = self.backing_map.get(card) {
            for b in backings {
                let (bt, bc) = parse_card_ref("", b);
                let bst = self.ws_eval.card(bt, bc);
                let bh = bst.map(|s| s.merkle_hash.clone()).unwrap_or_default();
                let b_legacies: Vec<String> = bst
                    .map(|s| {
                        s.all_legacy_hashes()
                            .into_iter()
                            .map(str::to_string)
                            .collect()
                    })
                    .unwrap_or_default();
                backing_merkle_hashes.insert(b.clone(), bh);
                if !b_legacies.is_empty() {
                    backing_legacy_hashes.insert(b.clone(), b_legacies);
                }
            }
        }

        let current_proof_norm = slot_insp
            .map(|s| normalize_text(&s.current_proof_tex))
            .unwrap_or_default();

        let (fp_macros, fp_setup, fp_placed) = if self.collect_context() {
            (
                self.preamble_macros.clone(),
                std::mem::take(&mut self.setup_blocks),
                std::mem::take(&mut self.placed_statements),
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };

        let fp = SlotAuditFingerprints {
            card_ref: card.to_string(),
            card_merkle_hash,
            card_legacy_hashes,
            backing_merkle_hashes,
            backing_legacy_hashes,
            slot_stmt_sha12: sha12_str(paired_statement_text),
            slot_proof_sha12: sha12_str(&current_proof_norm),
            preceding_defs_sha12,
            paired_statement_text: if self.collect_context() {
                paired_statement_text.to_string()
            } else {
                String::new()
            },
            preamble_macros: fp_macros,
            preceding_setup_blocks: fp_setup,
            preceding_placed_statements: fp_placed,
            paired_statement_modified,
        };
        self.out.insert(slot_id.to_string(), fp);
    }

    fn visit_item(&mut self, item: &PaperItem) -> bool {
        match item {
            PaperItem::Prose { prose, setup, .. } => {
                if *setup {
                    let text = self
                        .insp
                        .parsed
                        .prose_blocks
                        .get(prose)
                        .map(|b| normalize_text(&b.text))
                        .unwrap_or_default();
                    if !text.is_empty() {
                        let label = format!("prose:{prose}");
                        update_preceding_defs_hasher(&mut self.defs_hasher, &label, &text);
                        if self.collect_context() {
                            self.setup_blocks.push((label, text));
                        }
                    }
                }
                false
            }
            PaperItem::Card {
                card, mode, slot, ..
            } => {
                let slot_id = PaperItem::card_slot_id(card, *mode, slot.as_deref());
                let (th, cid) = parse_card_ref("", card);
                let card_doc = self.ws.card(th, cid);
                let slot_insp = self.insp.slots.get(&slot_id);
                let want_emit = self.target_slot.is_none_or(|t| t == slot_id);
                let (paired_statement_text, paired_statement_modified) =
                    self.resolve_paired_statement(card, *mode, want_emit, card_doc, slot_insp);

                if want_emit {
                    self.emit_card_fingerprint(
                        card,
                        &slot_id,
                        slot_insp,
                        &paired_statement_text,
                        paired_statement_modified,
                    );
                    if self.target_slot.is_some() {
                        return true;
                    }
                }

                // Contribute this slot to subsequent slots' context when it renders a statement
                // (definitions AND preceding lemmas/theorems, matching `preceding_placed_statements`).
                if !matches!(mode, CardRenderMode::Proof) && !paired_statement_text.is_empty() {
                    let is_def =
                        card_doc.is_some_and(|d| d.frontmatter.kind == CardKind::Definition);
                    let label = if is_def {
                        format!("def:{slot_id}")
                    } else {
                        format!("stmt:{slot_id}")
                    };
                    update_preceding_defs_hasher(
                        &mut self.defs_hasher,
                        &label,
                        &paired_statement_text,
                    );
                    if is_def && self.collect_context() {
                        self.setup_blocks
                            .push((label, paired_statement_text.clone()));
                    }
                    if self.collect_context() {
                        let heading = format_placed_slot_heading(slot_insp, &slot_id);
                        self.placed_statements
                            .push((slot_id, heading, paired_statement_text));
                    }
                }
                false
            }
        }
    }
}

fn format_placed_slot_heading(
    slot_insp: Option<&super::model::CardSlotInspection>,
    slot_id: &str,
) -> String {
    slot_insp
        .map(|s| {
            let num = if s.display_number.is_empty() {
                String::new()
            } else {
                format!(" {}", s.display_number)
            };
            if s.effective_title.is_empty() {
                format!("{}{num}", s.env_label)
            } else {
                format!("{}{num} ({})", s.env_label, s.effective_title)
            }
        })
        .unwrap_or_else(|| slot_id.to_string())
}

fn compute_slot_fingerprints_inner(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    insp: &ManuscriptInspection,
    target_slot: Option<&str>,
) -> BTreeMap<String, SlotAuditFingerprints> {
    let preamble_macros =
        extract_preamble_macro_lines(insp.parsed.preamble.as_deref(), insp.manifest.engine, insp);
    let defs_hasher = init_preceding_defs_hasher(&preamble_macros);
    let mut walker = FingerprintWalker {
        ws,
        ws_eval,
        insp,
        target_slot,
        preamble_macros,
        backing_map: insp.manifest.card_backing_map(),
        paired_stmt_by_card: collect_paired_statements(insp),
        defs_hasher,
        setup_blocks: Vec::new(),
        placed_statements: Vec::new(),
        out: BTreeMap::new(),
    };

    'outer: for sec in &insp.manifest.sections {
        for it in &sec.items {
            if walker.visit_item(it) {
                break 'outer;
            }
        }
        for sub in &sec.subsections {
            for it in &sub.items {
                if walker.visit_item(it) {
                    break 'outer;
                }
            }
        }
    }

    walker.out
}

pub fn slot_mode_has_statement(mode: CardRenderMode) -> bool {
    !matches!(mode, CardRenderMode::Proof)
}

pub fn slot_mode_has_proof(ws: &Workspace, slot_insp: &super::model::CardSlotInspection) -> bool {
    match slot_insp.mode {
        CardRenderMode::Statement => false,
        CardRenderMode::Proof | CardRenderMode::Sketch => true,
        CardRenderMode::Full | CardRenderMode::Appendix => {
            let (th, cid) = parse_card_ref("", &slot_insp.card_ref);
            let card_has_proof = ws.card(th, cid).is_some_and(|d| {
                d.frontmatter.kind == CardKind::Claim
                    || !d.proof_section.trim().is_empty()
                    || d.frontmatter.proof_file.is_some()
            });
            card_has_proof || !slot_insp.current_proof_tex.trim().is_empty()
        }
    }
}

/// Look up statement fidelity and proof audit receipts for `slot_id`, falling back to any
/// fingerprint-matching sibling slot for the same `card_ref` (so `Full <-> Defer/Sketch/Undo`
/// mode transitions never discard valid hash-bound receipts without mutating `.evidence/`).
pub fn resolve_slot_evidence_for_card(
    receipts: &ManuscriptSlotReceiptsFile,
    slot_id: &str,
    card_ref: &str,
    fp: Option<&SlotAuditFingerprints>,
) -> (Option<SlotFidelityRecord>, Option<SlotProofAuditRecord>) {
    let direct = receipts.slots.get(slot_id);
    let mut stmt_rec = direct.and_then(|e| e.statement_fidelity.clone());
    let mut proof_rec = direct.and_then(|e| e.proof_audit.clone());
    if let Some(fp) = fp {
        let pfx = format!("{card_ref}:");
        if stmt_rec
            .as_ref()
            .is_none_or(|r| !r.matches_fingerprints(fp))
            && let Some(matched) = receipts
                .slots
                .iter()
                .filter(|(k, _)| k.as_str() != slot_id && k.starts_with(&pfx))
                .find_map(|(_, ev)| {
                    ev.statement_fidelity
                        .as_ref()
                        .filter(|r| r.matches_fingerprints(fp))
                        .cloned()
                })
        {
            stmt_rec = Some(matched);
        }
        if proof_rec
            .as_ref()
            .is_none_or(|r| !r.matches_fingerprints(fp))
            && let Some(matched) = receipts
                .slots
                .iter()
                .filter(|(k, _)| k.as_str() != slot_id && k.starts_with(&pfx))
                .find_map(|(_, ev)| {
                    ev.proof_audit
                        .as_ref()
                        .filter(|r| r.matches_fingerprints(fp))
                        .cloned()
                })
        {
            proof_rec = Some(matched);
        }
    }
    (stmt_rec, proof_rec)
}

/// Evaluate current/stale/unchecked Statement Fidelity and Proof Audit state for every placed slot.
pub fn evaluate_all_slot_audits(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    insp: &ManuscriptInspection,
    receipts: &ManuscriptSlotReceiptsFile,
) -> BTreeMap<String, SlotAuditEval> {
    let fps = compute_all_slot_fingerprints(ws, ws_eval, insp);
    let mut out = BTreeMap::new();

    for (slot_id, fp) in fps {
        let Some(si) = insp.slots.get(&slot_id) else {
            continue;
        };
        let is_local_modified = matches!(
            si.state,
            CardSyncState::LocalOverride | CardSyncState::LocalConflict
        );
        let stmt_differs = is_local_modified
            && (si.raw_wrapper_fallback
                || normalize_text(&si.current_statement_tex)
                    != normalize_text(&si.fresh_statement_tex));
        let proof_differs = is_local_modified
            && (si.raw_wrapper_fallback
                || normalize_text(&si.current_proof_tex) != normalize_text(&si.fresh_proof_tex));

        let has_stmt = slot_mode_has_statement(si.mode);
        let has_proof = slot_mode_has_proof(ws, si);

        let statement_needs_audit = is_local_modified && has_stmt && stmt_differs;
        let proof_needs_audit = has_proof
            && ((is_local_modified && (proof_differs || stmt_differs))
                || (si.mode == CardRenderMode::Proof && fp.paired_statement_modified));

        let (stmt_rec, proof_rec) =
            resolve_slot_evidence_for_card(receipts, &slot_id, &si.card_ref, Some(&fp));

        let statement_state = match &stmt_rec {
            Some(r) if r.matches_fingerprints(&fp) => SlotFidelityState::Current(r.verdict),
            Some(r) if statement_needs_audit => SlotFidelityState::Stale(r.verdict),
            None if statement_needs_audit => SlotFidelityState::Unchecked,
            _ => SlotFidelityState::NotNeeded,
        };
        let proof_state = match &proof_rec {
            Some(r) if r.matches_fingerprints(&fp) => SlotProofState::Current(r.verdict),
            Some(r) if proof_needs_audit => SlotProofState::Stale(r.verdict),
            None if proof_needs_audit => SlotProofState::Unchecked,
            _ => SlotProofState::NotNeeded,
        };

        out.insert(
            slot_id,
            SlotAuditEval {
                statement_needs_audit,
                proof_needs_audit,
                statement_state,
                proof_state,
                statement_record: stmt_rec,
                proof_record: proof_rec,
            },
        );
    }

    out
}

/// Resolve a user-supplied slot identifier (exact slot ID or unambiguous `thread/card` ref).
pub fn resolve_slot_id(insp: &ManuscriptInspection, raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if insp.slots.contains_key(trimmed) {
        return Ok(trimmed.to_string());
    }
    let matches: Vec<&String> = insp
        .slots
        .iter()
        .filter(|(_, s)| s.card_ref == trimmed)
        .map(|(k, _)| k)
        .collect();
    match matches.len() {
        1 => Ok(matches[0].clone()),
        0 => bail!(
            "unknown slot `{trimmed}` in manuscript `{}` (run `autocrank manuscript inspect {}` to list slot IDs)",
            insp.slug,
            insp.slug
        ),
        _ => bail!(
            "ambiguous card reference `{trimmed}` matches multiple slots ({}); pass an explicit slot ID",
            matches
                .iter()
                .map(|s| s.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

fn compute_rekeyed_slot_receipts(
    root: &Path,
    slug: &str,
    card_renames: &BTreeMap<String, String>,
    slot_renames: &BTreeMap<String, String>,
) -> Result<Option<(PathBuf, ManuscriptSlotReceiptsFile)>> {
    if card_renames.is_empty() && slot_renames.is_empty() {
        return Ok(None);
    }
    let path = slot_receipts_path(root, slug)?;
    if !path.is_file() {
        return Ok(None);
    }
    let mut file = load_manuscript_slot_receipts_strict(root, slug)?;
    let mut changed = false;
    let mut new_slots = BTreeMap::new();

    let rekey_proof_rec = |rec: &mut SlotProofAuditRecord, changed_flag: &mut bool| {
        if rec
            .backing_merkle_hashes
            .keys()
            .any(|k| card_renames.contains_key(k))
        {
            let mut next = BTreeMap::new();
            for (k, v) in std::mem::take(&mut rec.backing_merkle_hashes) {
                let nk = card_renames.get(&k).cloned().unwrap_or(k);
                next.insert(nk, v);
            }
            rec.backing_merkle_hashes = next;
            *changed_flag = true;
        }
    };

    for (old_slot, mut ev) in std::mem::take(&mut file.slots) {
        let new_slot = match slot_renames.get(&old_slot) {
            Some(ns) if ns != &old_slot => {
                changed = true;
                ns.clone()
            }
            _ => old_slot,
        };
        if let Some(nc) = card_renames.get(&ev.card_ref)
            && nc != &ev.card_ref
        {
            ev.card_ref = nc.clone();
            changed = true;
        }
        if let Some(ref mut pr) = ev.proof_audit {
            rekey_proof_rec(pr, &mut changed);
        }
        for pr in &mut ev.proof_history {
            rekey_proof_rec(pr, &mut changed);
        }
        new_slots.insert(new_slot, ev);
    }
    file.slots = new_slots;

    if changed {
        Ok(Some((path, file)))
    } else {
        Ok(None)
    }
}

/// Re-key `.evidence/_manuscripts/_slots/<slug>.json` inside `tx` after `card move` /
/// `thread extract` / `thread merge` so mid-refactor failures roll back cleanly.
pub fn rekey_slot_receipts_file_in_tx(
    root: &Path,
    slug: &str,
    card_renames: &BTreeMap<String, String>,
    slot_renames: &BTreeMap<String, String>,
    tx: &mut crate::fsutil::FsTransaction,
) -> Result<bool> {
    let Some((path, file)) = compute_rekeyed_slot_receipts(root, slug, card_renames, slot_renames)?
    else {
        return Ok(false);
    };
    let mut json = serde_json::to_string_pretty(&file)?;
    json.push('\n');
    tx.overwrite(&path, json.as_bytes())?;
    Ok(true)
}

/// Extract the manuscript slug from `.evidence/_manuscripts/_slots/<slug>.json`.
pub fn manuscript_slug_from_slot_receipt_path(rel_path: &str) -> Option<&str> {
    let norm = rel_path.trim_start_matches("./");
    let fname = norm.strip_prefix(".evidence/_manuscripts/_slots/")?;
    if fname.contains('/') {
        return None;
    }
    fname
        .strip_suffix(".json")
        .or_else(|| fname.strip_suffix(".JSON"))
        .filter(|s| !s.is_empty())
}

/// Helper used by CLI/UI when resolving a single slot's fingerprints on demand.
pub fn compute_slot_audit_fingerprints(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    insp: &ManuscriptInspection,
    slot_id: &str,
) -> Result<SlotAuditFingerprints> {
    let mut one = compute_slot_fingerprints_inner(ws, ws_eval, insp, Some(slot_id));
    one.remove(slot_id)
        .ok_or_else(|| anyhow!("slot `{slot_id}` not found in manuscript `{}`", insp.slug))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incremental_preceding_defs_hash_matches_buffered_format() {
        let macros = vec!["\\newcommand{\\R}{\\mathbb{R}}".to_string()];
        let blocks = vec![
            ("prose:setup-1".to_string(), "Fix $p$ prime.".to_string()),
            (
                "def:t1/d1:full".to_string(),
                "Let $G = \\mathrm{SL}_2(\\mathbb{F}_p)$.".to_string(),
            ),
        ];
        let mut h = init_preceding_defs_hasher(&macros);
        for (lbl, txt) in &blocks {
            update_preceding_defs_hasher(&mut h, lbl, txt);
        }
        let inc = finalize_sha12(&h);

        let mut buf = String::from("preceding-defs-v1\n");
        for m in &macros {
            buf.push_str("M:");
            buf.push_str(m);
            buf.push('\n');
        }
        for (lbl, txt) in &blocks {
            buf.push_str("S:");
            buf.push_str(lbl);
            buf.push('\n');
            buf.push_str(txt);
            buf.push_str("\n---\n");
        }
        assert_eq!(inc, sha12_str(&buf));
    }
}
