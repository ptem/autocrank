use crate::model::CardKind;
use crate::workspace::{atomic_write_bytes, is_valid_slug, safe_join};
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Reserved pseudo-thread namespace under `.evidence/_manuscripts/` for workspace-level manuscripts.
pub const WORKSPACE_MANUSCRIPT_NAMESPACE: &str = "_workspace";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ManuscriptEngine {
    #[default]
    Tex,
    Typst,
}

impl ManuscriptEngine {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "tex" | "latex" => Some(Self::Tex),
            "typst" | "typ" => Some(Self::Typst),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tex => "tex",
            Self::Typst => "typst",
        }
    }

    pub fn source_filename(self) -> &'static str {
        match self {
            Self::Tex => "paper.tex",
            Self::Typst => "paper.typ",
        }
    }

    pub fn comment_prefix(self) -> &'static str {
        match self {
            Self::Tex => "%",
            Self::Typst => "//",
        }
    }
}

/// Creation-time starting preset for new manuscripts (never persisted in `paper.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ManuscriptStartPreset {
    Notes,
    #[default]
    Paper,
}

impl ManuscriptStartPreset {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "notes" | "note" | "working" => Some(Self::Notes),
            "paper" | "preprint" | "full" | "amsart" => Some(Self::Paper),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Notes => "notes",
            Self::Paper => "paper",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PaperPreset {
    #[default]
    Amsart,
    #[serde(rename = "amsjournal")]
    AmsJournal,
    Article,
    Custom,
}

impl PaperPreset {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "amsart" | "ams" | "arxiv" => Some(Self::Amsart),
            "amsjournal" | "ams-journal" | "journal" => Some(Self::AmsJournal),
            "article" => Some(Self::Article),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Amsart => "amsart",
            Self::AmsJournal => "amsjournal",
            Self::Article => "article",
            Self::Custom => "custom",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Amsart => "AMS preprint (arXiv)",
            Self::AmsJournal => "AMS journal (strict)",
            Self::Article => "Standard article",
            Self::Custom => "Custom preamble",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PaperFontSize {
    #[serde(rename = "10pt")]
    Pt10,
    #[default]
    #[serde(rename = "11pt")]
    Pt11,
    #[serde(rename = "12pt")]
    Pt12,
}

impl PaperFontSize {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "10pt" | "10" => Some(Self::Pt10),
            "11pt" | "11" => Some(Self::Pt11),
            "12pt" | "12" => Some(Self::Pt12),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pt10 => "10pt",
            Self::Pt11 => "11pt",
            Self::Pt12 => "12pt",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum EqNumbering {
    #[default]
    Reqno,
    Leqno,
}

impl EqNumbering {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "reqno" | "right" => Some(Self::Reqno),
            "leqno" | "left" => Some(Self::Leqno),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Reqno => "reqno",
            Self::Leqno => "leqno",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThmNumbering {
    #[default]
    Section,
    Subsection,
    Global,
}

impl ThmNumbering {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "section" => Some(Self::Section),
            "subsection" => Some(Self::Subsection),
            "global" => Some(Self::Global),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Section => "section",
            Self::Subsection => "subsection",
            Self::Global => "global",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BibStyle {
    #[default]
    Amsalpha,
    Amsplain,
    Alpha,
    Plain,
}

impl BibStyle {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "amsalpha" => Some(Self::Amsalpha),
            "amsplain" => Some(Self::Amsplain),
            "alpha" => Some(Self::Alpha),
            "plain" => Some(Self::Plain),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Amsalpha => "amsalpha",
            Self::Amsplain => "amsplain",
            Self::Alpha => "alpha",
            Self::Plain => "plain",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PaperMargins {
    #[default]
    Default,
    #[serde(rename = "1in")]
    In1,
    #[serde(rename = "1.25in")]
    In125,
    #[serde(rename = "0.75in")]
    In075,
}

impl PaperMargins {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "default" => Some(Self::Default),
            "1in" | "1.0in" => Some(Self::In1),
            "1.25in" => Some(Self::In125),
            "0.75in" => Some(Self::In075),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::In1 => "1in",
            Self::In125 => "1.25in",
            Self::In075 => "0.75in",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Preset default",
            Self::In1 => "1 in (6.5 in text)",
            Self::In125 => "1.25 in (6.0 in text)",
            Self::In075 => "0.75 in (7.0 in text)",
        }
    }
}

/// Optional paper formatting overrides layered across Global (`~/.config/autocrank/manuscript.toml`),
/// Project (`project.toml` `[manuscript_format]`), and Per-paper (`paper.toml` `[format]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManuscriptFormatConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<PaperPreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub font_size: Option<PaperFontSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub margins: Option<PaperMargins>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub eq_numbering: Option<EqNumbering>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thm_numbering: Option<ThmNumbering>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bib_style: Option<BibStyle>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_preamble: Option<String>,
}

impl ManuscriptFormatConfig {
    pub fn is_empty(&self) -> bool {
        self.preset.is_none()
            && self.font_size.is_none()
            && self.margins.is_none()
            && self.eq_numbering.is_none()
            && self.thm_numbering.is_none()
            && self.bib_style.is_none()
            && self
                .extra_preamble
                .as_deref()
                .is_none_or(|s| s.trim().is_empty())
    }

    pub fn normalized(&self) -> Self {
        Self {
            preset: self.preset,
            font_size: self.font_size,
            margins: self.margins,
            eq_numbering: self.eq_numbering,
            thm_numbering: self.thm_numbering,
            bib_style: self.bib_style,
            extra_preamble: self
                .extra_preamble
                .as_deref()
                .map(|s| s.replace("\r\n", "\n"))
                .filter(|s| !s.trim().is_empty()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedManuscriptFormat {
    pub preset: PaperPreset,
    pub font_size: PaperFontSize,
    pub margins: PaperMargins,
    pub eq_numbering: EqNumbering,
    pub thm_numbering: ThmNumbering,
    pub bib_style: BibStyle,
    pub extra_preamble: String,
}

impl Default for ResolvedManuscriptFormat {
    fn default() -> Self {
        Self {
            preset: PaperPreset::Amsart,
            font_size: PaperFontSize::Pt11,
            margins: PaperMargins::Default,
            eq_numbering: EqNumbering::Reqno,
            thm_numbering: ThmNumbering::Section,
            bib_style: BibStyle::Amsalpha,
            extra_preamble: String::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CardRenderMode {
    #[default]
    Full,
    Statement,
    Proof,
    Sketch,
    Appendix,
}

impl CardRenderMode {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "full" => Some(Self::Full),
            "statement" => Some(Self::Statement),
            "proof" => Some(Self::Proof),
            "sketch" => Some(Self::Sketch),
            "appendix" => Some(Self::Appendix),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Full => "full",
            Self::Statement => "statement",
            Self::Proof => "proof",
            Self::Sketch => "sketch",
            Self::Appendix => "appendix",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum CardEnvKind {
    #[default]
    Auto,
    Theorem,
    Lemma,
    Proposition,
    Corollary,
    Definition,
    Example,
    Remark,
    Conjecture,
}

impl CardEnvKind {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "theorem" | "thm" => Some(Self::Theorem),
            "lemma" | "lem" => Some(Self::Lemma),
            "proposition" | "prop" => Some(Self::Proposition),
            "corollary" | "cor" => Some(Self::Corollary),
            "definition" | "def" => Some(Self::Definition),
            "example" | "ex" => Some(Self::Example),
            "remark" | "rem" => Some(Self::Remark),
            "conjecture" | "conj" => Some(Self::Conjecture),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Theorem => "theorem",
            Self::Lemma => "lemma",
            Self::Proposition => "proposition",
            Self::Corollary => "corollary",
            Self::Definition => "definition",
            Self::Example => "example",
            Self::Remark => "remark",
            Self::Conjecture => "conjecture",
        }
    }

    pub fn resolve(
        self,
        card_kind: CardKind,
        title: &str,
    ) -> (&'static str, &'static str, &'static str) {
        let eff = match self {
            Self::Auto => match card_kind {
                CardKind::Definition => Self::Definition,
                CardKind::Example => Self::Example,
                CardKind::DeadEnd => Self::Remark,
                CardKind::Claim => {
                    let low = title.to_ascii_lowercase();
                    if low.contains("corollary") {
                        Self::Corollary
                    } else if low.contains("proposition") {
                        Self::Proposition
                    } else if low.contains("conjecture") {
                        Self::Conjecture
                    } else if low.contains("theorem") {
                        Self::Theorem
                    } else {
                        Self::Lemma
                    }
                }
            },
            other => other,
        };
        match eff {
            Self::Theorem | Self::Auto => ("theorem", "Theorem", "THM"),
            Self::Lemma => ("lemma", "Lemma", "LEM"),
            Self::Proposition => ("proposition", "Proposition", "PROP"),
            Self::Corollary => ("corollary", "Corollary", "COR"),
            Self::Definition => ("definition", "Definition", "DEF"),
            Self::Example => ("example", "Example", "EX"),
            Self::Remark => ("remark", "Remark", "REM"),
            Self::Conjecture => ("conjecture", "Conjecture", "CONJ"),
        }
    }
}

fn is_false(v: &bool) -> bool {
    !*v
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PaperItem {
    Card {
        card: String,
        #[serde(default)]
        mode: CardRenderMode,
        #[serde(default)]
        env: CardEnvKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        slot: Option<String>,
        /// Optional display title override (`None` = canonical card title, `Some("")` = omit title).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        display_title: Option<String>,
        /// Unplaced helper cards folded into this theorem's argument (reference-only by default).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        backing: Vec<String>,
    },
    Prose {
        prose: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// When `true`, marks this prose block as standing notation/setup included in downstream
        /// Statement Fidelity and Proof Audit context hashes.
        #[serde(default, skip_serializing_if = "is_false")]
        setup: bool,
    },
}

impl PaperItem {
    pub fn card_slot_id(card: &str, mode: CardRenderMode, slot: Option<&str>) -> String {
        if let Some(s) = slot.map(str::trim).filter(|s| !s.is_empty()) {
            return s.to_string();
        }
        format!("{card}:{}", mode.as_str())
    }

    pub fn effective_slot_id(&self) -> Option<String> {
        match self {
            Self::Card {
                card, mode, slot, ..
            } => Some(Self::card_slot_id(card, *mode, slot.as_deref())),
            Self::Prose { .. } => None,
        }
    }
}

fn default_heading_level() -> u8 {
    1
}

fn is_default_heading_level(level: &u8) -> bool {
    *level <= 1
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperSubsection {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub items: Vec<PaperItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperSection {
    pub id: String,
    pub title: String,
    #[serde(
        default = "default_heading_level",
        skip_serializing_if = "is_default_heading_level"
    )]
    pub level: u8,
    /// When `true`, renders this section (and its nested headings) inside the paper's `\appendix`
    /// block with alphabetic numbering (`A`, `A.1`, ...).
    #[serde(default, skip_serializing_if = "is_false")]
    pub appendix: bool,
    #[serde(default)]
    pub items: Vec<PaperItem>,
    /// Legacy nested subsections (auto-flattened into `level = 2` headings on load).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub subsections: Vec<PaperSubsection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperManifest {
    pub title: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(default)]
    pub engine: ManuscriptEngine,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<ManuscriptFormatConfig>,
    /// Optional fenced prose block ID (conventionally `"abstract"`) rendered as the paper abstract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abstract_prose: Option<String>,
    #[serde(default)]
    pub sections: Vec<PaperSection>,
}

impl PaperManifest {
    pub fn rel_source_path(&self, slug: &str) -> String {
        format!("manuscripts/{slug}/{}", self.engine.source_filename())
    }

    pub fn placed_cards(&self) -> Vec<(String, String, CardRenderMode, CardEnvKind)> {
        let mut out = Vec::new();
        let mut push_item = |item: &PaperItem| {
            if let PaperItem::Card {
                card,
                mode,
                env,
                slot,
                ..
            } = item
            {
                let slot_id = PaperItem::card_slot_id(card, *mode, slot.as_deref());
                out.push((card.clone(), slot_id, *mode, *env));
            }
        };
        for sec in &self.sections {
            for it in &sec.items {
                push_item(it);
            }
            for sub in &sec.subsections {
                for it in &sub.items {
                    push_item(it);
                }
            }
        }
        out
    }

    /// Union of all `backing` card references across every placed slot in document order.
    pub fn backing_cards(&self) -> Vec<String> {
        let mut out = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut collect = |item: &PaperItem| {
            if let PaperItem::Card { backing, .. } = item {
                for b in backing {
                    if seen.insert(b.clone()) {
                        out.push(b.clone());
                    }
                }
            }
        };
        for sec in &self.sections {
            for it in &sec.items {
                collect(it);
            }
            for sub in &sec.subsections {
                for it in &sub.items {
                    collect(it);
                }
            }
        }
        out
    }

    /// Map each placed `card_ref` to the deduplicated union of `backing` refs across its slots.
    pub fn card_backing_map(&self) -> std::collections::BTreeMap<String, Vec<String>> {
        let mut map: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        let mut collect = |item: &PaperItem| {
            if let PaperItem::Card { card, backing, .. } = item {
                let entry = map.entry(card.clone()).or_default();
                for b in backing {
                    if !entry.contains(b) {
                        entry.push(b.clone());
                    }
                }
            }
        };
        for sec in &self.sections {
            for it in &sec.items {
                collect(it);
            }
            for sub in &sec.subsections {
                for it in &sub.items {
                    collect(it);
                }
            }
        }
        map
    }

    pub fn count_blocks(&self) -> (usize, usize, usize) {
        let mut subsecs = 0usize;
        let mut cards = 0usize;
        let mut prose = 0usize;
        for sec in &self.sections {
            if sec.level > 1 {
                subsecs += 1;
            }
            subsecs += sec.subsections.len();
            for it in &sec.items {
                match it {
                    PaperItem::Card { .. } => cards += 1,
                    PaperItem::Prose { .. } => prose += 1,
                }
            }
            for sub in &sec.subsections {
                for it in &sub.items {
                    match it {
                        PaperItem::Card { .. } => cards += 1,
                        PaperItem::Prose { .. } => prose += 1,
                    }
                }
            }
        }
        (subsecs, cards, prose)
    }

    /// Ensure every card placement has a unique slot id (assigning explicit `slot` suffixes on
    /// duplicate `(card, mode)` placements so fences never collide).
    pub fn ensure_unique_slots(&mut self) {
        let mut seen: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
        let mut fix = |item: &mut PaperItem| {
            if let PaperItem::Card {
                card, mode, slot, ..
            } = item
            {
                let base = PaperItem::card_slot_id(card, *mode, slot.as_deref());
                let count = seen.entry(base.clone()).or_insert(0);
                *count += 1;
                if *count > 1 {
                    let mut n = *count;
                    loop {
                        let cand = format!("{base}#{n}");
                        if !seen.contains_key(&cand) {
                            seen.insert(cand.clone(), 1);
                            *slot = Some(cand);
                            break;
                        }
                        n += 1;
                    }
                }
            }
        };
        for sec in &mut self.sections {
            for it in &mut sec.items {
                fix(it);
            }
            for sub in &mut sec.subsections {
                for it in &mut sub.items {
                    fix(it);
                }
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StashedProseEntry {
    pub id: String,
    #[serde(default)]
    pub label: String,
    pub text: String,
    #[serde(default)]
    pub from_section: String,
    pub stashed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProseStashFile {
    #[serde(default)]
    pub entries: Vec<StashedProseEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManuscriptSummary {
    pub slug: String,
    pub title: String,
    pub engine: ManuscriptEngine,
    pub rel_source_path: String,
    pub has_pdf: bool,
    pub section_count: usize,
    pub subsection_count: usize,
    pub card_count: usize,
    pub prose_count: usize,
}

pub fn validate_manuscript_slug(slug: &str) -> Result<()> {
    if !is_valid_slug(slug) || slug.starts_with('_') || slug == "pdf" || slug == "new" {
        bail!(
            "invalid manuscript slug `{slug}` (use lowercase letters, digits, hyphens; cannot start with `_` or be `pdf`/`new`)"
        );
    }
    Ok(())
}

pub fn manuscript_dir(root: &Path, slug: &str) -> Result<PathBuf> {
    validate_manuscript_slug(slug)?;
    safe_join(root, &format!("manuscripts/{slug}"))
}

/// Resolve the source file path corresponding to a manuscript receipt path under `.evidence/`
/// during 3-way Git sync merges. Strictly confines workspace-root resolution to
/// `.evidence/_manuscripts/_workspace/...` so legacy thread receipts always resolve under `threads/<t>/`.
pub(crate) fn resolve_manuscript_receipt_source_path(
    root: &Path,
    receipt_rel: &str,
    rel_ms: &str,
) -> Option<PathBuf> {
    if let Some(after_ms) = receipt_rel.strip_prefix(".evidence/_manuscripts/") {
        let ns = after_ms.split('/').next()?;
        if ns == WORKSPACE_MANUSCRIPT_NAMESPACE {
            return safe_join(root, rel_ms).ok();
        }
        return safe_join(&root.join("threads").join(ns), rel_ms).ok();
    }
    let ts = receipt_rel.strip_prefix(".evidence/")?.split('/').next()?;
    safe_join(&root.join("threads").join(ts), rel_ms).ok()
}

pub fn load_paper_manifest(root: &Path, slug: &str) -> Result<PaperManifest> {
    let dir = manuscript_dir(root, slug)?;
    let path = dir.join("paper.toml");
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed reading manuscript manifest {}", path.display()))?;
    let mut manifest: PaperManifest = toml::from_str(&raw)
        .with_context(|| format!("failed parsing manuscript manifest {}", path.display()))?;
    manifest.normalize_headings();
    Ok(manifest)
}

pub fn save_paper_manifest(root: &Path, slug: &str, manifest: &PaperManifest) -> Result<PathBuf> {
    let dir = manuscript_dir(root, slug)?;
    let path = dir.join("paper.toml");
    let toml_text = toml::to_string_pretty(manifest)?;
    atomic_write_bytes(&path, toml_text.as_bytes())?;
    Ok(path)
}

/// Read a UTF-8 file if present, returning an empty string only when missing (`NotFound`),
/// while propagating any real I/O or UTF-8 decode error.
pub fn read_optional_file(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e).with_context(|| format!("failed to read `{}`", path.display())),
    }
}

pub fn load_prose_stash(root: &Path, slug: &str) -> Result<ProseStashFile> {
    let dir = manuscript_dir(root, slug)?;
    let path = dir.join("stash.toml");
    if !path.is_file() {
        return Ok(ProseStashFile::default());
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed reading prose stash {}", path.display()))?;
    toml::from_str(&raw).with_context(|| format!("failed parsing prose stash {}", path.display()))
}

pub fn save_prose_stash(root: &Path, slug: &str, stash: &ProseStashFile) -> Result<PathBuf> {
    let dir = manuscript_dir(root, slug)?;
    let path = dir.join("stash.toml");
    if stash.entries.is_empty() {
        if path.is_file() {
            fs::remove_file(&path)?;
        }
        return Ok(path);
    }
    let toml_text = toml::to_string_pretty(stash)?;
    atomic_write_bytes(&path, toml_text.as_bytes())?;
    Ok(path)
}

pub fn list_manuscripts(root: &Path) -> Result<Vec<ManuscriptSummary>> {
    let base = root.join("manuscripts");
    if !base.is_dir() {
        return Ok(Vec::new());
    }
    let mut slugs: Vec<String> = Vec::new();
    for entry in fs::read_dir(&base)? {
        let entry = entry?;
        let path = entry.path();
        if !path.is_dir() || !path.join("paper.toml").is_file() {
            continue;
        }
        if let Some(name) = entry.file_name().to_str()
            && validate_manuscript_slug(name).is_ok()
        {
            slugs.push(name.to_string());
        }
    }
    slugs.sort();
    let mut out = Vec::with_capacity(slugs.len());
    for slug in slugs {
        let manifest =
            load_paper_manifest(root, &slug).map_err(|e| anyhow!("manuscript `{slug}`: {e}"))?;
        let dir = base.join(&slug);
        let (subsection_count, card_count, prose_count) = manifest.count_blocks();
        out.push(ManuscriptSummary {
            rel_source_path: manifest.rel_source_path(&slug),
            has_pdf: dir.join("paper.pdf").is_file(),
            section_count: manifest.top_level_section_count(),
            subsection_count,
            card_count,
            prose_count,
            title: manifest.title,
            engine: manifest.engine,
            slug,
        });
    }
    Ok(out)
}
