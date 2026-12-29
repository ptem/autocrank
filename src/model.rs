mod library;
mod manuscript_format;
mod spool;

pub use library::*;
pub use manuscript_format::*;
pub use spool::*;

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
    /// Optional project-wide paper formatting defaults (overrides user global defaults, overridden by paper.toml).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manuscript_format: Option<ManuscriptFormatConfig>,
    /// Optional whole-manuscript Seam Audit char cap (`0` = unlimited; default 700,000).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manuscript_char_cap: Option<usize>,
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
            manuscript_format: None,
            manuscript_char_cap: None,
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

/// Lifecycle status of a research thread in `threads/<slug>/thread.toml`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThreadStatus {
    #[default]
    Active,
    Settled,
    Parked,
}

impl ThreadStatus {
    pub fn label(self) -> &'static str {
        match self {
            ThreadStatus::Active => "active",
            ThreadStatus::Settled => "settled",
            ThreadStatus::Parked => "parked",
        }
    }

    pub fn is_active(&self) -> bool {
        *self == Self::Active
    }

    pub fn tag_suffix(self) -> &'static str {
        match self {
            Self::Active => "",
            Self::Settled => " [SETTLED]",
            Self::Parked => " [PARKED]",
        }
    }
}

impl std::fmt::Display for ThreadStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadConfig {
    pub title: String,
    pub question: String,
    #[serde(default)]
    pub mode: VerificationMode,
    #[serde(default, skip_serializing_if = "ThreadStatus::is_active")]
    pub status: ThreadStatus,
    /// Optional explicit public interface card slugs for downstream threads & context summaries.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exports: Vec<String>,
    /// Optional declared upstream foundation threads (unhashed; guides orientation before card deps exist).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imports: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub runners: BTreeMap<String, Vec<String>>,
    #[serde(default)]
    pub pdf_compiler: Option<Vec<String>>,
    /// Preserve unknown keys across round-trips and 3-way TOML merges.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, toml::Value>,
}

/// Thread- or workspace-scoped notation/symbol entry in `conventions.toml`.
/// Keyed by bare stem (`[symbols.Sht]` -> `\Sht` in TeX/KaTeX, `Sht` in Typst) or legacy slug.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Convention {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub symbol: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub definition: String,
    /// Optional LaTeX macro expansion keyed by the entry's stem (unhashed, e.g. `tex = "\\operatorname{Sht}"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tex: Option<String>,
    /// Optional expanded TeX meaning for a compact shorthand (Merkle-hashed when non-empty).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expanded_tex: Option<String>,
    /// Optional Typst expansion keyed by the entry's stem (unhashed, e.g. `typst = "op(\"Sht\")"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typst: Option<String>,
    /// Optional expanded Typst meaning for a compact shorthand (unhashed, mirrors `expanded_tex`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expanded_typst: Option<String>,
    /// Optional provenance pointer back to the source spool (unhashed, e.g. `"@langlands/Sht"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// Legacy explicit KaTeX macro mapping, e.g. `katex_macro = ["\\cO", "\\mathcal{O}"]`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub katex_macro: Option<(String, String)>,
    /// Optional source-paper notation mapping (unhashed, e.g. `source_notation = "D/E in kott5 §8"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_notation: Option<String>,
    /// Preserve unknown keys across round-trips and 3-way TOML merges.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, toml::Value>,
}

impl Convention {
    /// Resolve the effective TeX/KaTeX macro pair `("\\cmd", "expansion")` for this entry.
    /// Prefers legacy `katex_macro` when set, otherwise derives `("\\<stem>", tex)` when `tex`
    /// is non-empty and `key` is a pure ASCII alphabetic TeX control-sequence stem.
    pub fn effective_tex_macro(&self, key: &str) -> Option<(String, String)> {
        if let Some((ref cmd, ref exp)) = self.katex_macro {
            let c = cmd.trim();
            let e = exp.trim();
            if !c.is_empty() && !e.is_empty() {
                return Some((c.to_string(), e.to_string()));
            }
        }
        let exp = self
            .tex
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        if !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphabetic()) {
            Some((format!("\\{key}"), exp.to_string()))
        } else {
            None
        }
    }

    /// Resolve the effective expanded TeX macro pair `("\\cmd", "expanded_tex")` when both
    /// a base TeX macro and a non-empty `expanded_tex` are defined.
    pub fn effective_expanded_tex_macro(&self, key: &str) -> Option<(String, String)> {
        let (cmd, _) = self.effective_tex_macro(key)?;
        let exp = self
            .expanded_tex
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        Some((cmd, exp.to_string()))
    }

    /// Resolve the effective Typst `#let <stem> = <expansion>` binding when `typst` is set.
    pub fn effective_typst_macro(&self, key: &str) -> Option<(String, String)> {
        let exp = self
            .typst
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        if !key.is_empty()
            && key.bytes().next().is_some_and(|b| b.is_ascii_alphabetic())
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        {
            Some((key.to_string(), exp.to_string()))
        } else {
            None
        }
    }

    /// Resolve the effective expanded Typst binding `("<stem>", "expanded_typst")` when both
    /// `typst` and a non-empty `expanded_typst` are defined.
    pub fn effective_expanded_typst_macro(&self, key: &str) -> Option<(String, String)> {
        let (name, _) = self.effective_typst_macro(key)?;
        let exp = self
            .expanded_typst
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())?;
        Some((name, exp.to_string()))
    }

    /// Human-readable symbol display falling back to `\<stem>` when `symbol` is omitted on a `tex` macro.
    pub fn display_symbol(&self, key: &str) -> String {
        let s = self.symbol.trim();
        if !s.is_empty() {
            return s.to_string();
        }
        if let Some((cmd, _)) = self.effective_tex_macro(key) {
            return cmd;
        }
        key.to_string()
    }

    /// Normalized non-empty `expanded_tex` slice, if present.
    pub fn normalized_expanded_tex(&self) -> Option<&str> {
        self.expanded_tex
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// True when this entry defines only unhashed presentation shorthand (no `symbol`, `definition`,
    /// `expanded_tex`, or `expanded_typst`).
    pub fn is_cosmetic_only(&self) -> bool {
        self.symbol.trim().is_empty()
            && self.definition.trim().is_empty()
            && self.normalized_expanded_tex().is_none()
            && self
                .expanded_typst
                .as_deref()
                .map(str::trim)
                .is_none_or(str::is_empty)
            && (self.tex.is_some() || self.typst.is_some() || self.katex_macro.is_some())
    }

    /// True when all Merkle-relevant fields (`symbol`, `definition`, `source_notation`, `expanded_tex`) match.
    pub fn hashed_fields_match(&self, other: &Self) -> bool {
        fn norm(opt: Option<&str>) -> Option<&str> {
            opt.map(str::trim).filter(|s| !s.is_empty())
        }
        self.symbol.trim() == other.symbol.trim()
            && self.definition.trim() == other.definition.trim()
            && norm(self.source_notation.as_deref()) == norm(other.source_notation.as_deref())
            && self.normalized_expanded_tex() == other.normalized_expanded_tex()
    }

    /// True when all semantic and presentation macro fields match (used by cook integrity drift guards).
    pub fn all_fields_match(&self, other: &Self) -> bool {
        fn norm(opt: Option<&str>) -> Option<&str> {
            opt.map(str::trim).filter(|s| !s.is_empty())
        }
        fn norm_km(opt: Option<&(String, String)>) -> Option<(&str, &str)> {
            opt.map(|(c, e)| (c.trim(), e.trim()))
                .filter(|(c, e)| !c.is_empty() || !e.is_empty())
        }
        self.hashed_fields_match(other)
            && norm(self.tex.as_deref()) == norm(other.tex.as_deref())
            && norm(self.typst.as_deref()) == norm(other.typst.as_deref())
            && norm(self.expanded_typst.as_deref()) == norm(other.expanded_typst.as_deref())
            && norm_km(self.katex_macro.as_ref()) == norm_km(other.katex_macro.as_ref())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ConventionsFile {
    /// Optional standing assumptions for this scope (root or thread).
    /// Thread text appends after workspace root by default unless `replace_root_assumptions = true`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing_assumptions: Option<String>,
    /// Thread-only opt-out: replace workspace-root `standing_assumptions` instead of appending.
    #[serde(default, skip_serializing_if = "is_false")]
    pub replace_root_assumptions: bool,
    /// Optional standing convention defaults (e.g. `frobenius = "geometric"`, `grading = "cohomological"`).
    /// Omitted keys contribute zero bytes to `interface_hash`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub symbols: BTreeMap<String, Convention>,
    /// Preserve unknown keys across round-trips and 3-way TOML merges.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, toml::Value>,
}

impl ConventionsFile {
    pub fn has_ambient_scope(&self) -> bool {
        self.standing_assumptions
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
            || !self.defaults.is_empty()
    }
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

impl CheckSpec {
    /// Content hash of the verification-significant fields of a `[[checks]]` declaration
    /// (`kind`, `path`, `runner`, `target`, `module`, `fresh_checker`; excludes `description`).
    pub fn spec_hash(&self) -> String {
        let mut h = Sha256::new();
        h.update(b"autocrank-check-spec-v1\0");
        h.update(self.kind.label().as_bytes());
        h.update(b"\0");
        h.update(self.path.as_bytes());
        h.update(b"\0");
        h.update(self.runner.as_deref().unwrap_or("").as_bytes());
        h.update(b"\0");
        h.update(self.target.as_deref().unwrap_or("").as_bytes());
        h.update(b"\0");
        h.update(self.module.as_deref().unwrap_or("").as_bytes());
        h.update(b"\0");
        h.update(if self.fresh_checker { b"1" } else { b"0" });
        hex::encode(h.finalize())
    }
}

/// Unhashed human steering priority for Frontier ordering (`high`, `normal`, `low`).
/// Excluded from `merkle_hash`, `statement_hash`, and blind referee prompts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardPriority {
    High,
    Low,
    #[default]
    #[serde(other)]
    Normal,
}

impl CardPriority {
    pub fn rank(self) -> u8 {
        match self {
            CardPriority::High => 0,
            CardPriority::Normal => 1,
            CardPriority::Low => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            CardPriority::High => "high",
            CardPriority::Normal => "normal",
            CardPriority::Low => "low",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "high" | "h" => Some(CardPriority::High),
            "normal" | "n" | "default" => Some(CardPriority::Normal),
            "low" | "l" => Some(CardPriority::Low),
            _ => None,
        }
    }
}

impl PartialOrd for CardPriority {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for CardPriority {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.rank().cmp(&other.rank())
    }
}

impl std::fmt::Display for CardPriority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

fn is_default_priority(p: &CardPriority) -> bool {
    *p == CardPriority::Normal
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClaimFrontmatter {
    pub title: String,
    #[serde(default, skip_serializing_if = "is_default_card_kind")]
    pub kind: CardKind,
    #[serde(default)]
    pub lifecycle: Lifecycle,
    /// Optional unhashed steering priority (`high` | `normal` | `low`).
    #[serde(default, skip_serializing_if = "is_default_priority")]
    pub priority: CardPriority,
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
    /// Optional bound Lean 4 file relative to the thread dir (for `Definition` / helper cards
    /// without a `formal_proof` check; excluded from `merkle_hash`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lean_file: Option<String>,
    /// Optional Lean 4 declarations owned by this card (covering definitions and helper lemmas;
    /// excluded from `merkle_hash`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lean_decls: Vec<String>,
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

impl ClaimDoc {
    /// True for active non-`DeadEnd` cards that participate in queues, portals, and audit guards.
    pub fn is_active_work_card(&self) -> bool {
        self.frontmatter.lifecycle == Lifecycle::Active
            && self.frontmatter.kind != CardKind::DeadEnd
    }
}

#[derive(Debug, Clone)]
pub struct NoteDoc {
    pub slug: String,
    pub raw_text: String,
    pub is_tex: bool,
}

impl NoteDoc {
    pub fn is_typ(&self) -> bool {
        std::path::Path::new(&self.slug)
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("typ"))
    }

    pub fn is_manuscript(&self) -> bool {
        self.is_tex || self.is_typ()
    }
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

/// Structured classification for non-zero bound check exits so environment, syntax,
/// import, or sandbox crashes never masquerade as mathematical counterexamples (`Falsified` / `CX WITNESS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckFailureKind {
    Counterexample,
    RunnerError,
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
    /// Workspace-relative path -> SHA-256 of transitive local Lean imports hashed into
    /// `file_hash` during `formal_proof` runs (empty for standalone `.lean` files and non-Lean checks).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub lean_import_hashes: BTreeMap<String, String>,
    /// SHA-256 of the verification-significant `CheckSpec` fields (`kind`, `path`, `runner`,
    /// `target`, `module`, `fresh_checker`) at execution time so metadata edits stale receipts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spec_hash: Option<String>,
    /// Failure classification on non-zero runs (`counterexample` vs `runner_error`).
    /// `None` for passing runs or non-falsification failures that are not runner crashes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_kind: Option<CheckFailureKind>,
}

impl CheckReceipt {
    /// Effective failure kind for a check receipt, falling back deterministically to
    /// `classify_check_failure` for legacy receipts written before `failure_kind` existed.
    pub fn effective_failure_kind(&self) -> Option<CheckFailureKind> {
        if self.passed {
            return None;
        }
        if let Some(fk) = self.failure_kind {
            return Some(fk);
        }
        classify_check_failure(
            self.kind,
            self.exit_code,
            &self.stdout_tail,
            &self.stderr_tail,
        )
    }

    /// True when a failed check was classified as an environment, syntax, import, or sandbox error
    /// rather than a mathematical counterexample or ordinary check failure.
    pub fn is_runner_error(&self) -> bool {
        !self.passed && self.effective_failure_kind() == Some(CheckFailureKind::RunnerError)
    }
}

/// Conservatively classify a non-zero check exit as `RunnerError` vs `Counterexample`.
///
/// Only marks `RunnerError` when exit status or unindented stderr lines unambiguously indicate
/// a missing binary, signal kill, sandbox failure, CLI/file error, or Python/Sage syntax/import
/// error, preserving full compatibility with existing `assert` / `sys.exit(1)` falsification scripts.
pub fn classify_check_failure(
    kind: CheckKind,
    exit_code: i32,
    stdout: &str,
    stderr: &str,
) -> Option<CheckFailureKind> {
    if exit_code == 0 {
        return None;
    }
    // Explicit line-start witness opt-in: allow leading whitespace on stdout, but require
    // column-0 on stderr so indented Python SyntaxError source-line quotes never false-positive.
    let has_explicit_witness = stdout
        .lines()
        .any(|l| l.trim_start().starts_with("AUTOCRANK_WITNESS:"))
        || stderr.lines().any(|l| l.starts_with("AUTOCRANK_WITNESS:"));
    if has_explicit_witness && kind == CheckKind::Falsification {
        return Some(CheckFailureKind::Counterexample);
    }

    let is_signal_or_exec_err =
        exit_code < 0 || exit_code == 126 || exit_code == 127 || exit_code >= 128;
    let has_sandbox_err = stderr.lines().any(|l| {
        let s = l.trim_start();
        s.starts_with("bwrap:") || s.starts_with("sandbox-exec:")
    });
    if is_signal_or_exec_err || has_sandbox_err {
        return Some(CheckFailureKind::RunnerError);
    }

    // Lean formal_proof checks use dedicated exit codes (3..7); do not reclassify them via Python heuristics.
    if kind == CheckKind::FormalProof {
        return None;
    }

    let is_script_crash = stderr.lines().any(|line| {
        // Exception/diagnostic lines in Python, Sage, bash, and env start at column 0.
        if line.starts_with(' ') || line.starts_with('\t') {
            return false;
        }
        const CRASH_PREFIXES: &[&str] = &[
            "SyntaxError:",
            "IndentationError:",
            "TabError:",
            "ModuleNotFoundError:",
            "ImportError:",
            "PermissionError:",
        ];
        if CRASH_PREFIXES.iter().any(|p| line.starts_with(p)) {
            return true;
        }
        if exit_code == 2
            && (line.contains("can't open file")
                || line.contains("No such file or directory")
                || line.starts_with("usage:"))
        {
            return true;
        }
        false
    });
    if is_script_crash {
        return Some(CheckFailureKind::RunnerError);
    }

    if kind == CheckKind::Falsification {
        Some(CheckFailureKind::Counterexample)
    } else {
        None
    }
}

/// Structured status of one blind-referee sub-check (`PROOF_AUDIT`, `CHECK_AUDIT`,
/// `EXCERPT_COVERAGE`). Stored optionally on `RefereeRecord` so check-script edits can only
/// supersede check-only `GAP` verdicts without ever dropping mathematical proof `GAP`s or `ABSTAIN`s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubcheckStatus {
    Pass,
    Fail,
    Abstain,
    Na,
}

impl SubcheckStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Pass => "PASS",
            Self::Fail => "FAIL",
            Self::Abstain => "ABSTAIN",
            Self::Na => "N/A",
        }
    }
}

/// Bounded record of one sandboxed Python/Sage scratchpad execution during a blind referee pass.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct RefereeEvalRun {
    pub lang: String,
    pub code: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub timed_out: bool,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stdout_tail: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stderr_tail: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sandbox: String,
}

/// Provenance of a persisted `RefereeRecord` indicating how the verdict was obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefereeProvenance {
    /// Produced by an isolated CLI or HTTP blind referee driver via `autocrank referee run`.
    IsolatedCli,
    /// Recorded manually or piped via `autocrank referee record` or the Workbench form.
    Manual,
    /// Emitted deterministically by local mechanical pre-checks before invoking an LLM.
    DeterministicPrecheck,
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
    /// Structured `PROOF_AUDIT` sub-check status when emitted by a blind referee.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof_audit: Option<SubcheckStatus>,
    /// Structured `CHECK_AUDIT` sub-check status when emitted by a blind referee.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_audit: Option<SubcheckStatus>,
    /// Structured `EXCERPT_COVERAGE` sub-check status when emitted by a blind referee.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt_coverage: Option<SubcheckStatus>,
    /// Sandboxed Python/Sage scratchpad executions run during this blind referee pass.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub eval_runs: Vec<RefereeEvalRun>,
    /// Explicit provenance of this referee verdict (`None` on legacy receipts, inferred via `effective_provenance`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance: Option<RefereeProvenance>,
}

/// Canonical reviewer identifier for deterministic pre-check blockers recorded before invoking an LLM.
pub const PRECHECK_REVIEWER_ID: &str = "precheck:deterministic";

impl RefereeRecord {
    /// True when this record was generated by deterministic pre-checks before invoking an LLM.
    pub fn is_precheck(&self) -> bool {
        self.provenance == Some(RefereeProvenance::DeterministicPrecheck)
            || (self.provenance.is_none() && self.reviewer == PRECHECK_REVIEWER_ID)
    }

    /// Effective provenance, inferring cleanly for legacy receipts written before `provenance` existed.
    pub fn effective_provenance(&self) -> RefereeProvenance {
        if let Some(p) = self.provenance {
            return p;
        }
        if self.reviewer == PRECHECK_REVIEWER_ID {
            RefereeProvenance::DeterministicPrecheck
        } else if self.driver.is_some() {
            RefereeProvenance::IsolatedCli
        } else {
            RefereeProvenance::Manual
        }
    }

    /// True iff this `GAP` verdict was solely caused by a failing bound-check audit (`CHECK_AUDIT: FAIL`
    /// while `PROOF_AUDIT` passed or was `N/A`, and `EXCERPT_COVERAGE` did not fail or abstain).
    /// Only check-only `GAP`s may be superseded when bound check scripts change on an unchanged card.
    pub fn is_check_only_gap(&self) -> bool {
        self.verdict == RefereeVerdict::Gap
            && self.check_audit == Some(SubcheckStatus::Fail)
            && matches!(
                self.proof_audit,
                Some(SubcheckStatus::Pass | SubcheckStatus::Na)
            )
            && !matches!(
                self.excerpt_coverage,
                Some(SubcheckStatus::Fail | SubcheckStatus::Abstain)
            )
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
            && !is_none_like(&section)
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
            if !stripped.is_empty() && !is_none_like(stripped) {
                return Some(truncate_finding_text(stripped, max_chars));
            }
        }
        None
    }
}

/// Return true when a verdict finding field or section contains only trivial empty/none markers
/// (`none`, `n/a`, `nil`, `null`, `[]`, `0`, `no`, `none found`, `none detected`, or punctuation).
pub(crate) fn is_none_like(s: &str) -> bool {
    let mut cur = s.trim();
    if let Some(rest) = cur
        .strip_prefix("- ")
        .or_else(|| cur.strip_prefix("* "))
        .or_else(|| cur.strip_prefix("• "))
    {
        cur = rest.trim();
    } else {
        cur = cur.trim_start_matches(['-', '*', '•']).trim();
    }
    let norm = cur
        .trim_matches(|c: char| {
            matches!(
                c,
                '`' | '*' | '_' | '.' | ',' | ';' | '(' | ')' | '[' | ']' | '-' | ' '
            )
        })
        .to_ascii_lowercase();
    norm.is_empty()
        || matches!(
            norm.as_str(),
            "none"
                | "n/a"
                | "na"
                | "nil"
                | "null"
                | "[]"
                | "0"
                | "no"
                | "none found"
                | "none detected"
        )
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

pub(crate) fn truncate_finding_text(input: &str, max_chars: usize) -> String {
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
        if ch == '$' {
            let mut bs = 0usize;
            let mut k = idx;
            while k > 0 && chars[k - 1] == '\\' {
                bs += 1;
                k -= 1;
            }
            if bs.is_multiple_of(2) {
                unescaped_dollars.push(idx);
            }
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_by: Option<String>,
    #[serde(default)]
    pub had_override_warnings: Vec<String>,
    /// Optional SHA-256 fingerprint (`RefereeRecord::finding_hash`) of a specific
    /// `RefereeVerdict::Gap` on this hash explicitly waived by a human with a non-empty `note`.
    /// Never waives `RefereeVerdict::Fail`, failed checks, upstream/source taints, or a newer GAP.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waived_referee_gap_hash: Option<String>,
    /// Additional sorted SHA-256 fingerprints (`RefereeRecord::finding_hash`) when a card holds
    /// multiple distinct concurrent `GAP` passes waived together by a human sign-off.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waived_referee_gap_hashes: Vec<String>,
}

impl HumanSignoff {
    /// True iff this human sign-off explicitly waives the specific `GAP` finding hash `hash`.
    pub fn waives_gap_hash(&self, hash: &str) -> bool {
        self.waived_referee_gap_hash.as_deref() == Some(hash)
            || self.waived_referee_gap_hashes.iter().any(|h| h == hash)
    }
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
    /// Full referee report text retained across revisions (absent on legacy receipts written
    /// before full-history retention; UI falls back cleanly to `summary`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_sha: Option<String>,
    /// SHA-256 of each bound check script at the moment this blind referee pass ran.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub check_file_hashes: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub unanchored_quote: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proof_audit: Option<SubcheckStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_audit: Option<SubcheckStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt_coverage: Option<SubcheckStatus>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub eval_runs: Vec<RefereeEvalRun>,
}

impl RefereeHistoryEntry {
    pub fn is_precheck(&self) -> bool {
        self.reviewer == PRECHECK_REVIEWER_ID
    }

    pub fn from_record(
        rec: &RefereeRecord,
        statement_hash: Option<String>,
        git_sha: Option<String>,
    ) -> Self {
        let summary = rec
            .lead_finding(300)
            .unwrap_or_else(|| truncate_finding_text(rec.notes.trim(), 300));
        let notes = {
            let trimmed = rec.notes.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        };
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
            notes,
            git_sha,
            check_file_hashes: rec.check_file_hashes.clone(),
            unanchored_quote: rec.unanchored_quote,
            proof_audit: rec.proof_audit,
            check_audit: rec.check_audit,
            excerpt_coverage: rec.excerpt_coverage,
            eval_runs: rec.eval_runs.clone(),
        }
    }

    pub fn meta_summary(&self) -> String {
        let mut parts = Vec::new();
        if let Some(ref d) = self.driver {
            parts.push(format!("driver:{d}"));
        } else if !self.reviewer.is_empty() {
            parts.push(self.reviewer.clone());
        }
        if let Some(ref m) = self.model {
            parts.push(m.clone());
        }
        if let Some(ref e) = self.effort {
            parts.push(format!("effort={e}"));
        }
        parts.join(" · ")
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
            .then_with(|| self.notes.cmp(&other.notes))
            .then_with(|| self.check_file_hashes.cmp(&other.check_file_hashes))
            .then_with(|| self.unanchored_quote.cmp(&other.unanchored_quote))
            .then_with(|| self.proof_audit.cmp(&other.proof_audit))
            .then_with(|| self.check_audit.cmp(&other.check_audit))
            .then_with(|| self.excerpt_coverage.cmp(&other.excerpt_coverage))
            .then_with(|| self.eval_runs.cmp(&other.eval_runs))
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

pub const CHECK_FAILURE_TAIL_BYTES: usize = 1200;

/// True when a check spec on `card_kind` is configured as a dead-end counterexample witness (`CX WITNESS`).
pub fn is_dead_end_cx_witness(card_kind: CardKind, check_kind: CheckKind) -> bool {
    card_kind == CardKind::DeadEnd && check_kind == CheckKind::Falsification
}

/// Receipt-aware check: true only when a dead-end falsification receipt actually failed with a
/// mathematical `Counterexample` rather than crashing with a `RunnerError`.
pub fn is_dead_end_cx_witness_receipt(card_kind: CardKind, rec: &CheckReceipt) -> bool {
    is_dead_end_cx_witness(card_kind, rec.kind)
        && !rec.passed
        && rec.effective_failure_kind() == Some(CheckFailureKind::Counterexample)
}

/// Trim whitespace and keep at most the trailing `max_bytes` bytes on a UTF-8 char boundary.
pub fn tail_utf8_bytes(raw: &str, max_bytes: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_string();
    }
    let mut start = trimmed.len() - max_bytes;
    while start < trimmed.len() && !trimmed.is_char_boundary(start) {
        start += 1;
    }
    format!("…{}", &trimmed[start..])
}

/// Combine non-empty check stdout/stderr streams cleanly without leading separator artifacts.
pub fn format_check_output_tails(stdout_tail: &str, stderr_tail: &str) -> Option<String> {
    let out = stdout_tail.trim();
    let err = stderr_tail.trim();
    match (out.is_empty(), err.is_empty()) {
        (true, true) => None,
        (false, true) => Some(out.to_string()),
        (true, false) => Some(err.to_string()),
        (false, false) => Some(format!("{out}\n--- stderr ---\n{err}")),
    }
}

/// Wrap `body` in a CommonMark backtick fence guaranteed to be strictly longer than any
/// consecutive backtick run inside `body`, normalizing `\r\n` to `\n`.
pub fn fence_markdown_block(lang: &str, body: &str) -> String {
    let norm = body.replace("\r\n", "\n");
    let trimmed = norm.trim_end_matches('\n');
    let mut max_run = 0usize;
    let mut cur_run = 0usize;
    for ch in trimmed.chars() {
        if ch == '`' {
            cur_run += 1;
            if cur_run > max_run {
                max_run = cur_run;
            }
        } else {
            cur_run = 0;
        }
    }
    let fence = "`".repeat(max_run.max(2) + 1);
    if trimmed.is_empty() {
        format!("{fence}{lang}\n{fence}")
    } else {
        format!("{fence}{lang}\n{trimmed}\n{fence}")
    }
}

/// Compact append-only record of a failing check run (counterexample, sanity failure, or Lean
/// error) preserved in `.evidence/<t>/<c>.json` so re-running a check never silently erases the
/// failure that motivated a hypothesis or proof change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckFailureEntry {
    pub check_id: String,
    pub kind: CheckKind,
    pub claim_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub statement_hash: Option<String>,
    pub file_hash: String,
    pub exit_code: i32,
    pub ran_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stdout_tail: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stderr_tail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lean_axioms: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_sha: Option<String>,
}

impl CheckFailureEntry {
    pub fn from_receipt(
        rec: &CheckReceipt,
        statement_hash: Option<String>,
        git_sha: Option<String>,
    ) -> Self {
        Self {
            check_id: rec.check_id.clone(),
            kind: rec.kind,
            claim_hash: rec.claim_hash.clone(),
            statement_hash,
            file_hash: rec.file_hash.clone(),
            exit_code: rec.exit_code,
            ran_at: rec.ran_at,
            stdout_tail: tail_utf8_bytes(&rec.stdout_tail, CHECK_FAILURE_TAIL_BYTES),
            stderr_tail: tail_utf8_bytes(&rec.stderr_tail, CHECK_FAILURE_TAIL_BYTES),
            lean_axioms: rec.lean_axioms.clone(),
            git_sha,
        }
    }

    pub fn same_failure_payload(&self, other: &Self) -> bool {
        self.check_id == other.check_id
            && self.kind == other.kind
            && self.claim_hash == other.claim_hash
            && self.file_hash == other.file_hash
            && self.exit_code == other.exit_code
            && self.stdout_tail == other.stdout_tail
            && self.stderr_tail == other.stderr_tail
            && self.lean_axioms == other.lean_axioms
    }

    /// True if this entry represents the same failing run as `rec`, tolerating `claim_hash`
    /// rewriting performed by `restamp_legacy_receipts` when every non-hash run field (including
    /// `ran_at`) matches identically.
    pub fn matches_receipt(&self, rec: &CheckReceipt) -> bool {
        let cand = Self::from_receipt(rec, None, None);
        if self.same_failure_payload(&cand) {
            return true;
        }
        self.check_id == cand.check_id
            && self.kind == cand.kind
            && self.file_hash == cand.file_hash
            && self.exit_code == cand.exit_code
            && self.ran_at == cand.ran_at
            && self.stdout_tail == cand.stdout_tail
            && self.stderr_tail == cand.stderr_tail
            && self.lean_axioms == cand.lean_axioms
    }

    fn cmp_payload_key(&self, other: &Self) -> std::cmp::Ordering {
        self.check_id
            .cmp(&other.check_id)
            .then_with(|| self.kind.label().cmp(other.kind.label()))
            .then_with(|| self.claim_hash.cmp(&other.claim_hash))
            .then_with(|| self.file_hash.cmp(&other.file_hash))
            .then_with(|| self.exit_code.cmp(&other.exit_code))
            .then_with(|| self.stdout_tail.cmp(&other.stdout_tail))
            .then_with(|| self.stderr_tail.cmp(&other.stderr_tail))
            .then_with(|| self.lean_axioms.cmp(&other.lean_axioms))
    }

    pub fn cmp_total(&self, other: &Self) -> std::cmp::Ordering {
        self.ran_at
            .cmp(&other.ran_at)
            .then_with(|| self.cmp_payload_key(other))
            .then_with(|| self.statement_hash.cmp(&other.statement_hash))
            .then_with(|| self.git_sha.cmp(&other.git_sha))
    }
}

pub fn sort_and_dedup_check_failure_history(entries: &mut Vec<CheckFailureEntry>) {
    // Group identical failure payloads together first, ordering the preferred survivor
    // (present statement_hash, present git_sha, earliest ran_at) first within each group.
    entries.sort_by(|a, b| {
        a.cmp_payload_key(b)
            .then_with(|| a.statement_hash.is_none().cmp(&b.statement_hash.is_none()))
            .then_with(|| a.git_sha.is_none().cmp(&b.git_sha.is_none()))
            .then_with(|| a.cmp_total(b))
    });
    entries.dedup_by(|later, earlier| earlier.same_failure_payload(later));
    entries.sort_by(CheckFailureEntry::cmp_total);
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

/// Inspect a card's pinned `locked_lean_signatures` against its frontmatter checks and receipts.
/// Returns `(is_broken, current_state_by_pinned_check_id)` where each entry records
/// `(formal_check_spec_present, current_passing_lean_signature)`.
pub(crate) fn lean_sig_lock_status(
    doc: &ClaimDoc,
    ev: &EvidenceFile,
) -> (bool, BTreeMap<String, (bool, Option<String>)>) {
    let mut broken = false;
    let mut snapshot = BTreeMap::new();
    for (check_id, pinned_sig) in &ev.locked_lean_signatures {
        let spec_present = doc
            .frontmatter
            .checks
            .iter()
            .any(|c| c.id == *check_id && c.kind == CheckKind::FormalProof);
        let has_passing_receipt = spec_present
            && ev
                .checks
                .get(check_id)
                .is_some_and(|rec| rec.kind == CheckKind::FormalProof && rec.passed);
        let cur_sig = if has_passing_receipt {
            ev.checks
                .get(check_id)
                .and_then(|rec| rec.lean_signature.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        } else {
            None
        };
        if !spec_present || (has_passing_receipt && cur_sig.as_deref() != Some(pinned_sig.trim())) {
            broken = true;
        }
        snapshot.insert(check_id.clone(), (spec_present, cur_sig));
    }
    (broken, snapshot)
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct EvidenceFile {
    #[serde(default)]
    pub checks: BTreeMap<String, CheckReceipt>,
    /// Append-only compact history of failing check runs (counterexamples, sanity failures, Lean
    /// errors) preserved across re-runs so overwritten failures are never lost silently.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub check_failure_history: Vec<CheckFailureEntry>,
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
    /// Optional SHA-256 of canonical `interface_hash` (kind, statement, conventions, direct DEF deps)
    /// locked alongside `locked_statement_hash` to catch semantic convention or DEF flips.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked_interface_hash: Option<String>,
    /// Optional map of `formal_proof` check ID -> canonical Lean theorem type signature pinned
    /// when locking the card's statement, so later Lean type weakening breaks the lock deterministically.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub locked_lean_signatures: BTreeMap<String, String>,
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
            check_failure_history: Vec<CheckFailureEntry>,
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
            #[serde(default)]
            locked_interface_hash: Option<String>,
            #[serde(default)]
            locked_lean_signatures: BTreeMap<String, String>,
            #[serde(flatten, default)]
            extra: BTreeMap<String, serde_json::Value>,
        }

        let map = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
        let orig_len = map.len();
        let raw: RawEvidenceFile = serde_json::from_value(serde_json::Value::Object(map))
            .map_err(serde::de::Error::custom)?;
        // Refuse non-empty foreign JSON objects (e.g. ManuscriptVerifyReceipt or typoed fields)
        // that contain zero recognized EvidenceFile keys, while allowing forward-compatible extra
        // fields on genuine EvidenceFile payloads.
        if orig_len > 0 && raw.extra.len() == orig_len {
            return Err(serde::de::Error::custom(
                "unrecognized EvidenceFile JSON object (no known evidence fields present)",
            ));
        }
        Ok(EvidenceFile {
            checks: raw.checks,
            check_failure_history: raw.check_failure_history,
            referee: raw.referee,
            referee_passes: raw.referee_passes,
            referee_history: raw.referee_history,
            statement_history: raw.statement_history,
            human_signoff: raw.human_signoff,
            locked_statement_hash: raw.locked_statement_hash,
            locked_interface_hash: raw.locked_interface_hash,
            locked_lean_signatures: raw.locked_lean_signatures,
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

    /// Persist a new `CheckReceipt` while preserving any overwritten or newly recorded non-`CX WITNESS`
    /// failing run in `check_failure_history` (restamp-aware and payload-deduplicated).
    /// Returns `true` when an existing failing non-`CX WITNESS` receipt for the same `check_id`
    /// was overwritten by a distinct run.
    pub fn record_check_receipt(
        &mut self,
        receipt: CheckReceipt,
        card_kind: CardKind,
        statement_hash: Option<String>,
        git_sha: Option<String>,
    ) -> bool {
        let mut overwrote_prior_failure = false;
        if let Some(prev) = self.checks.get(&receipt.check_id)
            && !prev.passed
            && !is_dead_end_cx_witness_receipt(card_kind, prev)
        {
            let prev_entry = CheckFailureEntry::from_receipt(prev, None, None);
            let new_entry = CheckFailureEntry::from_receipt(&receipt, None, None);
            overwrote_prior_failure =
                receipt.passed || !prev_entry.same_failure_payload(&new_entry);
            if !self
                .check_failure_history
                .iter()
                .any(|e| e.matches_receipt(prev))
            {
                self.check_failure_history.push(prev_entry);
            }
        }
        if !receipt.passed && !is_dead_end_cx_witness_receipt(card_kind, &receipt) {
            self.check_failure_history
                .push(CheckFailureEntry::from_receipt(
                    &receipt,
                    statement_hash,
                    git_sha,
                ));
        }
        if !self.check_failure_history.is_empty() {
            sort_and_dedup_check_failure_history(&mut self.check_failure_history);
        }
        self.checks.insert(receipt.check_id.clone(), receipt);
        overwrote_prior_failure
    }

    /// Record a new referee pass. Independent passes on the same logical revision (`claim_hash`
    /// or its read-time `legacy_hash`) are preserved and aggregated conservatively
    /// (`FAIL > GAP > ABSTAIN > PASS`, breaking ties by latest `recorded_at`) so a second opinion can catch
    /// missed defects and never erases an unresolved `GAP`/`FAIL` on an unchanged proof revision.
    #[cfg(test)]
    pub fn record_referee_pass(&mut self, rec: RefereeRecord) {
        self.record_referee_pass_with_context(rec, &[], None, None);
    }

    #[cfg(test)]
    pub fn record_referee_pass_with_legacy(
        &mut self,
        rec: RefereeRecord,
        legacy_hash: Option<&str>,
    ) {
        let legacies: Vec<&str> = legacy_hash.into_iter().collect();
        self.record_referee_pass_with_context(rec, &legacies, None, None);
    }

    pub fn record_referee_pass_with_context(
        &mut self,
        rec: RefereeRecord,
        legacy_hashes: &[&str],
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
                    || legacy_hashes.contains(&p.claim_hash.as_str());
                if !same_claim {
                    return false;
                }
                // When bound check scripts changed since `p`, a fresh non-precheck pass on the
                // updated `(claim_hash, check_file_hashes)` may supersede ONLY a check-only GAP
                // (`CHECK_AUDIT: FAIL` with passing `PROOF_AUDIT` and non-failing `EXCERPT_COVERAGE`).
                // Mathematical proof GAPs, ABSTAINs, FAILs, and legacy untagged GAPs stay sticky
                // until the card itself changes.
                !(!rec.is_precheck()
                    && p.check_file_hashes != rec.check_file_hashes
                    && p.is_check_only_gap())
            })
            .cloned()
            .collect();

        passes.retain(|p| !p.is_precheck());
        let blocked_by_stricter_or_equal_real_pass = rec.is_precheck()
            && passes
                .iter()
                .any(|p| p.verdict.severity() >= rec.verdict.severity());
        if !blocked_by_stricter_or_equal_real_pass {
            passes.push(rec);
        }
        passes.sort_by_key(|p| p.recorded_at);

        let governing = passes
            .iter()
            .max_by(|a, b| {
                a.verdict
                    .severity()
                    .cmp(&b.verdict.severity())
                    .then_with(|| (!a.is_precheck()).cmp(&!b.is_precheck()))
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
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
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

impl TaintCategory {
    /// Canonical snake_case serialization matching `#[serde(rename_all = "snake_case")]` and
    /// `.spool` / Merkle taint parsers.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Structural => "structural",
            Self::SuspectSource => "suspect_source",
            Self::HumanSignoff => "human_signoff",
            Self::Caveat => "caveat",
        }
    }
}

/// Typed cause of a `TaintEntry`, eliminating fragile English-message prefix parsing across
/// badges, Board glyphs, Frontier routing, cookability gates, and sign-off queues.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaintKind {
    DependencyCycle,
    StatementLockBroken,
    CorruptEvidence,
    DuplicateCheckId,
    BrokenProofFile,
    BrokenReference,
    DeadDep,
    OpenRefereeGap,
    MissingFormalCheck,
    FormalCheckModified,
    CheckModifiedSinceReferee,
    AbstainSignoffNoteRequired,
    UpstreamPending,
    UpstreamStatus,
    SuspectSource,
    InvalidExcerptReceipt,
    ModifiedExcerpt,
    MissingExcerptReceipt,
    UnverifiedExcerpt,
    SourceSignoff,
    SourceCaveat,
    #[default]
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaintEntry {
    pub category: TaintCategory,
    #[serde(default)]
    pub kind: TaintKind,
    pub message: String,
    pub direct: bool,
    /// Upstream `thread/card` slug that originally introduced this taint when `direct == false`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
    /// `(source_id, excerpt_slug)` when this taint refers to a specific library excerpt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub excerpt_ref: Option<(String, String)>,
}

impl TaintEntry {
    /// True when this taint is a direct broken reference (`proof_file`, convention, source,
    /// excerpt, upstream dep, DEAD dep, check/lean path, or duplicate check ID).
    pub fn is_direct_broken_ref(&self) -> bool {
        self.direct
            && self.category == TaintCategory::Structural
            && matches!(
                self.kind,
                TaintKind::BrokenProofFile
                    | TaintKind::BrokenReference
                    | TaintKind::DeadDep
                    | TaintKind::DuplicateCheckId
            )
    }

    /// True when this taint is solely an inherited notice that an upstream claim has not yet
    /// passed refereeing (`Untested`, `Needs referee`, or `Stale (edited)`) rather than a hard
    /// defect (`Falsified`, `Referee gap`, `Referee abstained`, `Cycle`, failed check, or inactive dep).
    pub fn is_upstream_pending_only(&self) -> bool {
        !self.direct
            && self.category == TaintCategory::Structural
            && self.kind == TaintKind::UpstreamPending
    }

    /// Lower values surface first when display lists are truncated (hard defects before soft
    /// caveats and `UpstreamPending` notices).
    pub fn display_priority(&self) -> u8 {
        match self.kind {
            TaintKind::DependencyCycle
            | TaintKind::StatementLockBroken
            | TaintKind::CorruptEvidence
            | TaintKind::DeadDep
            | TaintKind::BrokenReference
            | TaintKind::BrokenProofFile
            | TaintKind::DuplicateCheckId
            | TaintKind::MissingFormalCheck
            | TaintKind::FormalCheckModified
            | TaintKind::CheckModifiedSinceReferee
            | TaintKind::OpenRefereeGap => 0,
            TaintKind::SuspectSource
            | TaintKind::InvalidExcerptReceipt
            | TaintKind::ModifiedExcerpt => 1,
            TaintKind::UpstreamStatus | TaintKind::AbstainSignoffNoteRequired => 2,
            TaintKind::MissingExcerptReceipt
            | TaintKind::UnverifiedExcerpt
            | TaintKind::SourceSignoff
            | TaintKind::SourceCaveat
            | TaintKind::Other => 3,
            TaintKind::UpstreamPending => {
                if self.message == "upstream (further ancestors pending)" {
                    5
                } else {
                    4
                }
            }
        }
    }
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
    /// Backward-compatible legacy Merkle hash (populated only when differing from `merkle_hash`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_merkle_hash: Option<String>,
    /// Additional legacy Merkle hashes when multiple legacy formats differ.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_legacy_hashes: Vec<String>,
    pub short_hash: String,
    pub statement_hash: String,
    /// Relocation-invariant interface hash (kind, statement, conventions, direct DEF deps).
    #[serde(default)]
    pub interface_hash: String,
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
    #[serde(default)]
    pub has_any_passed_check: bool,
    #[serde(default)]
    pub has_cx_witness: bool,
    pub has_failed_check: bool,
    pub statement_locked: bool,
    pub statement_lock_broken: bool,
    pub check_modified_since_referee: bool,
    /// Precomputed `check_id -> file_hash` (including Lean closure) from `evaluate_workspace`.
    #[serde(skip)]
    pub current_check_file_hashes: Option<BTreeMap<String, String>>,
}

/// Canonical severity-ordered primary defect on an active card, shared across Merkle labels,
/// Board glyphs, `blocker_reason`, Frontier triage, and Audit classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrimaryIssue {
    StatementLockBroken,
    Cycle,
    Falsified,
    FailedCheck,
    CorruptEvidence,
    RefereeGap,
    BrokenReference,
    SuspectSource,
    RefereeAbstain,
    CheckModifiedSinceReferee,
    RefereeAbstainNote,
}

impl DerivedClaimState {
    pub fn primary_issue(&self) -> Option<PrimaryIssue> {
        if self.statement_lock_broken {
            Some(PrimaryIssue::StatementLockBroken)
        } else if self.state == EpistemicState::Cycle {
            Some(PrimaryIssue::Cycle)
        } else if self.state == EpistemicState::Falsified {
            Some(PrimaryIssue::Falsified)
        } else if self.has_failed_check {
            Some(PrimaryIssue::FailedCheck)
        } else if self.has_direct_corrupt_evidence() {
            Some(PrimaryIssue::CorruptEvidence)
        } else if self.state == EpistemicState::RefereeGap || self.has_direct_unwaived_gap() {
            Some(PrimaryIssue::RefereeGap)
        } else if self.has_direct_broken_ref() {
            Some(PrimaryIssue::BrokenReference)
        } else if self.has_suspect_taint() {
            Some(PrimaryIssue::SuspectSource)
        } else if self.state == EpistemicState::RefereeAbstain {
            Some(PrimaryIssue::RefereeAbstain)
        } else if self.check_modified_since_referee {
            Some(PrimaryIssue::CheckModifiedSinceReferee)
        } else if self.has_direct_abstain_note_taint() {
            Some(PrimaryIssue::RefereeAbstainNote)
        } else {
            None
        }
    }

    pub fn matches_receipt_hash(&self, rec_hash: &str) -> bool {
        rec_hash == self.merkle_hash
            || self.legacy_merkle_hash.as_deref() == Some(rec_hash)
            || self.extra_legacy_hashes.iter().any(|h| h == rec_hash)
    }

    pub fn all_legacy_hashes(&self) -> Vec<&str> {
        let mut out = Vec::new();
        if let Some(ref lh) = self.legacy_merkle_hash {
            out.push(lh.as_str());
        }
        for h in &self.extra_legacy_hashes {
            if !out.contains(&h.as_str()) {
                out.push(h.as_str());
            }
        }
        out
    }

    /// True when this active card is mathematically ready to be depended on (matching
    /// `frontier::is_upstream_tree_ready`'s self predicate): passed/verified claim or healthy DEF/EX
    /// with zero broken locks, failed checks, or blocking taints.
    pub fn is_ready(&self) -> bool {
        matches!(
            self.state,
            EpistemicState::RefereedPass
                | EpistemicState::FormalProved
                | EpistemicState::HumanVerified
                | EpistemicState::Definition
                | EpistemicState::Example
        ) && !self.statement_lock_broken
            && !self.has_failed_check
            && !self.check_modified_since_referee
            && !self.has_blocking_taint()
    }

    /// Canonical single-source-of-truth blocker reason for settling, thread summaries, and context.
    /// Catches broken locks, cycles, falsified/failed checks, structural taints, open unwaived
    /// referee GAPs/ABSTAINs, suspect sources, and modified bound checks since referee.
    pub fn blocker_reason(&self) -> Option<String> {
        match self.primary_issue() {
            Some(PrimaryIssue::StatementLockBroken) => Some("statement lock broken".into()),
            Some(PrimaryIssue::Cycle) => Some("dependency cycle".into()),
            Some(PrimaryIssue::Falsified | PrimaryIssue::FailedCheck) => {
                Some("failed check or falsified verdict".into())
            }
            Some(PrimaryIssue::CorruptEvidence | PrimaryIssue::BrokenReference) => {
                Some(format!("structural error ({})", self.label))
            }
            Some(PrimaryIssue::RefereeGap) => Some("open referee GAP".into()),
            Some(PrimaryIssue::SuspectSource) => Some("suspect source taint".into()),
            Some(PrimaryIssue::RefereeAbstain) => Some("referee abstained".into()),
            Some(PrimaryIssue::CheckModifiedSinceReferee) => {
                Some("bound check modified since referee".into())
            }
            Some(PrimaryIssue::RefereeAbstainNote) | None => self
                .has_hard_structural_blocker()
                .then(|| format!("structural error ({})", self.label)),
        }
    }

    pub fn is_blocked(&self) -> bool {
        self.blocker_reason().is_some()
    }

    pub fn is_refereed_or_verified(&self) -> bool {
        matches!(
            self.state,
            EpistemicState::RefereedPass
                | EpistemicState::FormalProved
                | EpistemicState::HumanVerified
        )
    }

    pub fn has_structural_taint(&self) -> bool {
        self.taint_entries
            .iter()
            .any(|t| t.category == TaintCategory::Structural)
    }

    /// True when this card carries a hard structural defect (excluding inherited notices that an
    /// upstream claim is merely still pending refereeing).
    pub fn has_hard_structural_blocker(&self) -> bool {
        self.taint_entries
            .iter()
            .any(|t| t.category == TaintCategory::Structural && !t.is_upstream_pending_only())
    }

    pub fn has_direct_corrupt_evidence(&self) -> bool {
        self.taint_entries.iter().any(|t| {
            t.category == TaintCategory::Structural
                && t.direct
                && t.kind == TaintKind::CorruptEvidence
        })
    }

    pub fn has_direct_unwaived_gap(&self) -> bool {
        self.taint_entries.iter().any(|t| {
            t.category == TaintCategory::Structural
                && t.direct
                && t.kind == TaintKind::OpenRefereeGap
        })
    }

    pub fn has_direct_broken_ref(&self) -> bool {
        self.taint_entries
            .iter()
            .any(TaintEntry::is_direct_broken_ref)
    }

    pub fn has_direct_missing_formal(&self) -> bool {
        self.taint_entries.iter().any(|t| {
            t.category == TaintCategory::Structural
                && t.direct
                && t.kind == TaintKind::MissingFormalCheck
        })
    }

    pub fn has_direct_abstain_note_taint(&self) -> bool {
        self.taint_entries.iter().any(|t| {
            t.category == TaintCategory::Structural
                && t.direct
                && t.kind == TaintKind::AbstainSignoffNoteRequired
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

    fn taint_count(&self, category: TaintCategory, direct: bool) -> usize {
        self.taint_entries
            .iter()
            .filter(|t| t.category == category && t.direct == direct)
            .count()
    }

    pub fn direct_human_signoff_count(&self) -> usize {
        self.taint_count(TaintCategory::HumanSignoff, true)
    }

    pub fn inherited_human_signoff_count(&self) -> usize {
        self.taint_count(TaintCategory::HumanSignoff, false)
    }

    pub fn direct_caveat_count(&self) -> usize {
        self.taint_count(TaintCategory::Caveat, true)
    }

    pub fn inherited_caveat_count(&self) -> usize {
        self.taint_count(TaintCategory::Caveat, false)
    }
}

/// Split an already-normalized (`\n`, BOM-stripped) file with `+++` or `---` frontmatter into
/// `(frontmatter_str, body_str, body_line_offset)` where `body_line_offset` is the exact count of
/// preceding newlines so 1-based line numbers inside `body_str` map to 1-based file line numbers.
/// Returns `Ok(None)` when no valid opening delimiter is present, or `Err(delim)` when unterminated.
pub(crate) use crate::fsutil::{strip_frontmatter_block, strip_plus_frontmatter_block};

/// Kind-bound statement hash for `lock-statement`.
/// Keeps `CardKind::Claim` byte-for-byte identical to the v1 statement hash for backward
/// compatibility with existing locked claims while ensuring any `kind` flip (`claim ↔ definition`,
/// `claim ↔ example`, `definition ↔ example`) breaks an active statement lock.
pub fn compute_card_statement_hash(kind: CardKind, statement: &str) -> String {
    let mut payload = String::from("autocrank-statement-v1\n");
    if kind != CardKind::Claim {
        payload.push_str("KIND:");
        payload.push_str(kind.label());
        payload.push('\n');
    }
    payload.push_str(&crate::fsutil::canonicalize_text(statement));
    crate::fsutil::sha256_bytes(payload.as_bytes())
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    /// Inclusive subset of `output_tokens` spent on thinking/reasoning tokens (when reported).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub reasoning_tokens: u64,
}

impl TokenUsage {
    pub fn is_zero(&self) -> bool {
        self.input_tokens == 0
            && self.cache_write_tokens == 0
            && self.cache_read_tokens == 0
            && self.output_tokens == 0
            && self.reasoning_tokens == 0
    }
}

impl std::ops::AddAssign<&TokenUsage> for TokenUsage {
    fn add_assign(&mut self, rhs: &TokenUsage) {
        self.input_tokens = self.input_tokens.saturating_add(rhs.input_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(rhs.cache_write_tokens);
        self.cache_read_tokens = self.cache_read_tokens.saturating_add(rhs.cache_read_tokens);
        self.output_tokens = self.output_tokens.saturating_add(rhs.output_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(rhs.reasoning_tokens);
    }
}

/// Compact, local-only per-invocation run record stored under gitignored `.ledger/runs/*.json`.
/// Captures raw per-request token counts and outcomes with zero dollar-cost assumptions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunLedgerEntry {
    pub schema_version: u32,
    pub run_id: String,
    pub recorded_at: DateTime<Utc>,
    /// e.g. `"referee" | "fix" | "develop" | "falsify" | "manuscript_verify"`
    pub task_type: String,
    pub role: String,
    pub thread: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_hash_before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_hash_after: Option<String>,
    pub driver: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub harness: String,
    #[serde(default)]
    pub requests: Vec<TokenUsage>,
    pub wall_ms: u64,
    pub raw_outcome: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub policy_flags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cook_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated_cost_usd: Option<f64>,
}

impl RunLedgerEntry {
    /// True when the invocation completed with a valid parsed outcome (including valid referee
    /// `GAP`/`FAIL`/`ABSTAIN`, fidelity verdicts, and manuscript `NEEDS_REVISION`), as opposed to
    /// transport/CLI/parse failures.
    pub fn is_success_outcome(&self) -> bool {
        matches!(
            self.raw_outcome.trim().to_ascii_lowercase().as_str(),
            "ok" | "pass"
                | "gap"
                | "fail"
                | "abstain"
                | "unverifiable"
                | "equivalent"
                | "stronger"
                | "weakened"
                | "different"
                | "needs_revision"
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ManuscriptVerdict {
    Pass,
    NeedsRevision,
    Fail,
}

impl std::fmt::Display for ManuscriptVerdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ManuscriptVerdict::Pass => write!(f, "PASS"),
            ManuscriptVerdict::NeedsRevision => write!(f, "NEEDS_REVISION"),
            ManuscriptVerdict::Fail => write!(f, "FAIL"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManuscriptVerifyReceipt {
    pub rel_path: String,
    pub file_hash: String,
    pub verdict: ManuscriptVerdict,
    pub reviewer: String,
    #[serde(default)]
    pub must_fix: Vec<String>,
    #[serde(default)]
    pub ignorable: Vec<String>,
    pub summary: String,
    pub verified_at: DateTime<Utc>,
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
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
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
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

        // Editing bound check scripts supersedes ONLY a check-only GAP (`CHECK_AUDIT: FAIL` with
        // passing `PROOF_AUDIT`), while keeping mathematical proof GAPs, legacy untagged GAPs,
        // ABSTAINs, and FAILs sticky until the card itself changes.
        let mut ev_chk = EvidenceFile::default();
        let mut gap_chk = mk_rec(RefereeVerdict::Gap, "driver:claude-code", "Weak check.");
        gap_chk.proof_audit = Some(SubcheckStatus::Pass);
        gap_chk.check_audit = Some(SubcheckStatus::Fail);
        gap_chk.excerpt_coverage = Some(SubcheckStatus::Na);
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

        // Mathematical proof GAP (PROOF_AUDIT: FAIL) MUST survive bound check edits/additions!
        let mut ev_math_gap = EvidenceFile::default();
        let mut math_gap = mk_rec(RefereeVerdict::Gap, "driver:claude-code", "Missing step 2.");
        math_gap.proof_audit = Some(SubcheckStatus::Fail);
        math_gap.check_audit = Some(SubcheckStatus::Fail);
        math_gap
            .check_file_hashes
            .insert("c1".into(), "old_h".into());
        ev_math_gap.record_referee_pass(math_gap);
        let mut pass_after_chk = mk_rec(RefereeVerdict::Pass, "driver:codex-cli", "Looks ok.");
        pass_after_chk.recorded_at = t0 + chrono::Duration::seconds(10);
        pass_after_chk
            .check_file_hashes
            .insert("c1".into(), "new_h".into());
        ev_math_gap.record_referee_pass(pass_after_chk);
        assert_eq!(
            ev_math_gap.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Gap,
            "mathematical proof GAP must never be erased by editing a bound check script"
        );

        // Legacy untagged GAP and ABSTAIN MUST also survive bound check additions/edits!
        let mut ev_legacy_gap = EvidenceFile::default();
        let leg_gap = mk_rec(RefereeVerdict::Gap, "driver:claude-code", "Legacy gap.");
        ev_legacy_gap.record_referee_pass(leg_gap);
        let mut pass_added_chk = mk_rec(RefereeVerdict::Pass, "driver:codex-cli", "Looks ok.");
        pass_added_chk.recorded_at = t0 + chrono::Duration::seconds(10);
        pass_added_chk
            .check_file_hashes
            .insert("c1".into(), "added_h".into());
        ev_legacy_gap.record_referee_pass(pass_added_chk.clone());
        assert_eq!(
            ev_legacy_gap.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Gap,
            "legacy untagged GAP must survive adding a bound check script"
        );

        let mut ev_abst = EvidenceFile::default();
        let abst = mk_rec(
            RefereeVerdict::Abstain,
            "driver:claude-code",
            "Missing def.",
        );
        ev_abst.record_referee_pass(abst);
        ev_abst.record_referee_pass(pass_added_chk);
        assert_eq!(
            ev_abst.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Abstain,
            "ABSTAIN must survive adding/editing bound check scripts"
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
        legacy_ev.record_referee_pass_with_context(pre, &[], Some("S2".into()), None);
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
            &[],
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

    #[test]
    fn check_failure_history_preserves_dedups_restamps_and_excludes_cx_witness() {
        let t0 = chrono::DateTime::parse_from_rfc3339("2026-04-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let mk_chk = |claim_hash: &str,
                      file_hash: &str,
                      passed: bool,
                      exit_code: i32,
                      out: &str,
                      err: &str,
                      ran_at: DateTime<Utc>| CheckReceipt {
            check_id: "small_cases".into(),
            kind: CheckKind::Falsification,
            claim_hash: claim_hash.into(),
            file_hash: file_hash.into(),
            passed,
            exit_code,
            duration_ms: 12,
            ran_at,
            stdout_tail: out.into(),
            stderr_tail: err.into(),
            lean_axioms: None,
            lean_signature: None,
            lean_import_hashes: BTreeMap::new(),
            spec_hash: None,
            failure_kind: None,
        };

        // 1. Legacy failing receipt (no check_failure_history yet) is backfilled when overwritten by PASS.
        let mut legacy = EvidenceFile::default();
        legacy.checks.insert(
            "small_cases".into(),
            mk_chk("H1", "F1", false, 1, "", "Counterexample n=4", t0),
        );
        let overwrote = legacy.record_check_receipt(
            mk_chk(
                "H2",
                "F1",
                true,
                0,
                "all passed",
                "",
                t0 + chrono::Duration::seconds(30),
            ),
            CardKind::Claim,
            Some("S2".into()),
            None,
        );
        assert!(overwrote);
        assert!(legacy.checks["small_cases"].passed);
        assert_eq!(legacy.check_failure_history.len(), 1);
        assert_eq!(legacy.check_failure_history[0].claim_hash, "H1");
        assert_eq!(
            legacy.check_failure_history[0].stderr_tail,
            "Counterexample n=4"
        );

        // 2. Non-adjacent identical failure payloads collapse while preferring richer metadata.
        let mut ev = EvidenceFile::default();
        let f_a1 = mk_chk("H1", "F1", false, 1, "", "cx n=4", t0);
        let f_b = mk_chk(
            "H1",
            "F2",
            false,
            1,
            "",
            "cx n=6",
            t0 + chrono::Duration::seconds(10),
        );
        let f_a2 = mk_chk(
            "H1",
            "F1",
            false,
            1,
            "",
            "cx n=4",
            t0 + chrono::Duration::seconds(20),
        );
        ev.record_check_receipt(f_a1, CardKind::Claim, None, None);
        ev.record_check_receipt(f_b, CardKind::Claim, Some("S1".into()), None);
        ev.record_check_receipt(
            f_a2,
            CardKind::Claim,
            Some("S1".into()),
            Some("abc1234".into()),
        );
        assert_eq!(ev.check_failure_history.len(), 2);
        let a_entry = ev
            .check_failure_history
            .iter()
            .find(|e| e.stderr_tail == "cx n=4")
            .unwrap();
        assert_eq!(a_entry.statement_hash.as_deref(), Some("S1"));
        assert_eq!(a_entry.git_sha.as_deref(), Some("abc1234"));

        // 3. Restamp simulation: rewriting ev.checks["small_cases"].claim_hash from L -> C must NOT
        // create a ghost duplicate when the next run passes!
        let mut ev_restamp = EvidenceFile::default();
        let leg_fail = mk_chk("LEGACY_L", "F1", false, 1, "", "cx legacy", t0);
        ev_restamp.record_check_receipt(
            leg_fail,
            CardKind::Claim,
            Some("S_L".into()),
            Some("deadbeef".into()),
        );
        assert_eq!(ev_restamp.check_failure_history.len(), 1);
        ev_restamp.checks.get_mut("small_cases").unwrap().claim_hash = "CANON_C".into();
        assert!(
            ev_restamp.check_failure_history[0].matches_receipt(&ev_restamp.checks["small_cases"])
        );
        ev_restamp.record_check_receipt(
            mk_chk(
                "H_NEW",
                "F1",
                true,
                0,
                "ok",
                "",
                t0 + chrono::Duration::seconds(40),
            ),
            CardKind::Claim,
            Some("S_NEW".into()),
            None,
        );
        assert_eq!(
            ev_restamp.check_failure_history.len(),
            1,
            "restamped receipt must not spawn ghost duplicate: {:?}",
            ev_restamp.check_failure_history
        );
        assert_eq!(ev_restamp.check_failure_history[0].claim_hash, "LEGACY_L");

        // 4. DeadEnd + Falsification (CX WITNESS) is excluded from check_failure_history.
        let mut dead_ev = EvidenceFile::default();
        let dead_overwrote = dead_ev.record_check_receipt(
            mk_chk("HD1", "FD1", false, 1, "", "expected witness", t0),
            CardKind::DeadEnd,
            Some("SD1".into()),
            None,
        );
        assert!(!dead_overwrote);
        assert!(dead_ev.check_failure_history.is_empty());

        // 5. KNOWN_EVIDENCE_KEYS accepts check_failure_history-only payloads, and helpers stay safe.
        let only_hist: EvidenceFile =
            serde_json::from_str(r#"{"check_failure_history":[]}"#).unwrap();
        assert!(only_hist.check_failure_history.is_empty());
        assert_eq!(
            format_check_output_tails("", "  Traceback err  ").as_deref(),
            Some("Traceback err")
        );
        assert_eq!(format_check_output_tails("  ", "\n"), None);
        let fenced = fence_markdown_block("text", "line 1\r\n```\r\n## Notes\r\n```");
        assert!(fenced.starts_with("````text\n"));
        assert!(fenced.ends_with("\n````"));
        assert!(!fenced.contains('\r'));
    }

    #[test]
    fn precheck_preserves_real_llm_gap_and_model_helpers_handle_edge_cases() {
        let t0 = Utc::now();
        let mut ev = EvidenceFile::default();
        let mut llm_gap = mk_rec(
            RefereeVerdict::Gap,
            "driver:claude-code",
            "Gaps: Missing compactness bound.",
        );
        llm_gap.recorded_at = t0;
        let orig_finding_hash = llm_gap.finding_hash();
        ev.record_referee_pass(llm_gap);

        // Later deterministic precheck blocker on the same hash MUST NOT displace the real LLM GAP
        // or change its finding_hash() (which would invalidate an active human GAP waiver).
        let mut pre = mk_rec(
            RefereeVerdict::Gap,
            "precheck:deterministic",
            "Deterministic pre-check blocked: short proof.",
        );
        pre.recorded_at = t0 + chrono::Duration::seconds(30);
        ev.record_referee_pass(pre.clone());
        let gov = ev.referee.as_ref().unwrap();
        assert_eq!(gov.reviewer, "driver:claude-code");
        assert_eq!(gov.finding_hash(), orig_finding_hash);
        assert!(ev.referee_passes.is_empty());

        // Real LLM FAIL also resists precheck displacement.
        let mut ev_fail = EvidenceFile::default();
        let mut llm_fail = mk_rec(RefereeVerdict::Fail, "driver:codex-cli", "Counterexample.");
        llm_fail.recorded_at = t0;
        ev_fail.record_referee_pass(llm_fail);
        ev_fail.record_referee_pass(pre.clone());
        assert_eq!(
            ev_fail.referee.as_ref().unwrap().reviewer,
            "driver:codex-cli"
        );
        assert!(ev_fail.referee_passes.is_empty());

        // Against a lower-severity PASS, precheck can still surface as GAP without erasing PASS history.
        let mut ev_pass = EvidenceFile::default();
        let mut llm_pass = mk_rec(RefereeVerdict::Pass, "driver:claude-code", "Clean.");
        llm_pass.recorded_at = t0;
        ev_pass.record_referee_pass(llm_pass);
        ev_pass.record_referee_pass(pre);
        assert_eq!(
            ev_pass.referee.as_ref().unwrap().reviewer,
            "precheck:deterministic"
        );
        assert_eq!(
            ev_pass.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Gap
        );

        // `truncate_finding_text` counts consecutive backslashes (`\\$` is an unescaped `$`).
        let trunc =
            truncate_finding_text("Formula ends with backslash \\\\$x + y + z + w + v$", 38);
        assert!(
            !trunc.contains("x + y"),
            "odd unescaped dollar after \\\\ must truncate before opening $: {trunc}"
        );
        assert!(trunc.ends_with('…'));

        // Empty `{}` parses cleanly; unknown-only JSON is rejected; known + `extra` round-trips.
        let empty_ev: EvidenceFile = serde_json::from_str("{}").unwrap();
        assert!(empty_ev.checks.is_empty() && empty_ev.extra.is_empty());
        assert!(serde_json::from_str::<EvidenceFile>(r#"{"future_field":{"k":42}}"#).is_err());
        let with_extra: EvidenceFile =
            serde_json::from_str(r#"{"checks":{},"future_field":{"k":42}}"#).unwrap();
        assert!(with_extra.extra.contains_key("future_field"));
        let round = serde_json::to_string(&with_extra).unwrap();
        assert!(round.contains("future_field"));

        // `tail_utf8_bytes` never splits multibyte UTF-8 characters.
        let utf8_tail = tail_utf8_bytes("αβγδεζηθ", 7);
        assert!(utf8_tail.starts_with('…'));
        assert!(utf8_tail.strip_prefix('…').unwrap().len() <= 7);
        assert!(utf8_tail.ends_with('θ'));

        // `LibrarySource::downloadable_pdf_url` & `ExcerptFrontmatter` locator helpers.
        let src_pdf = LibrarySource {
            citation: "Paper".into(),
            provenance: SourceProvenance::ExternalRef,
            kind: Some(SourceKind::Paper),
            arxiv_id: None,
            doi: None,
            url: Some("https://example.org/landing".into()),
            pdf_url: Some("https://example.org/paper.pdf".into()),
            identifier: None,
            bibtex: None,
            ref_note: String::new(),
            pdf_blob: None,
            tex_dir: None,
            text_cache: None,
            text_index_pending: false,
            skip_text_index: false,
            transcript: None,
            sha256: None,
            scan_flags: Vec::new(),
            standing_assumptions: None,
            defaults: BTreeMap::new(),
        };
        assert_eq!(
            src_pdf.downloadable_pdf_url(),
            Some("https://example.org/paper.pdf")
        );
        let mut src_html = src_pdf.clone();
        src_html.pdf_url = None;
        assert_eq!(src_html.downloadable_pdf_url(), None);
        let mut src_legacy = src_html.clone();
        src_legacy.kind = None;
        src_legacy.pdf_blob = Some("blobs/legacy.pdf".into());
        assert_eq!(
            src_legacy.downloadable_pdf_url(),
            Some("https://example.org/landing")
        );

        let ex_fm = ExcerptFrontmatter {
            title: "Thm".into(),
            pages: Some("pp. 12-15".into()),
            page_start: None,
            locator: None,
            status: ExcerptStatus::Draft,
            suspect: false,
            erratum: None,
            superseded_by: None,
            context: vec![],
            conventions: vec![],
            standing_assumptions: None,
            defaults: BTreeMap::new(),
        };
        assert_eq!(ex_fm.effective_page_start(), Some(12));
        assert_eq!(ex_fm.display_locator().as_deref(), Some("pp. 12-15"));
        let mut ex_plain_pages = ex_fm.clone();
        ex_plain_pages.pages = Some("12-15".into());
        assert_eq!(
            ex_plain_pages.display_locator().as_deref(),
            Some("p. 12-15")
        );
        let mut ex_loc = ex_fm.clone();
        ex_loc.locator = Some("Tag 004Z".into());
        assert_eq!(
            ex_loc.display_locator().as_deref(),
            Some("Tag 004Z · pp. 12-15")
        );
        ex_loc.pages = None;
        assert_eq!(ex_loc.display_locator().as_deref(), Some("Tag 004Z"));
    }

    #[test]
    fn legacy_evidence_json_without_eval_runs_deserializes_and_omits_empty_field() {
        let frozen_v040_json = r#"{
  "checks": {},
  "referee": {
    "verdict": "PASS",
    "claim_hash": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
    "reviewer": "driver:claude-code",
    "driver": "claude-code",
    "model": "claude-opus-4-6",
    "model_family": "anthropic",
    "effort": "high",
    "notes": "Verified step by step.",
    "recorded_at": "2026-12-20T12:00:00Z",
    "proof_audit": "pass",
    "check_audit": "na",
    "excerpt_coverage": "na"
  },
  "referee_history": [
    {
      "claim_hash": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
      "verdict": "PASS",
      "reviewer": "driver:claude-code",
      "recorded_at": "2026-12-20T12:00:00Z",
      "summary": "Verified step by step."
    }
  ]
}"#;
        let ev: EvidenceFile = serde_json::from_str(frozen_v040_json).unwrap();
        let rec = ev.referee.as_ref().unwrap();
        assert!(rec.eval_runs.is_empty());
        assert!(ev.referee_history[0].eval_runs.is_empty());
        let round = serde_json::to_string(&ev).unwrap();
        assert!(
            !round.contains("eval_runs"),
            "empty eval_runs must be skipped on serialization: {round}"
        );
    }

    #[test]
    fn classify_check_failure_separates_runner_errors_from_counterexamples() {
        // Passing exit -> None.
        assert_eq!(
            classify_check_failure(CheckKind::Falsification, 0, "", ""),
            None
        );
        // Normal assertion / exit(1) falsification -> Counterexample.
        assert_eq!(
            classify_check_failure(
                CheckKind::Falsification,
                1,
                "",
                "Traceback (most recent call last):\n  File \"f.py\", line 3\nAssertionError: x=3\n"
            ),
            Some(CheckFailureKind::Counterexample)
        );
        // Python SyntaxError, ModuleNotFoundError, exit 127, OOM 137, sandbox failure -> RunnerError.
        assert_eq!(
            classify_check_failure(
                CheckKind::Falsification,
                1,
                "",
                "  File \"f.py\", line 1\n    print(\"AUTOCRANK_WITNESS: x=3\"\n          ^\nSyntaxError: '(' was never closed\n"
            ),
            Some(CheckFailureKind::RunnerError),
            "indented Python SyntaxError source line quoting AUTOCRANK_WITNESS must stay RunnerError"
        );
        assert_eq!(
            classify_check_failure(
                CheckKind::Falsification,
                1,
                "",
                "Traceback (most recent call last):\n  File \"f.py\", line 1\nModuleNotFoundError: No module named 'sympy'\n"
            ),
            Some(CheckFailureKind::RunnerError)
        );
        assert_eq!(
            classify_check_failure(CheckKind::Falsification, 127, "", "sage: not found\n"),
            Some(CheckFailureKind::RunnerError)
        );
        assert_eq!(
            classify_check_failure(CheckKind::Falsification, 137, "", ""),
            Some(CheckFailureKind::RunnerError)
        );
        assert_eq!(
            classify_check_failure(
                CheckKind::Falsification,
                1,
                "",
                "bwrap: Creating new namespace failed\n"
            ),
            Some(CheckFailureKind::RunnerError)
        );
        // Explicit line-start witness on stdout overrides generic exit=2.
        assert_eq!(
            classify_check_failure(CheckKind::Falsification, 2, "AUTOCRANK_WITNESS: n=7\n", ""),
            Some(CheckFailureKind::Counterexample)
        );
        // Non-falsification checks never receive Counterexample; Lean exit codes stay None.
        assert_eq!(classify_check_failure(CheckKind::Sanity, 1, "", ""), None);
        assert_eq!(
            classify_check_failure(
                CheckKind::Sanity,
                1,
                "",
                "ModuleNotFoundError: No module named 'flint'\n"
            ),
            Some(CheckFailureKind::RunnerError)
        );
        assert_eq!(
            classify_check_failure(CheckKind::FormalProof, 4, "", "missing module\n"),
            None
        );
        assert_eq!(
            classify_check_failure(CheckKind::FormalProof, 127, "", "lake: not found\n"),
            Some(CheckFailureKind::RunnerError)
        );
    }

    #[test]
    fn frozen_pre_v054_evidence_fixture_loads_with_inferred_provenance_and_gap_waiver() {
        // Frozen on-disk v0.5.3 EvidenceFile JSON lacking `provenance` and `waived_referee_gap_hashes`.
        let frozen_json = r#"{
  "checks": {},
  "referee": {
    "verdict": "GAP",
    "claim_hash": "abc1234567890",
    "reviewer": "manual-hitl",
    "notes": "Minor step needs clarifying.",
    "recorded_at": "2026-04-01T12:00:00Z"
  },
  "referee_passes": [
    {
      "verdict": "GAP",
      "claim_hash": "abc1234567890",
      "reviewer": "manual-hitl",
      "notes": "Minor step needs clarifying.",
      "recorded_at": "2026-04-01T12:00:00Z"
    },
    {
      "verdict": "PASS",
      "claim_hash": "abc1234567890",
      "reviewer": "driver:claude-code",
      "driver": "claude-code",
      "model": "claude-opus-4-6",
      "notes": "Clean.",
      "recorded_at": "2026-04-01T12:05:00Z"
    }
  ],
  "human_signoff": {
    "claim_hash": "abc1234567890",
    "note": "Checked by hand.",
    "signed_at": "2026-04-01T12:10:00Z",
    "had_override_warnings": ["waived referee gap"],
    "waived_referee_gap_hash": "deadbeef"
  }
}"#;
        let ev: EvidenceFile = serde_json::from_str(frozen_json).unwrap();
        let manual_rec = ev.referee.as_ref().unwrap();
        assert_eq!(manual_rec.provenance, None);
        assert_eq!(manual_rec.effective_provenance(), RefereeProvenance::Manual);
        assert_eq!(
            ev.referee_passes[1].effective_provenance(),
            RefereeProvenance::IsolatedCli
        );
        let hs = ev.human_signoff.as_ref().unwrap();
        assert!(hs.waived_referee_gap_hashes.is_empty());
        assert!(hs.waives_gap_hash("deadbeef"));
        assert!(!hs.waives_gap_hash("otherhash"));
    }
}
