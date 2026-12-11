use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// Reasoning effort level for dev/cook and blind-referee invocations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum EffortLevel {
    Low,
    Medium,
    #[default]
    High,
    Max,
}

impl EffortLevel {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "low" => Some(Self::Low),
            "medium" | "med" => Some(Self::Medium),
            "high" => Some(Self::High),
            "max" => Some(Self::Max),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Max => "max",
        }
    }
}

impl std::fmt::Display for EffortLevel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Top-level `project.toml` configuration for a math research repository.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectConfig {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default = "default_runners")]
    pub runners: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub pdf_compiler: Option<Vec<String>>,
    #[serde(default)]
    pub default_dev_driver: Option<String>,
    #[serde(default)]
    pub default_referee_driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_dev_effort: Option<EffortLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_referee_effort: Option<EffortLevel>,
    /// Optional UI theme: "default" | "balmer" (Hydrogen Balmer spectrography)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
}

impl Default for ProjectConfig {
    fn default() -> Self {
        Self {
            name: "math-research".to_string(),
            description: String::new(),
            runners: default_runners(),
            pdf_compiler: Some(vec![
                "pdflatex".into(),
                "-no-shell-escape".into(),
                "-interaction=nonstopmode".into(),
                "-halt-on-error".into(),
            ]),
            default_dev_driver: Some("claude-code".into()),
            default_referee_driver: Some("claude-code".into()),
            default_dev_effort: None,
            default_referee_effort: None,
            theme: None,
        }
    }
}

pub fn default_runners() -> BTreeMap<String, Vec<String>> {
    let mut m = BTreeMap::new();
    m.insert("py".into(), vec!["python3".into()]);
    m.insert("sage".into(), vec!["sage".into()]);
    m.insert("gp".into(), vec!["gp".into(), "-q".into()]);
    m.insert("sh".into(), vec!["bash".into()]);
    m.insert(
        "lean".into(),
        vec!["lake".into(), "env".into(), "lean".into()],
    );
    m
}

/// Per-thread verification strategy in `threads/<slug>/thread.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum VerificationMode {
    Informal,
    #[default]
    Hybrid,
    Formal,
}

impl VerificationMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "informal" => Some(Self::Informal),
            "hybrid" => Some(Self::Hybrid),
            "formal" => Some(Self::Formal),
            _ => None,
        }
    }
}

impl std::fmt::Display for VerificationMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerificationMode::Informal => write!(f, "informal"),
            VerificationMode::Hybrid => write!(f, "hybrid"),
            VerificationMode::Formal => write!(f, "formal"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThreadConfig {
    pub title: String,
    pub question: String,
    #[serde(default)]
    pub mode: VerificationMode,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub runners: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub pdf_compiler: Option<Vec<String>>,
}

/// Thread-scoped notation/symbol entry in `conventions.toml`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Convention {
    pub symbol: String,
    pub definition: String,
    /// Optional KaTeX macro expansion, e.g. `katex_macro = ["\\cO", "\\mathcal{O}"]`.
    #[serde(default)]
    pub katex_macro: Option<(String, String)>,
    /// Optional source-paper notation mapping (e.g. `source_notation = "D/E in kott5 §8"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_notation: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConventionsFile {
    #[serde(default)]
    pub symbols: BTreeMap<String, Convention>,
}

/// Typed citation provenance — prevents citation laundering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceProvenance {
    LocalPdf,
    OpenedTex,
    ScannedPdf,
    AbstractOnly,
    UnrefereedPreprint,
    RecalledUnverified,
}

impl SourceProvenance {
    pub fn is_tainted(self) -> bool {
        matches!(
            self,
            SourceProvenance::ScannedPdf
                | SourceProvenance::AbstractOnly
                | SourceProvenance::UnrefereedPreprint
                | SourceProvenance::RecalledUnverified
        )
    }

    pub fn label(self) -> &'static str {
        match self {
            SourceProvenance::LocalPdf => "local_pdf",
            SourceProvenance::OpenedTex => "opened_tex",
            SourceProvenance::ScannedPdf => "scanned_pdf",
            SourceProvenance::AbstractOnly => "abstract_only",
            SourceProvenance::UnrefereedPreprint => "unrefereed_preprint",
            SourceProvenance::RecalledUnverified => "recalled_unverified",
        }
    }
}

/// Verification status of a curated theorem/lemma excerpt under `library/excerpts/<source>/<slug>.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ExcerptStatus {
    #[default]
    Draft,
    OcrUnverified,
    Verified,
}

impl ExcerptStatus {
    pub fn label(self) -> &'static str {
        match self {
            ExcerptStatus::Draft => "draft",
            ExcerptStatus::OcrUnverified => "ocr_unverified",
            ExcerptStatus::Verified => "verified",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LibrarySource {
    pub citation: String,
    pub provenance: SourceProvenance,
    #[serde(default)]
    pub arxiv_id: Option<String>,
    #[serde(default)]
    pub doi: Option<String>,
    /// Optional canonical download URL for non-arXiv PDFs (enables `autocrank source fetch`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default)]
    pub ref_note: String,
    /// Relative path inside `library/` (e.g. `blobs/2412.04241.pdf`), git-ignored.
    #[serde(default)]
    pub pdf_blob: Option<String>,
    /// Relative path inside `library/` (e.g. `blobs/2412.04241-src`), git-ignored.
    #[serde(default)]
    pub tex_dir: Option<String>,
    /// Relative path inside `library/` (e.g. `cache/2412.04241.pages.txt`), git-ignored.
    #[serde(default)]
    pub text_cache: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LibraryIndex {
    #[serde(default)]
    pub sources: BTreeMap<String, LibrarySource>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExcerptVerifyMethod {
    HumanVerified,
    OpenedTexExact,
}

impl ExcerptVerifyMethod {
    pub fn label(self) -> &'static str {
        match self {
            Self::HumanVerified => "human_verified",
            Self::OpenedTexExact => "opened_tex_exact",
        }
    }
}

/// Content-bound verification receipt stored in `.evidence/_excerpts/<source>/<slug>.json`.
/// Any edit to `verbatim_body` changes `body_hash` and immediately invalidates verification.
/// Unknown future fields are preserved in `extra` for forward-compatible mixed-version sync.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExcerptVerifyReceipt {
    pub source_id: String,
    pub excerpt_slug: String,
    /// SHA-256 of `canonicalize_text(&doc.verbatim_body)` at verification time.
    pub body_hash: String,
    pub method: ExcerptVerifyMethod,
    pub verified_at: DateTime<Utc>,
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExcerptFrontmatter {
    pub title: String,
    #[serde(default)]
    pub pages: Option<String>,
    #[serde(default)]
    pub page_start: Option<u32>,
    #[serde(default)]
    pub status: ExcerptStatus,
    /// Active human red flag indicating doubt about this external result.
    /// Excluded from `merkle_hash`; pauses downstream Frontier/Swarm until cleared by a human.
    #[serde(default, skip_serializing_if = "is_false")]
    pub suspect: bool,
    /// Excerpt-to-excerpt context links inside `library/` (`"other-slug"` in the same source
    /// or `"other-source#slug"`). Hashed transitively into citing cards and inlined into blind referees.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<String>,
    /// Workspace-root shared `conventions.toml` keys translating notation in this excerpt.
    /// Hashed into citing cards and inlined (with `source_notation`) into blind referees.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conventions: Vec<String>,
}

impl ExcerptFrontmatter {
    /// Effective starting PDF page: explicit `page_start` if set (> 0), otherwise the first
    /// positive integer parsed from `pages` (e.g. `"49-50"` -> `Some(49)`, `"13,69"` -> `Some(13)`,
    /// `"p. 17"` -> `Some(17)`).
    pub fn effective_page_start(&self) -> Option<u32> {
        self.page_start.filter(|&p| p > 0).or_else(|| {
            let raw = self.pages.as_deref()?;
            let lower = raw.to_ascii_lowercase();
            let search = lower
                .find("pp.")
                .map(|i| &raw[i + 3..])
                .or_else(|| lower.find("p.").map(|i| &raw[i + 2..]))
                .unwrap_or(raw);
            let digits: String = search
                .chars()
                .skip_while(|c| !c.is_ascii_digit())
                .take_while(|c| c.is_ascii_digit())
                .collect();
            digits.parse::<u32>().ok().filter(|&p| p > 0)
        })
    }
}

#[derive(Debug, Clone)]
pub struct ExcerptDoc {
    pub raw_text: String,
    pub frontmatter: ExcerptFrontmatter,
    /// Full markdown body after frontmatter (verbatim statement + optional `## Notes`).
    pub body: String,
    /// Verbatim statement (everything before top-level `## Notes`). Hashed into citing cards,
    /// checked against `.evidence/_excerpts/` receipts, matched against `OpenedTex`, and sent to referees.
    pub verbatim_body: String,
    /// Optional unhashed `## Notes` section (shown to humans/dev agents, hidden from blind referees).
    pub notes_section: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SourceEntry {
    pub citation: String,
    pub provenance: SourceProvenance,
    #[serde(default)]
    pub ref_note: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SourcesFile {
    #[serde(default)]
    pub sources: BTreeMap<String, SourceEntry>,
}

/// Status of an exploratory approach / route tracked in `threads/<slug>/routes.toml`.
/// Lives outside the claim Merkle hash (search memory, never a correctness brick).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RouteStatus {
    #[default]
    Active,
    Parked,
    DeadEnd,
    Succeeded,
}

impl RouteStatus {
    pub fn label(self) -> &'static str {
        match self {
            RouteStatus::Active => "active",
            RouteStatus::Parked => "parked",
            RouteStatus::DeadEnd => "dead_end",
            RouteStatus::Succeeded => "succeeded",
        }
    }

    pub fn from_str(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "active" => Some(Self::Active),
            "parked" => Some(Self::Parked),
            "dead_end" | "dead-end" | "deadend" | "refuted" => Some(Self::DeadEnd),
            "succeeded" | "proved" | "done" => Some(Self::Succeeded),
            _ => None,
        }
    }
}

impl std::fmt::Display for RouteStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.label())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteEntry {
    pub title: String,
    #[serde(default)]
    pub status: RouteStatus,
    /// Core idea / mechanism of this approach.
    #[serde(default)]
    pub summary: String,
    /// Decisive obstacle, counterexample, or failure reason (especially for `dead_end` / `parked`).
    #[serde(default)]
    pub obstacle: String,
    /// Concrete condition under which a parked route should be revisited.
    #[serde(default)]
    pub revisit_when: String,
    /// Related claim slugs in this thread.
    #[serde(default)]
    pub claims: Vec<String>,
    #[serde(default)]
    pub updated_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoutesFile {
    #[serde(default)]
    pub routes: BTreeMap<String, RouteEntry>,
}

/// Authored lifecycle disposition (separate from derived epistemic state).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Lifecycle {
    #[default]
    Active,
    Parked,
    Superseded,
    Abandoned,
}

impl Lifecycle {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "active" => Some(Self::Active),
            "parked" => Some(Self::Parked),
            "superseded" => Some(Self::Superseded),
            "abandoned" => Some(Self::Abandoned),
            _ => None,
        }
    }
}

impl std::fmt::Display for Lifecycle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Lifecycle::Active => write!(f, "active"),
            Lifecycle::Parked => write!(f, "parked"),
            Lifecycle::Superseded => write!(f, "superseded"),
            Lifecycle::Abandoned => write!(f, "abandoned"),
        }
    }
}

/// Mathematical role of a card under `threads/<slug>/cards/<id>.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CardKind {
    /// A theorem, lemma, proposition, or corollary requiring checks/proof/referee.
    #[default]
    Claim,
    /// A multi-paragraph definition, setup, or construction hashed into downstream `deps`.
    Definition,
    /// A worked example, toy model, or computational experiment (no proof/referee required).
    Example,
    /// A pruned research branch / obstruction / refuted approach (excluded from frontier and referee).
    #[serde(rename = "dead_end")]
    DeadEnd,
}

impl CardKind {
    pub fn label(self) -> &'static str {
        match self {
            CardKind::Claim => "claim",
            CardKind::Definition => "definition",
            CardKind::Example => "example",
            CardKind::DeadEnd => "dead_end",
        }
    }

    pub fn short_badge(self) -> Option<&'static str> {
        match self {
            CardKind::Claim => None,
            CardKind::Definition => Some("DEF"),
            CardKind::Example => Some("EX"),
            CardKind::DeadEnd => Some("DEAD"),
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "claim" | "lemma" | "theorem" | "proposition" | "corollary" => Some(Self::Claim),
            "definition" | "def" | "setup" | "construction" => Some(Self::Definition),
            "example" | "ex" | "computation" | "experiment" => Some(Self::Example),
            "dead_end" | "dead-end" | "dead" | "obstruction" => Some(Self::DeadEnd),
            _ => None,
        }
    }
}

impl std::fmt::Display for CardKind {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.label())
    }
}

fn is_default_card_kind(k: &CardKind) -> bool {
    *k == CardKind::Claim
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// Scope of a bound check script or formal target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckKind {
    /// Actively tries to break the claim on boundary/small cases.
    Falsification,
    /// Auxiliary algebra/special-case check; explicitly non-proving.
    Sanity,
    /// Formal kernel verification (e.g. Lean 4 `#print axioms` + `#check`).
    FormalProof,
}

impl CheckKind {
    pub fn label(self) -> &'static str {
        match self {
            CheckKind::Falsification => "falsification",
            CheckKind::Sanity => "sanity",
            CheckKind::FormalProof => "formal_proof",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckSpec {
    pub id: String,
    pub kind: CheckKind,
    /// Path relative to the thread directory (e.g. `checks/rees.py` or `formal/Rees.lean`).
    pub path: String,
    /// Runner key from `project.toml` (e.g. `py`, `sage`, `gp`, `lean`). Inferred from extension if omitted.
    #[serde(default)]
    pub runner: Option<String>,
    /// Lean theorem fully-qualified name when `kind = "formal_proof"` (e.g. `Rees.graded_iso`).
    #[serde(default)]
    pub target: Option<String>,
    /// Lean module import name when `kind = "formal_proof"` (e.g. `Rees`).
    #[serde(default)]
    pub module: Option<String>,
    /// When true on a `formal_proof` check with `module` set, also replay the built `.olean`
    /// through `leanchecker --fresh <module>` after `#print axioms` passes.
    #[serde(default)]
    pub fresh_checker: bool,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaimFrontmatter {
    pub title: String,
    #[serde(default, skip_serializing_if = "is_default_card_kind")]
    pub kind: CardKind,
    #[serde(default)]
    pub lifecycle: Lifecycle,
    #[serde(default)]
    pub superseded_by: Option<String>,
    #[serde(default)]
    pub deps: Vec<String>,
    /// Optional target claim(s) that a `dead_end` card attempted and failed to prove
    /// (empty on a `dead_end` card means thread-wide; supports `other-thread/card`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub targets: Vec<String>,
    /// Optional condition under which a `dead_end` card should be revisited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revisit_when: Option<String>,
    #[serde(default)]
    pub conventions: Vec<String>,
    #[serde(default)]
    pub sources: Vec<String>,
    /// Optional `source#excerpt` reference when this card audits/proves a published result
    /// imported into `library/excerpts/` (kept separate from `sources` to avoid circular
    /// citations and `suspect` deadlocks).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audited_excerpt: Option<String>,
    #[serde(default)]
    pub proof_file: Option<String>,
    #[serde(default)]
    pub pdf_file: Option<String>,
    #[serde(default)]
    pub checks: Vec<CheckSpec>,
}

#[derive(Debug, Clone)]
pub struct ClaimDoc {
    pub raw_text: String,
    pub frontmatter: ClaimFrontmatter,
    pub body: String,
    pub statement_section: String,
    pub proof_section: String,
}

#[derive(Debug, Clone)]
pub struct NoteDoc {
    pub slug: String,
    pub raw_text: String,
    pub is_tex: bool,
}

// ---------- CLI-owned evidence records in `.evidence/<thread>/<claim>.json` ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum RefereeVerdict {
    Pass,
    Abstain,
    Gap,
    Fail,
}

impl RefereeVerdict {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_uppercase().as_str() {
            "PASS" => Some(Self::Pass),
            "ABSTAIN" | "UNVERIFIABLE" | "ABSTAINED" => Some(Self::Abstain),
            "GAP" => Some(Self::Gap),
            "FAIL" => Some(Self::Fail),
            _ => None,
        }
    }

    pub fn severity(self) -> u8 {
        match self {
            Self::Pass => 1,
            Self::Abstain => 2,
            Self::Gap => 3,
            Self::Fail => 4,
        }
    }
}

impl std::fmt::Display for RefereeVerdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RefereeVerdict::Pass => write!(f, "PASS"),
            RefereeVerdict::Abstain => write!(f, "ABSTAIN"),
            RefereeVerdict::Gap => write!(f, "GAP"),
            RefereeVerdict::Fail => write!(f, "FAIL"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckReceipt {
    pub check_id: String,
    pub kind: CheckKind,
    pub claim_hash: String,
    pub file_hash: String,
    pub passed: bool,
    pub exit_code: i32,
    pub duration_ms: u64,
    pub ran_at: DateTime<Utc>,
    pub stdout_tail: String,
    pub stderr_tail: String,
    #[serde(default)]
    pub lean_axioms: Option<Vec<String>>,
    #[serde(default)]
    pub lean_signature: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefereeRecord {
    pub verdict: RefereeVerdict,
    pub claim_hash: String,
    pub reviewer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub notes: String,
    pub recorded_at: DateTime<Utc>,
    /// SHA-256 of each bound check script at the moment the blind referee recorded this verdict.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub check_file_hashes: BTreeMap<String, String>,
    /// `true` when a `GAP` or `FAIL` verdict lacked a verified anchored quote from the blind
    /// referee packet after the bounded quote-repair retry or fallback.
    #[serde(default, skip_serializing_if = "is_false")]
    pub unanchored_quote: bool,
}

impl RefereeRecord {
    /// True when this record was generated by deterministic pre-checks before invoking an LLM.
    pub fn is_precheck(&self) -> bool {
        self.reviewer == "precheck:deterministic"
    }

    /// Compact human-readable metadata label combining reviewer, model, and effort.
    pub fn meta_summary(&self) -> String {
        let mut parts = vec![self.reviewer.clone()];
        if let Some(ref m) = self.model
            && !m.trim().is_empty()
        {
            parts.push(m.trim().to_string());
        }
        if let Some(ref e) = self.effort
            && !e.trim().is_empty()
        {
            parts.push(format!("effort={}", e.trim()));
        }
        parts.join(" · ")
    }

    /// Stable SHA-256 fingerprint of this referee record's finding (`verdict`, `claim_hash`,
    /// `reviewer`, `notes`) so an explicit human gap waiver applies ONLY to the exact GAP
    /// report the human reviewed, never to a later or concurrent referee finding.
    pub fn finding_hash(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"autocrank-referee-finding-v1\n");
        h.update(self.verdict.to_string().as_bytes());
        h.update(b"\n");
        h.update(self.claim_hash.as_bytes());
        h.update(b"\n");
        h.update(self.reviewer.as_bytes());
        h.update(b"\n");
        h.update(self.notes.trim().as_bytes());
        hex::encode(h.finalize())
    }

    /// Extract a single concise lead finding from `notes` for top-level blocker lines,
    /// Board footers, and `autocrank next` output (without modifying `.evidence/` schemas).
    pub fn lead_finding(&self, max_chars: usize) -> Option<String> {
        let raw = self.notes.trim();
        if raw.is_empty() {
            return None;
        }

        if self.is_precheck() {
            let mut blockers = Vec::new();
            for line in raw.lines() {
                let t = line.trim();
                if t.eq_ignore_ascii_case("additional warnings:") {
                    break;
                }
                if let Some(rest) = t.strip_prefix("- ") {
                    let clean = rest.trim();
                    if !clean.is_empty() {
                        blockers.push(clean);
                    }
                }
            }
            if let Some(first) = blockers.first() {
                let extra = blockers.len().saturating_sub(1);
                let suffix = if extra > 0 {
                    format!(" (+{extra} more)")
                } else {
                    String::new()
                };
                let budget = max_chars.saturating_sub(suffix.chars().count()).max(24);
                let head = truncate_finding_text(first, budget);
                return Some(format!("{head}{suffix}"));
            }
        }

        // Structured output from `parse_referee_output`: prefer `Critical errors:` on FAIL
        // and `Gaps:` on GAP so the user sees the specific missing step rather than boilerplate.
        let primary_prefix = match self.verdict {
            RefereeVerdict::Fail => Some("critical errors:"),
            RefereeVerdict::Gap => Some("gaps:"),
            RefereeVerdict::Abstain => Some("abstain reason:"),
            RefereeVerdict::Pass => None,
        };
        if let Some(prefix) = primary_prefix
            && let Some(section) = extract_labeled_section(raw, prefix)
            && !is_trivial_none(&section)
        {
            return Some(truncate_finding_text(&section, max_chars));
        }

        // Fallback: first substantive non-guard, non-boilerplate line.
        for line in raw.lines() {
            let t = line.trim();
            if t.is_empty() {
                continue;
            }
            let lower = t.to_ascii_lowercase();
            if lower.starts_with("[autocrank guard:")
                || lower.starts_with("unused hypotheses:")
                || lower.starts_with("deterministic pre-check blocked")
            {
                continue;
            }
            let stripped = t
                .strip_prefix("- ")
                .or_else(|| t.strip_prefix("* "))
                .unwrap_or(t)
                .trim();
            if !stripped.is_empty() && !is_trivial_none(stripped) {
                return Some(truncate_finding_text(stripped, max_chars));
            }
        }
        None
    }
}

fn is_trivial_none(s: &str) -> bool {
    let norm = s
        .trim()
        .trim_matches(|c: char| matches!(c, '.' | '-' | '*' | '`' | ' '))
        .to_ascii_lowercase();
    norm.is_empty() || matches!(norm.as_str(), "none" | "n/a" | "na" | "nil")
}

fn extract_labeled_section(raw: &str, prefix_lower: &str) -> Option<String> {
    let mut collecting = false;
    let mut out: Vec<&str> = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        let lower = t.to_ascii_lowercase();
        if !collecting {
            if lower.starts_with(prefix_lower) {
                collecting = true;
                let rest = t[prefix_lower.len()..].trim();
                let rest = rest
                    .strip_prefix("- ")
                    .or_else(|| rest.strip_prefix("* "))
                    .unwrap_or(rest)
                    .trim();
                if !rest.is_empty() {
                    out.push(rest);
                }
            }
        } else {
            if t.is_empty()
                || lower.starts_with("critical errors:")
                || lower.starts_with("gaps:")
                || lower.starts_with("abstain reason:")
                || lower.starts_with("unused hypotheses:")
                || lower.starts_with("summary:")
            {
                break;
            }
            let rest = t
                .strip_prefix("- ")
                .or_else(|| t.strip_prefix("* "))
                .unwrap_or(t)
                .trim();
            if !rest.is_empty() {
                out.push(rest);
            }
        }
    }
    if out.is_empty() {
        None
    } else {
        Some(out.join(" "))
    }
}

fn truncate_finding_text(input: &str, max_chars: usize) -> String {
    let collapsed: String = input.split_whitespace().collect::<Vec<_>>().join(" ");
    let chars: Vec<char> = collapsed.chars().collect();
    if chars.len() <= max_chars || max_chars < 4 {
        return collapsed;
    }
    let limit = max_chars.saturating_sub(1);
    let mut cut = limit.min(chars.len());
    // Avoid chopping mid-word when a whitespace boundary is reasonably close.
    let min_word_cut = (limit * 3) / 4;
    if let Some(ws_pos) = chars[..cut].iter().rposition(|c| c.is_whitespace())
        && ws_pos >= min_word_cut
    {
        cut = ws_pos;
    }
    // Avoid leaving an unclosed inline `$...$` delimiter in truncated prose.
    let mut unescaped_dollars = Vec::new();
    for (idx, &ch) in chars[..cut].iter().enumerate() {
        if ch == '$' && (idx == 0 || chars[idx - 1] != '\\') {
            unescaped_dollars.push(idx);
        }
    }
    if unescaped_dollars.len() % 2 == 1
        && let Some(&last_dollar) = unescaped_dollars.last()
        && last_dollar >= 12
    {
        cut = last_dollar;
    }
    let head: String = chars[..cut]
        .iter()
        .collect::<String>()
        .trim_end_matches(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ':' | '(' | '['))
        .to_string();
    format!("{head}…")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HumanSignoff {
    pub claim_hash: String,
    pub note: String,
    pub signed_at: DateTime<Utc>,
    #[serde(default)]
    pub had_override_warnings: Vec<String>,
    /// Optional SHA-256 fingerprint (`RefereeRecord::finding_hash`) of a specific
    /// `RefereeVerdict::Gap` on this hash explicitly waived by a human with a non-empty `note`.
    /// Never waives `RefereeVerdict::Fail`, failed checks, upstream/source taints, or a newer GAP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waived_referee_gap_hash: Option<String>,
}

/// Compact append-only audit entry persisted across card revisions in `.evidence/<t>/<c>.json`.
/// Excludes `precheck:deterministic` so deterministic blockers cannot pollute attempt counts
/// or overwrite prior `check_file_hashes` baselines.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefereeHistoryEntry {
    pub claim_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement_hash: Option<String>,
    pub verdict: RefereeVerdict,
    pub reviewer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_family: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub recorded_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_sha: Option<String>,
    /// SHA-256 of each bound check script at the moment this blind referee pass ran.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub check_file_hashes: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub unanchored_quote: bool,
}

impl RefereeHistoryEntry {
    pub fn is_precheck(&self) -> bool {
        self.reviewer == "precheck:deterministic"
    }

    pub fn from_record(
        rec: &RefereeRecord,
        statement_hash: Option<String>,
        git_sha: Option<String>,
    ) -> Self {
        let summary = rec
            .lead_finding(300)
            .unwrap_or_else(|| truncate_finding_text(rec.notes.trim(), 300));
        Self {
            claim_hash: rec.claim_hash.clone(),
            statement_hash,
            verdict: rec.verdict,
            reviewer: rec.reviewer.clone(),
            driver: rec.driver.clone(),
            model: rec.model.clone(),
            model_family: rec.model_family.clone(),
            effort: rec.effort.clone(),
            recorded_at: rec.recorded_at,
            summary,
            git_sha,
            check_file_hashes: rec.check_file_hashes.clone(),
            unanchored_quote: rec.unanchored_quote,
        }
    }

    pub fn cmp_total(&self, other: &Self) -> std::cmp::Ordering {
        self.recorded_at
            .cmp(&other.recorded_at)
            .then_with(|| self.claim_hash.cmp(&other.claim_hash))
            .then_with(|| self.verdict.severity().cmp(&other.verdict.severity()))
            .then_with(|| self.reviewer.cmp(&other.reviewer))
            .then_with(|| self.driver.cmp(&other.driver))
            .then_with(|| self.model.cmp(&other.model))
            .then_with(|| self.model_family.cmp(&other.model_family))
            .then_with(|| self.effort.cmp(&other.effort))
            .then_with(|| self.statement_hash.cmp(&other.statement_hash))
            .then_with(|| self.git_sha.cmp(&other.git_sha))
            .then_with(|| self.summary.cmp(&other.summary))
            .then_with(|| self.check_file_hashes.cmp(&other.check_file_hashes))
            .then_with(|| self.unanchored_quote.cmp(&other.unanchored_quote))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatementAction {
    Lock,
    Relock,
    Unlock,
    AcceptedRevision,
    FidelityCheck,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatementHistoryEntry {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_statement_hash: Option<String>,
    pub to_statement_hash: String,
    pub recorded_at: DateTime<Utc>,
    pub action: StatementAction,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fidelity: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_sha: Option<String>,
}

impl StatementHistoryEntry {
    pub fn cmp_total(&self, other: &Self) -> std::cmp::Ordering {
        self.recorded_at
            .cmp(&other.recorded_at)
            .then_with(|| self.action.cmp(&other.action))
            .then_with(|| self.to_statement_hash.cmp(&other.to_statement_hash))
            .then_with(|| self.from_statement_hash.cmp(&other.from_statement_hash))
            .then_with(|| self.reason.cmp(&other.reason))
            .then_with(|| self.fidelity.cmp(&other.fidelity))
            .then_with(|| self.git_sha.cmp(&other.git_sha))
    }
}

pub fn sort_and_dedup_referee_history(entries: &mut Vec<RefereeHistoryEntry>) {
    entries.retain(|e| !e.is_precheck());
    entries.sort_by(RefereeHistoryEntry::cmp_total);
    entries.dedup();
}

pub fn sort_and_dedup_statement_history(entries: &mut Vec<StatementHistoryEntry>) {
    entries.sort_by(StatementHistoryEntry::cmp_total);
    entries.dedup();
}

const KNOWN_EVIDENCE_KEYS: &[&str] = &[
    "checks",
    "referee",
    "referee_passes",
    "referee_history",
    "statement_history",
    "human_signoff",
    "locked_statement_hash",
];

#[derive(Debug, Clone, Default, Serialize)]
pub struct EvidenceFile {
    #[serde(default)]
    pub checks: BTreeMap<String, CheckReceipt>,
    #[serde(default)]
    pub referee: Option<RefereeRecord>,
    /// Independent blind-referee passes recorded on the same `claim_hash` (e.g. second opinions
    /// from another driver, model, or effort level). Populated when 2+ passes exist on a hash;
    /// `referee` always mirrors the governing strictest verdict (`FAIL > GAP > ABSTAIN > PASS`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub referee_passes: Vec<RefereeRecord>,
    /// Append-only audit trail of non-precheck blind referee passes across all revisions.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub referee_history: Vec<RefereeHistoryEntry>,
    /// Append-only audit trail of statement lock, relock, unlock, accepted revision, and fidelity events.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub statement_history: Vec<StatementHistoryEntry>,
    #[serde(default)]
    pub human_signoff: Option<HumanSignoff>,
    /// Optional SHA-256 of canonicalized `statement_section` locked against silent agent drift.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_statement_hash: Option<String>,
    /// Preserved unknown fields from newer `autocrank` versions for forward-compatible round-trips.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl<'de> Deserialize<'de> for EvidenceFile {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        #[derive(Deserialize)]
        struct RawEvidenceFile {
            #[serde(default)]
            checks: BTreeMap<String, CheckReceipt>,
            #[serde(default)]
            referee: Option<RefereeRecord>,
            #[serde(default)]
            referee_passes: Vec<RefereeRecord>,
            #[serde(default)]
            referee_history: Vec<RefereeHistoryEntry>,
            #[serde(default)]
            statement_history: Vec<StatementHistoryEntry>,
            #[serde(default)]
            human_signoff: Option<HumanSignoff>,
            #[serde(default)]
            locked_statement_hash: Option<String>,
            #[serde(flatten, default)]
            extra: BTreeMap<String, serde_json::Value>,
        }

        let map = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
        // Refuse non-empty foreign JSON objects (e.g. ManuscriptVerifyReceipt or typoed fields)
        // that contain zero recognized EvidenceFile keys, while allowing forward-compatible extra
        // fields on genuine EvidenceFile payloads.
        if !map.is_empty()
            && !map
                .keys()
                .any(|k| KNOWN_EVIDENCE_KEYS.contains(&k.as_str()))
        {
            return Err(serde::de::Error::custom(
                "unrecognized EvidenceFile JSON object (no known evidence fields present)",
            ));
        }
        let raw: RawEvidenceFile = serde_json::from_value(serde_json::Value::Object(map))
            .map_err(serde::de::Error::custom)?;
        Ok(EvidenceFile {
            checks: raw.checks,
            referee: raw.referee,
            referee_passes: raw.referee_passes,
            referee_history: raw.referee_history,
            statement_history: raw.statement_history,
            human_signoff: raw.human_signoff,
            locked_statement_hash: raw.locked_statement_hash,
            extra: raw.extra,
        })
    }
}

impl EvidenceFile {
    /// Returns every referee pass recorded on this evidence file in chronological order,
    /// supporting both multi-pass files and legacy single-pass files seamlessly.
    pub fn all_referee_passes(&self) -> Vec<&RefereeRecord> {
        if !self.referee_passes.is_empty() {
            self.referee_passes.iter().collect()
        } else if let Some(ref r) = self.referee {
            vec![r]
        } else {
            Vec::new()
        }
    }

    /// Returns the non-precheck referee audit history across revisions, falling back to
    /// current `all_referee_passes()` for legacy `.evidence/` files recorded before
    /// `referee_history` existed.
    pub fn effective_referee_history(&self) -> Vec<RefereeHistoryEntry> {
        if !self.referee_history.is_empty() {
            let mut out: Vec<RefereeHistoryEntry> = self
                .referee_history
                .iter()
                .filter(|h| !h.is_precheck())
                .cloned()
                .collect();
            sort_and_dedup_referee_history(&mut out);
            out
        } else {
            let mut out: Vec<RefereeHistoryEntry> = self
                .all_referee_passes()
                .into_iter()
                .filter(|p| !p.is_precheck())
                .map(|p| RefereeHistoryEntry::from_record(p, None, None))
                .collect();
            sort_and_dedup_referee_history(&mut out);
            out
        }
    }

    /// True if any non-precheck blind referee pass in this card's audit history (including
    /// legacy `referee` / `referee_passes` when `referee_history` is empty) returned `GAP`, `FAIL`,
    /// or `ABSTAIN`.
    pub fn has_prior_non_precheck_rejection(&self) -> bool {
        self.effective_referee_history().iter().any(|h| {
            matches!(
                h.verdict,
                RefereeVerdict::Gap | RefereeVerdict::Fail | RefereeVerdict::Abstain
            )
        })
    }

    /// Backfill `referee_history` from legacy `referee` / `referee_passes` ONLY when
    /// `referee_history` is empty (so re-stamped canonical receipts never duplicate an
    /// immutable legacy-hash history entry).
    pub fn backfill_referee_history_from_current(&mut self) {
        if !self.referee_history.is_empty() {
            return;
        }
        let legacy: Vec<RefereeHistoryEntry> = self
            .all_referee_passes()
            .into_iter()
            .filter(|p| !p.is_precheck())
            .map(|p| RefereeHistoryEntry::from_record(p, None, None))
            .collect();
        if !legacy.is_empty() {
            self.referee_history = legacy;
            sort_and_dedup_referee_history(&mut self.referee_history);
        }
    }

    /// Append a non-precheck audit to `referee_history` without mutating `referee`/`referee_passes`.
    /// Used when an in-flight referee pass completes after a newer revision already has receipts.
    pub fn append_referee_history(
        &mut self,
        rec: &RefereeRecord,
        statement_hash: Option<String>,
        git_sha: Option<String>,
    ) {
        self.backfill_referee_history_from_current();
        if rec.is_precheck() {
            return;
        }
        self.referee_history.push(RefereeHistoryEntry::from_record(
            rec,
            statement_hash,
            git_sha,
        ));
        sort_and_dedup_referee_history(&mut self.referee_history);
    }

    /// Append an event to `statement_history` (union-deduped and sorted chronologically).
    pub fn append_statement_history(&mut self, entry: StatementHistoryEntry) {
        self.statement_history.push(entry);
        sort_and_dedup_statement_history(&mut self.statement_history);
    }

    /// Record a new referee pass. Independent passes on the same logical revision (`claim_hash`
    /// or its read-time `legacy_hash`) are preserved and aggregated conservatively
    /// (`FAIL > GAP > ABSTAIN > PASS`, breaking ties by latest `recorded_at`) so a second opinion can catch
    /// missed defects and never erases an unresolved `GAP`/`FAIL` on an unchanged proof revision.
    #[cfg(test)]
    pub fn record_referee_pass(&mut self, rec: RefereeRecord) {
        self.record_referee_pass_with_context(rec, None, None, None);
    }

    #[cfg(test)]
    pub fn record_referee_pass_with_legacy(
        &mut self,
        rec: RefereeRecord,
        legacy_hash: Option<&str>,
    ) {
        self.record_referee_pass_with_context(rec, legacy_hash, None, None);
    }

    pub fn record_referee_pass_with_context(
        &mut self,
        rec: RefereeRecord,
        legacy_hash: Option<&str>,
        statement_hash: Option<String>,
        git_sha: Option<String>,
    ) {
        // Backfill legacy pre-history receipts BEFORE dropping old-hash entries from `referee`,
        // even when `rec` is a deterministic precheck blocker on a newer hash.
        self.backfill_referee_history_from_current();
        if !rec.is_precheck() {
            self.referee_history.push(RefereeHistoryEntry::from_record(
                &rec,
                statement_hash,
                git_sha,
            ));
            sort_and_dedup_referee_history(&mut self.referee_history);
        }

        let mut passes: Vec<RefereeRecord> = self
            .all_referee_passes()
            .into_iter()
            .filter(|p| {
                let same_claim = p.claim_hash == rec.claim_hash
                    || legacy_hash.is_some_and(|lh| p.claim_hash == lh);
                if !same_claim {
                    return false;
                }
                // When bound check scripts changed since `p`, a fresh blind pass on the updated
                // `(claim_hash, check_file_hashes)` supersedes prior `GAP`/`PASS` passes (so fixing
                // a weak check script can clear `CHECK_AUDIT: FAIL`), while keeping `FAIL` sticky
                // until the card itself changes.
                p.verdict == RefereeVerdict::Fail || p.check_file_hashes == rec.check_file_hashes
            })
            .cloned()
            .collect();

        passes.retain(|p| !p.is_precheck());
        passes.push(rec);
        passes.sort_by_key(|p| p.recorded_at);

        let governing = passes
            .iter()
            .max_by(|a, b| {
                a.verdict
                    .severity()
                    .cmp(&b.verdict.severity())
                    .then_with(|| a.recorded_at.cmp(&b.recorded_at))
            })
            .cloned();

        self.referee = governing;
        if passes.len() > 1 {
            self.referee_passes = passes;
        } else {
            self.referee_passes.clear();
        }
    }
}

// ---------- Derived Epistemic State ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpistemicState {
    Untested,
    Falsified,
    NeedsReferee,
    RefereeGap,
    RefereeAbstain,
    RefereedPass,
    FormalProved,
    HumanVerified,
    Stale,
    Cycle,
    Definition,
    Example,
    DeadEnd,
}

/// Ownership and frontier-blocking semantics of a taint attached to a card.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaintCategory {
    /// Agent-actionable structural or proof defect (blocks frontier & enters Frontier).
    Structural,
    /// Active human red flag on a cited library `SRC` excerpt (pauses downstream Frontier/Swarm;
    /// owned by human in Sign-off queue, never enters agent Frontier).
    SuspectSource,
    /// Passive human paperwork (draft / ocr_unverified excerpt, tampered verified excerpt, or
    /// ScannedPdf without verified excerpt). Does NOT block agent Frontier/Swarm; owned by human
    /// in Sign-off queue.
    HumanSignoff,
    /// Informational provenance caveat (unrefereed_preprint, recalled_unverified, abstract_only).
    Caveat,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaintEntry {
    pub category: TaintCategory,
    pub message: String,
    pub direct: bool,
    /// Upstream `thread/card` slug that originally introduced this taint when `direct == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// `(source_id, excerpt_slug)` when this taint refers to a specific library excerpt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt_ref: Option<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BadgeTone {
    Success,
    Primary,
    Warning,
    Error,
    Muted,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DerivedClaimState {
    pub merkle_hash: String,
    /// Backward-compatible legacy Merkle hash computed with the old `|EX:<status>:<body>` format,
    /// populated only when it differs from `merkle_hash` (i.e. an unverified excerpt is in scope).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_merkle_hash: Option<String>,
    pub short_hash: String,
    pub statement_hash: String,
    pub kind: CardKind,
    pub state: EpistemicState,
    pub label: String,
    pub tone: BadgeTone,
    pub is_clean_green: bool,
    pub taints: Vec<String>,
    #[serde(default)]
    pub taint_entries: Vec<TaintEntry>,
    pub diagnostics: Vec<String>,
    pub referee_current: bool,
    pub referee_stale: bool,
    pub human_current: bool,
    pub human_stale: bool,
    pub referee_gap_waived: bool,
    pub has_passed_falsification: bool,
    pub has_passed_formal: bool,
    pub has_failed_check: bool,
    pub statement_locked: bool,
    pub statement_lock_broken: bool,
    pub check_modified_since_referee: bool,
}

impl DerivedClaimState {
    pub fn matches_receipt_hash(&self, rec_hash: &str) -> bool {
        rec_hash == self.merkle_hash || self.legacy_merkle_hash.as_deref() == Some(rec_hash)
    }

    pub fn has_structural_taint(&self) -> bool {
        self.taint_entries
            .iter()
            .any(|t| t.category == TaintCategory::Structural)
    }

    pub fn has_direct_unwaived_gap(&self) -> bool {
        self.taint_entries.iter().any(|t| {
            t.category == TaintCategory::Structural
                && t.direct
                && t.message == "open referee gap on current hash"
        })
    }

    pub fn has_direct_broken_ref(&self) -> bool {
        self.taint_entries.iter().any(|t| {
            t.category == TaintCategory::Structural
                && t.direct
                && (t.message.starts_with("missing ")
                    || t.message.starts_with("undefined ")
                    || t.message.starts_with("depends on DEAD card:"))
        })
    }

    pub fn has_direct_missing_formal(&self) -> bool {
        self.taint_entries.iter().any(|t| {
            t.category == TaintCategory::Structural
                && t.direct
                && t.message == "formal thread missing passing formal_proof check"
        })
    }

    pub fn has_direct_abstain_note_taint(&self) -> bool {
        self.taint_entries.iter().any(|t| {
            t.category == TaintCategory::Structural
                && t.direct
                && t.message == "referee abstained (sign-off note required)"
        })
    }

    /// True when the card itself has direct open work that an automated cook/referee pass
    /// can resolve (ignoring upstream-only `DEPS` and human `SRC?` sign-off taints).
    pub fn needs_direct_cook_work(&self) -> bool {
        matches!(
            self.state,
            EpistemicState::Untested
                | EpistemicState::NeedsReferee
                | EpistemicState::RefereeGap
                | EpistemicState::Stale
                | EpistemicState::Falsified
        ) || self.has_failed_check
            || self.check_modified_since_referee
            || self.has_direct_unwaived_gap()
            || self.has_direct_missing_formal()
    }

    pub fn has_upstream_structural_taint(&self) -> bool {
        self.taint_entries
            .iter()
            .any(|t| t.category == TaintCategory::Structural && !t.direct)
    }

    pub fn has_suspect_taint(&self) -> bool {
        self.taint_entries
            .iter()
            .any(|t| t.category == TaintCategory::SuspectSource)
    }

    pub fn has_direct_suspect_taint(&self) -> bool {
        self.taint_entries
            .iter()
            .any(|t| t.category == TaintCategory::SuspectSource && t.direct)
    }

    pub fn has_blocking_taint(&self) -> bool {
        self.has_structural_taint() || self.has_suspect_taint()
    }

    #[cfg(test)]
    pub fn has_human_signoff_taint(&self) -> bool {
        self.taint_entries
            .iter()
            .any(|t| t.category == TaintCategory::HumanSignoff)
    }

    pub fn direct_human_signoff_count(&self) -> usize {
        self.taint_entries
            .iter()
            .filter(|t| t.category == TaintCategory::HumanSignoff && t.direct)
            .count()
    }

    pub fn inherited_human_signoff_count(&self) -> usize {
        self.taint_entries
            .iter()
            .filter(|t| t.category == TaintCategory::HumanSignoff && !t.direct)
            .count()
    }

    pub fn direct_caveat_count(&self) -> usize {
        self.taint_entries
            .iter()
            .filter(|t| t.category == TaintCategory::Caveat && t.direct)
            .count()
    }

    pub fn inherited_caveat_count(&self) -> usize {
        self.taint_entries
            .iter()
            .filter(|t| t.category == TaintCategory::Caveat && !t.direct)
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_rec(verdict: RefereeVerdict, reviewer: &str, notes: &str) -> RefereeRecord {
        RefereeRecord {
            verdict,
            claim_hash: "abc1234".into(),
            reviewer: reviewer.into(),
            driver: None,
            model: None,
            model_family: None,
            effort: None,
            notes: notes.into(),
            recorded_at: Utc::now(),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
        }
    }

    #[test]
    fn lead_finding_extracts_precheck_gap_fail_and_manual_notes() {
        let pre = mk_rec(
            RefereeVerdict::Gap,
            "precheck:deterministic",
            "Deterministic pre-check blocked referee run before invoking LLM:\n- [HANDWAVE_PHRASE] Proof uses handwave phrase \"by a standard argument\".\n- [SHORT_PROOF] Proof too short.\nAdditional warnings:\n- [UNLINKED_CONV] Missing macro.",
        );
        assert!(pre.is_precheck());
        let pre_lead = pre.lead_finding(160).unwrap();
        assert!(pre_lead.contains("[HANDWAVE_PHRASE]"));
        assert!(pre_lead.ends_with("(+1 more)"));

        let gap = mk_rec(
            RefereeVerdict::Gap,
            "driver:claude-code",
            "[autocrank guard: demoted PASS -> GAP because GAPS is non-empty]\nOverall clean except Part (3).\nGaps: (1) Descent modulo Δ_L is unproved and omits quotient A_L^× / L^× Δ_L.\nUnused hypotheses: local cocycle.",
        );
        assert!(!gap.is_precheck());
        let gap_lead = gap.lead_finding(160).unwrap();
        assert!(gap_lead.starts_with("(1) Descent modulo Δ_L"));
        assert!(!gap_lead.contains("autocrank guard"));

        let fail = mk_rec(
            RefereeVerdict::Fail,
            "driver:claude-code",
            "Summary line.\nCritical errors: Sign error at σ = -1 invalidates Step 2.\nGaps: Minor notation gap.",
        );
        assert_eq!(
            fail.lead_finding(160).as_deref(),
            Some("Sign error at σ = -1 invalidates Step 2.")
        );

        let manual = mk_rec(
            RefereeVerdict::Gap,
            "qa-seed",
            "Missing explicit verification for $p = 5, 7$ and large $q = 1000000007$.",
        );
        let trunc = manual.lead_finding(58).unwrap();
        // Even number of `$` signs so truncation never leaves an unclosed inline math delimiter.
        assert_eq!(trunc.matches('$').count() % 2, 0);
        assert!(trunc.ends_with('…'));
    }

    #[test]
    fn multi_verdict_referee_passes_aggregate_conservatively_per_hash() {
        let mut ev = EvidenceFile::default();
        let t0 = Utc::now();
        let mut pass1 = mk_rec(RefereeVerdict::Pass, "driver:claude-code", "Clean.");
        pass1.recorded_at = t0;
        pass1.model = Some("sonnet".into());
        pass1.effort = Some("high".into());
        ev.record_referee_pass(pass1);
        assert_eq!(ev.referee.as_ref().unwrap().verdict, RefereeVerdict::Pass);
        assert!(
            ev.referee_passes.is_empty(),
            "single pass avoids duplicate JSON storage"
        );
        assert_eq!(ev.all_referee_passes().len(), 1);

        // Second opinion on same hash finds a GAP -> governing becomes GAP, both passes stored
        let mut gap2 = mk_rec(
            RefereeVerdict::Gap,
            "driver:codex-cli",
            "Gaps: Missing boundary case n=2.",
        );
        gap2.recorded_at = t0 + chrono::Duration::seconds(10);
        gap2.model = Some("o3".into());
        let gap2_hash = gap2.finding_hash();
        ev.record_referee_pass(gap2);
        assert_eq!(ev.referee.as_ref().unwrap().verdict, RefereeVerdict::Gap);
        assert_eq!(ev.referee.as_ref().unwrap().finding_hash(), gap2_hash);
        assert_eq!(ev.referee_passes.len(), 2);

        // Third opinion PASS on the SAME hash NEVER erases the recorded GAP
        let mut pass3 = mk_rec(RefereeVerdict::Pass, "driver:gemini-cli", "Looks fine.");
        pass3.recorded_at = t0 + chrono::Duration::seconds(20);
        ev.record_referee_pass(pass3);
        assert_eq!(ev.referee.as_ref().unwrap().verdict, RefereeVerdict::Gap);
        assert_eq!(ev.referee.as_ref().unwrap().finding_hash(), gap2_hash);
        assert_eq!(ev.referee_passes.len(), 3);

        // Editing the card produces a new claim_hash -> fresh pass list
        let mut new_rev_pass = mk_rec(RefereeVerdict::Pass, "driver:claude-code", "Fixed.");
        new_rev_pass.claim_hash = "def5678".into();
        new_rev_pass.recorded_at = t0 + chrono::Duration::seconds(30);
        ev.record_referee_pass(new_rev_pass);
        assert_eq!(ev.referee.as_ref().unwrap().verdict, RefereeVerdict::Pass);
        assert_eq!(ev.referee.as_ref().unwrap().claim_hash, "def5678");
        assert!(ev.referee_passes.is_empty());

        // Legacy-hash FAIL is NEVER erased by a PASS stamped on canonical hash for the same revision
        let mut ev_leg = EvidenceFile::default();
        let mut fail_leg = mk_rec(
            RefereeVerdict::Fail,
            "driver:claude-code",
            "Counterexample.",
        );
        fail_leg.claim_hash = "legacy_h1".into();
        fail_leg.recorded_at = t0;
        ev_leg.record_referee_pass(fail_leg);
        let mut pass_canon = mk_rec(RefereeVerdict::Pass, "driver:codex-cli", "Looks ok.");
        pass_canon.claim_hash = "canon_h1".into();
        pass_canon.recorded_at = t0 + chrono::Duration::seconds(5);
        ev_leg.record_referee_pass_with_legacy(pass_canon, Some("legacy_h1"));
        assert_eq!(
            ev_leg.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Fail
        );
        assert_eq!(ev_leg.referee_passes.len(), 2);

        // Editing bound check scripts supersedes a prior GAP on the same claim_hash,
        // while keeping FAIL sticky until the card itself changes.
        let mut ev_chk = EvidenceFile::default();
        let mut gap_chk = mk_rec(RefereeVerdict::Gap, "driver:claude-code", "Weak check.");
        gap_chk
            .check_file_hashes
            .insert("c1".into(), "old_h".into());
        ev_chk.record_referee_pass(gap_chk);
        let mut pass_chk = mk_rec(RefereeVerdict::Pass, "driver:codex-cli", "Strong check.");
        pass_chk.recorded_at = t0 + chrono::Duration::seconds(10);
        pass_chk
            .check_file_hashes
            .insert("c1".into(), "new_h".into());
        ev_chk.record_referee_pass(pass_chk);
        assert_eq!(
            ev_chk.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Pass
        );

        let mut fail_chk = mk_rec(RefereeVerdict::Fail, "driver:claude-code", "False claim.");
        fail_chk.recorded_at = t0 + chrono::Duration::seconds(20);
        fail_chk
            .check_file_hashes
            .insert("c1".into(), "new_h".into());
        ev_chk.record_referee_pass(fail_chk);
        let mut pass_after_fail = mk_rec(RefereeVerdict::Pass, "driver:codex-cli", "Missed bug.");
        pass_after_fail.recorded_at = t0 + chrono::Duration::seconds(30);
        pass_after_fail
            .check_file_hashes
            .insert("c1".into(), "newer_h".into());
        ev_chk.record_referee_pass(pass_after_fail);
        assert_eq!(
            ev_chk.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Fail
        );
    }

    #[test]
    fn referee_history_backfills_legacy_excludes_prechecks_and_deserializes() {
        let t0 = Utc::now();
        // Legacy pre-history file with GAP on H1 and empty referee_history.
        let mut legacy_ev = EvidenceFile::default();
        let mut h1_gap = mk_rec(RefereeVerdict::Gap, "driver:claude-code", "Gaps: step 2.");
        h1_gap.claim_hash = "H1".into();
        h1_gap.recorded_at = t0;
        h1_gap.check_file_hashes.insert("c1".into(), "F1".into());
        legacy_ev.referee = Some(h1_gap);
        assert!(legacy_ev.referee_history.is_empty());
        assert!(legacy_ev.has_prior_non_precheck_rejection());

        // Deterministic precheck blocker on H2 must backfill H1 GAP into referee_history
        // BEFORE overwriting ev.referee, and must NEVER append itself to referee_history.
        let mut pre = mk_rec(RefereeVerdict::Gap, "precheck:deterministic", "TODO found");
        pre.claim_hash = "H2".into();
        pre.recorded_at = t0 + chrono::Duration::seconds(10);
        pre.check_file_hashes.insert("c1".into(), "F2".into());
        legacy_ev.record_referee_pass_with_context(pre, None, Some("S2".into()), None);
        assert_eq!(legacy_ev.referee_history.len(), 1);
        assert_eq!(legacy_ev.referee_history[0].claim_hash, "H1");
        assert_eq!(
            legacy_ev.referee_history[0]
                .check_file_hashes
                .get("c1")
                .map(String::as_str),
            Some("F1")
        );

        // Next real pass on H3 appends cleanly without duplicating H1.
        let mut h3_pass = mk_rec(RefereeVerdict::Pass, "driver:claude-code", "Clean.");
        h3_pass.claim_hash = "H3".into();
        h3_pass.recorded_at = t0 + chrono::Duration::seconds(20);
        h3_pass.check_file_hashes.insert("c1".into(), "F2".into());
        legacy_ev.record_referee_pass_with_context(
            h3_pass,
            None,
            Some("S2".into()),
            Some("deadbeef".into()),
        );
        assert_eq!(legacy_ev.referee_history.len(), 2);
        assert_eq!(legacy_ev.referee_history[1].claim_hash, "H3");
        assert_eq!(
            legacy_ev.referee_history[1].statement_hash.as_deref(),
            Some("S2")
        );
        assert_eq!(
            legacy_ev.referee_history[1].git_sha.as_deref(),
            Some("deadbeef")
        );
        assert!(legacy_ev.has_prior_non_precheck_rejection());

        // KNOWN_EVIDENCE_KEYS accepts objects containing only referee_history or statement_history.
        let hist_only: EvidenceFile = serde_json::from_str(r#"{"referee_history":[]}"#).unwrap();
        assert!(hist_only.referee_history.is_empty());
        let stmt_only: EvidenceFile = serde_json::from_str(r#"{"statement_history":[]}"#).unwrap();
        assert!(stmt_only.statement_history.is_empty());

        // Severity ordering: Fail(4) > Gap(3) > Abstain(2) > Pass(1).
        let mut ev_sev = EvidenceFile::default();
        let mut p1 = mk_rec(RefereeVerdict::Pass, "driver:a", "Clean.");
        p1.recorded_at = t0;
        let mut p2 = mk_rec(
            RefereeVerdict::Abstain,
            "driver:b",
            "Abstain reason: Needs external CAS table.",
        );
        p2.recorded_at = t0 + chrono::Duration::seconds(5);
        ev_sev.record_referee_pass(p1);
        ev_sev.record_referee_pass(p2.clone());
        assert_eq!(
            ev_sev.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Abstain
        );
        assert_eq!(
            ev_sev
                .referee
                .as_ref()
                .unwrap()
                .lead_finding(120)
                .as_deref(),
            Some("Needs external CAS table.")
        );
        assert!(ev_sev.has_prior_non_precheck_rejection());

        // GAP beats ABSTAIN so a concrete fixable gap is never masked by a weaker abstention.
        let mut p3 = mk_rec(RefereeVerdict::Gap, "driver:c", "Gaps: missing bound.");
        p3.recorded_at = t0 + chrono::Duration::seconds(10);
        ev_sev.record_referee_pass(p3);
        assert_eq!(
            ev_sev.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Gap
        );
    }
}
