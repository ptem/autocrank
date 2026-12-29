use crate::model::CardKind;
pub use crate::model::{
    BibStyle, EqNumbering, ManuscriptFormatConfig, PaperFontSize, PaperMargins, PaperPreset,
    ThmNumbering,
};
use crate::workspace::{atomic_write_bytes, is_valid_slug, safe_join};
use anyhow::{Context, Result, anyhow, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Reserved pseudo-thread namespace under `.evidence/_manuscripts/` for workspace-level manuscripts.
pub const WORKSPACE_MANUSCRIPT_NAMESPACE: &str = "_workspace";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum NotationStyle {
    #[default]
    Compact,
    Expanded,
}

impl NotationStyle {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "compact" => Some(Self::Compact),
            "expanded" | "verbose" => Some(Self::Expanded),
            _ => None,
        }
    }
}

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

    pub fn resolve_kind(self, card_kind: CardKind, title: &str) -> Self {
        match self {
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
        }
    }

    pub fn resolve(
        self,
        card_kind: CardKind,
        title: &str,
    ) -> (&'static str, &'static str, &'static str) {
        match self.resolve_kind(card_kind, title) {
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
        /// Forward-compatible unknown TOML fields preserved across saves.
        #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
        extra: BTreeMap<String, toml::Value>,
    },
    Prose {
        prose: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
        /// When `true`, marks this prose block as standing notation/setup included in downstream
        /// Statement Fidelity and Proof Audit context hashes.
        #[serde(default, skip_serializing_if = "is_false")]
        setup: bool,
        /// Forward-compatible unknown TOML fields preserved across saves.
        #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
        extra: BTreeMap<String, toml::Value>,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaperSubsection {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub items: Vec<PaperItem>,
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, toml::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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
    /// Forward-compatible unknown TOML fields preserved across saves.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, toml::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PaperManifest {
    pub title: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub authors: Vec<String>,
    #[serde(default)]
    pub engine: ManuscriptEngine,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<ManuscriptFormatConfig>,
    /// Preamble macro notation mode: `"compact"` (default, emits `tex`/`typst`) or `"expanded"`
    /// (emits `expanded_tex`/`expanded_typst` when present).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notation: Option<NotationStyle>,
    /// Optional fenced prose block ID (conventionally `"abstract"`) rendered as the paper abstract.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abstract_prose: Option<String>,
    #[serde(default)]
    pub sections: Vec<PaperSection>,
    /// Forward-compatible unknown TOML fields preserved across saves.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, toml::Value>,
}

impl PaperManifest {
    pub fn effective_notation(&self) -> NotationStyle {
        self.notation.unwrap_or_default()
    }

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
    crate::fsutil::verify_anchored_dir_chain(root, &format!("manuscripts/{slug}"))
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
        if !crate::fsutil::is_valid_slug(ns) {
            return None;
        }
        return crate::fsutil::safe_join_anchored(root, &format!("threads/{ns}"), rel_ms).ok();
    }
    let ts = receipt_rel.strip_prefix(".evidence/")?.split('/').next()?;
    if !crate::fsutil::is_valid_slug(ts) {
        return None;
    }
    crate::fsutil::safe_join_anchored(root, &format!("threads/{ts}"), rel_ms).ok()
}

pub fn load_paper_manifest(root: &Path, slug: &str) -> Result<PaperManifest> {
    const MAX_MANIFEST_BYTES: u64 = 16 * 1024 * 1024;
    let dir = manuscript_dir(root, slug)?;
    let path = dir.join("paper.toml");
    let raw_bytes = crate::fsutil::read_regular_file_bounded(&path, MAX_MANIFEST_BYTES)
        .with_context(|| format!("failed reading manuscript manifest {}", path.display()))?;
    let raw = String::from_utf8(raw_bytes)
        .with_context(|| format!("manuscript manifest {} is not UTF-8", path.display()))?;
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

/// Read a regular non-symlink UTF-8 file if present, returning an empty string only when missing
/// (`NotFound`), while failing closed on symlinks, oversized files, or UTF-8/I/O errors.
pub fn read_optional_file(path: &Path) -> Result<String> {
    match fs::symlink_metadata(path) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                bail!("refusing symlink or non-regular file `{}`", path.display());
            }
            let bytes = crate::fsutil::read_regular_file_bounded(
                path,
                crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
            )
            .with_context(|| format!("failed to read `{}`", path.display()))?;
            String::from_utf8(bytes)
                .with_context(|| format!("failed to decode UTF-8 in `{}`", path.display()))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(e).with_context(|| format!("failed to stat `{}`", path.display())),
    }
}

pub fn load_prose_stash(root: &Path, slug: &str) -> Result<ProseStashFile> {
    const MAX_STASH_BYTES: u64 = 16 * 1024 * 1024;
    let dir = manuscript_dir(root, slug)?;
    let path = dir.join("stash.toml");
    if fs::symlink_metadata(&path).is_err() {
        return Ok(ProseStashFile::default());
    }
    let raw_bytes = crate::fsutil::read_regular_file_bounded(&path, MAX_STASH_BYTES)
        .with_context(|| format!("failed reading prose stash {}", path.display()))?;
    let raw = String::from_utf8(raw_bytes)
        .with_context(|| format!("prose stash {} is not UTF-8", path.display()))?;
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
    let Ok(base) = crate::fsutil::verify_anchored_dir_chain(root, "manuscripts") else {
        return Ok(Vec::new());
    };
    if !base.is_dir() {
        return Ok(Vec::new());
    }
    let mut slugs: Vec<String> = Vec::new();
    for entry in fs::read_dir(&base)? {
        let entry = entry?;
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() || !ft.is_dir() {
            continue;
        }
        let path = entry.path();
        if fs::symlink_metadata(path.join("paper.toml"))
            .map(|m| !m.file_type().is_symlink() && m.is_file())
            .unwrap_or(false)
            && let Some(name) = entry.file_name().to_str()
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardSyncState {
    Synced,
    CleanUpdate,
    LocalConflict,
    LocalOverride,
    MissingCard,
}

#[derive(Debug, Clone)]
pub struct CardSlotInspection {
    pub slot: String,
    pub card_ref: String,
    pub mode: CardRenderMode,
    pub env: CardEnvKind,
    pub resolved_env: Option<CardEnvKind>,
    pub env_label: String,
    pub display_number: String,
    pub label_key: String,
    pub direct_deps: Vec<String>,
    pub title: String,
    pub display_title: Option<String>,
    pub effective_title: String,
    pub backing: Vec<String>,
    pub state: CardSyncState,
    pub diff_scope: String,
    pub paper_hash: String,
    pub upstream_hash: String,
    pub current_statement_tex: String,
    pub current_proof_tex: String,
    pub fresh_statement_tex: String,
    pub fresh_proof_tex: String,
    pub current_body_raw: String,
    pub raw_wrapper_fallback: bool,
    pub unplaced_wikilinks: Vec<String>,
}
