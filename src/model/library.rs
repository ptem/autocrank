use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Forward-compatible document category for `library/index.toml` sources.
/// Keeps venue/website specifics (Stacks, Kerodon, Mathlib, LMFDB) in `url`/`identifier`/`citation`
/// so future additions never break deserialization on older binaries during `autocrank sync`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    Arxiv,
    Pdf,
    Book,
    Paper,
    Notes,
    Formal,
    #[serde(other)]
    Reference,
}

impl SourceKind {
    pub fn label(self) -> &'static str {
        match self {
            SourceKind::Arxiv => "arxiv",
            SourceKind::Pdf => "pdf",
            SourceKind::Book => "book",
            SourceKind::Paper => "paper",
            SourceKind::Notes => "notes",
            SourceKind::Formal => "formal",
            SourceKind::Reference => "reference",
        }
    }

    pub fn short_badge(self) -> &'static str {
        match self {
            SourceKind::Arxiv => "ARX",
            SourceKind::Pdf => "PDF",
            SourceKind::Book => "BOOK",
            SourceKind::Paper => "PAP",
            SourceKind::Notes => "NOTE",
            SourceKind::Formal => "FORM",
            SourceKind::Reference => "REF",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "arxiv" => Some(Self::Arxiv),
            "pdf" => Some(Self::Pdf),
            "book" | "textbook" | "monograph" => Some(Self::Book),
            "paper" | "article" | "journal" | "proceedings" => Some(Self::Paper),
            "notes" | "note" | "lecture" | "slides" | "transcript" => Some(Self::Notes),
            "formal" | "mathlib" | "lean" | "coq" | "isabelle" => Some(Self::Formal),
            "reference" | "ref" | "stacks" | "kerodon" | "web" | "misc" => Some(Self::Reference),
            _ => None,
        }
    }
}

/// Typed citation provenance — prevents citation laundering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceProvenance {
    LocalPdf,
    OpenedTex,
    ScannedPdf,
    ExternalRef,
    AbstractOnly,
    UnrefereedPreprint,
    RecalledUnverified,
}

impl SourceProvenance {
    pub fn is_tainted(self) -> bool {
        matches!(
            self,
            SourceProvenance::ScannedPdf
                | SourceProvenance::ExternalRef
                | SourceProvenance::AbstractOnly
                | SourceProvenance::UnrefereedPreprint
                | SourceProvenance::RecalledUnverified
        )
    }

    /// True for tainted sources whose taint represents human excerpt sign-off rather than
    /// a permanent caveat: bare citations require sign-off, while verified `#excerpt` citations clear.
    pub fn clears_with_verified_excerpt(self) -> bool {
        matches!(
            self,
            SourceProvenance::ScannedPdf | SourceProvenance::ExternalRef
        )
    }

    /// True for caveat-level sources (`abstract_only`, `unrefereed_preprint`, `recalled_unverified`)
    /// that stay flagged as caveats even when an excerpt is transcribed and verified.
    pub fn is_caveat_source(self) -> bool {
        self.is_tainted() && !self.clears_with_verified_excerpt()
    }

    pub fn label(self) -> &'static str {
        match self {
            SourceProvenance::LocalPdf => "local_pdf",
            SourceProvenance::OpenedTex => "opened_tex",
            SourceProvenance::ScannedPdf => "scanned_pdf",
            SourceProvenance::ExternalRef => "external_ref",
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<SourceKind>,
    #[serde(default)]
    pub arxiv_id: Option<String>,
    #[serde(default)]
    pub doi: Option<String>,
    /// Canonical human-facing URL (landing page, DOI link, Stacks/Kerodon/Mathlib docs, or legacy PDF URL).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    /// Explicit direct downloadable PDF URL (enables `autocrank source fetch` without probing HTML pages).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdf_url: Option<String>,
    /// Structured external identifier (e.g. ISBN, Stacks/Kerodon tag, Mathlib module/declaration).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identifier: Option<String>,
    /// Optional normalized BibTeX entry preserved for lossless future `.bib` export.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bibtex: Option<String>,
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
    /// True when a PDF was stored without `pdftotext` on `PATH` (provisional `scanned_pdf`
    /// awaiting local indexing via `source fetch --rescan` or reclassification via
    /// `source attach --force`). Excluded from Merkle hashes; defaults to `false` so existing
    /// `--scanned` entries stay protected from OCR indexing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub text_index_pending: bool,
    /// True when explicit `--scanned` suppression was requested on a non-`scanned_pdf` provenance
    /// (such as `unrefereed_preprint`). Excluded from Merkle hashes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub skip_text_index: bool,
    /// Optional git-tracked transcript inside `library/` (e.g. `transcripts/lec1.md`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript: Option<String>,
    #[serde(default)]
    pub sha256: Option<String>,
    /// Soft advisory flags populated during ingestion (hidden/tiny PDF or TeX text, prompt
    /// injection directives, leftover LLM artifacts). Excluded from Merkle hashes and never blocks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scan_flags: Vec<String>,
    /// Optional standing assumptions governing theorems cited from this source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing_assumptions: Option<String>,
    /// Optional standing convention defaults for this source (e.g. `frobenius = "arithmetic"`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, String>,
}

/// True iff `s` is an `http://` or `https://` URL with no ASCII whitespace or control bytes.
pub(crate) fn is_safe_http_url(s: &str) -> bool {
    (s.starts_with("https://") || s.starts_with("http://"))
        && !s.bytes().any(|b| b <= 0x20 || b == 0x7f)
}

impl LibrarySource {
    /// True when `pdftotext` indexing should be suppressed for this source (explicit `--scanned`
    /// or a confirmed `scanned_pdf` without `text_index_pending`).
    pub fn skips_text_index(&self) -> bool {
        self.skip_text_index
            || (self.provenance == SourceProvenance::ScannedPdf && !self.text_index_pending)
    }

    pub fn effective_kind(&self) -> SourceKind {
        if let Some(k) = self.kind {
            return k;
        }
        if self.arxiv_id.is_some() {
            SourceKind::Arxiv
        } else if self.pdf_blob.is_some() || self.pdf_url.is_some() {
            SourceKind::Pdf
        } else {
            SourceKind::Reference
        }
    }

    /// Direct downloadable PDF URL for `autocrank source fetch` / `autocrank sync`.
    /// Falls back to legacy `url` only for pre-`pdf_url` entries (`kind.is_none()` with a PDF blob and no DOI/arXiv ID).
    pub fn downloadable_pdf_url(&self) -> Option<&str> {
        if let Some(u) = self
            .pdf_url
            .as_deref()
            .map(str::trim)
            .filter(|u| is_safe_http_url(u))
        {
            return Some(u);
        }
        if self.kind.is_none()
            && self.pdf_blob.is_some()
            && self.doi.is_none()
            && self.arxiv_id.is_none()
        {
            return self
                .url
                .as_deref()
                .map(str::trim)
                .filter(|u| is_safe_http_url(u));
        }
        None
    }

    /// True iff this source is backed by a local, arXiv, or downloadable PDF blob.
    pub fn expects_pdf_blob(&self) -> bool {
        self.pdf_blob.is_some()
            || self.sha256.is_some()
            || self.arxiv_id.is_some()
            || self.downloadable_pdf_url().is_some()
    }

    /// Relative path inside `library/` where the local PDF blob lives when present or hydrated.
    pub fn effective_pdf_blob(&self, slug: &str) -> Option<String> {
        if let Some(ref rel) = self.pdf_blob {
            return Some(rel.clone());
        }
        if self.expects_pdf_blob() {
            return Some(format!("blobs/{slug}.pdf"));
        }
        None
    }

    /// Validated `http(s)://` URL safe for HTML `<a href>` rendering (blocks `javascript:` and control bytes).
    pub fn safe_web_url(&self) -> Option<&str> {
        self.url
            .as_deref()
            .or(self.pdf_url.as_deref())
            .map(str::trim)
            .filter(|u| is_safe_http_url(u))
    }

    /// Canonical `https://doi.org/<doi>` URL when `doi` is clean.
    pub fn canonical_doi_url(&self) -> Option<String> {
        let raw = self.doi.as_deref()?;
        let clean = crate::identifiers::normalize_doi(raw)?;
        Some(format!("https://doi.org/{clean}"))
    }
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExcerptVerifyReceipt {
    pub source_id: String,
    pub excerpt_slug: String,
    /// SHA-256 of `canonicalize_text(&doc.verbatim_body)` at verification time.
    pub body_hash: String,
    pub method: ExcerptVerifyMethod,
    pub verified_at: DateTime<Utc>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signed_by: Option<String>,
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
    /// Generalized non-page locator (e.g. `"Tag 004Z"`, `"Ch. II, §5"`, `"Nat.prime_def_lt"`, `"14:30"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locator: Option<String>,
    #[serde(default)]
    pub status: ExcerptStatus,
    /// Active human red flag indicating doubt about this external result.
    /// Excluded from `merkle_hash`; pauses downstream Frontier/Swarm until cleared by a human.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub suspect: bool,
    /// Confirmed erratum on the published source statement (orthogonal to verbatim PDF
    /// transcription `status`). Excluded from `merkle_hash`; blocks any active card that
    /// directly cites this excerpt while resolved (0 active citers) errata stay calm in triage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub erratum: Option<String>,
    /// Optional `"thread/card"` reference to an audited project card superseding this erratum.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    /// Excerpt-to-excerpt context links inside `library/` (`"other-slug"` in the same source
    /// or `"other-source#slug"`). Hashed transitively into citing cards and inlined into blind referees.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context: Vec<String>,
    /// Workspace-root shared `conventions.toml` keys translating notation in this excerpt.
    /// Hashed into citing cards and inlined (with `source_notation`) into blind referees.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conventions: Vec<String>,
    /// Optional inline standing assumptions override for this specific excerpt (e.g. mid-paper shift).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standing_assumptions: Option<String>,
    /// Optional inline convention defaults override for this specific excerpt.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub defaults: BTreeMap<String, String>,
}

impl ExcerptFrontmatter {
    pub fn erratum_note(&self) -> Option<&str> {
        self.erratum
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn has_erratum(&self) -> bool {
        self.erratum_note().is_some()
    }

    pub fn superseded_by_card(&self) -> Option<&str> {
        self.superseded_by
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    /// Effective starting PDF page: explicit `page_start` if set (> 0), otherwise the first
    /// positive integer parsed from `pages` (e.g. `"49-50"` -> `Some(49)`, `"13,69"` -> `Some(13)`,
    /// `"p. 17"` -> `Some(17)`), or an explicit `p. N` / `pp. N` token inside `locator`
    /// (e.g. `"§4, Lemma 1, p. 11"` -> `Some(11)`). Never extracts arbitrary digits like theorem or tag numbers.
    pub fn effective_page_start(&self) -> Option<u32> {
        self.page_start.filter(|&p| p > 0).or_else(|| {
            self.pages
                .as_deref()
                .and_then(extract_page_num_from_pages)
                .or_else(|| {
                    self.locator
                        .as_deref()
                        .and_then(extract_explicit_page_num_from_locator)
                })
        })
    }

    /// Unified human-readable location label combining `locator` and `pages`/`page_start`.
    /// Prepends `"p. "` only when `pages` begins with an ASCII digit, and skips repeating
    /// the page suffix when `locator` already mentions `p. N` / `pp. N`.
    pub fn display_locator(&self) -> Option<String> {
        let loc = self
            .locator
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let pg_fmt = self
            .pages
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|p| {
                if p.as_bytes().first().is_some_and(u8::is_ascii_digit) {
                    format!("p. {p}")
                } else {
                    p.to_string()
                }
            });
        match (loc, pg_fmt) {
            (Some(l), Some(p)) => {
                if extract_explicit_page_num_from_locator(l).is_some() {
                    Some(l.to_string())
                } else {
                    Some(format!("{l} · {p}"))
                }
            }
            (Some(l), None) => Some(l.to_string()),
            (None, Some(p)) => Some(p),
            (None, None) => self
                .page_start
                .filter(|&p| p > 0)
                .map(|p| format!("p. {p}")),
        }
    }
}

fn extract_page_num_from_pages(raw: &str) -> Option<u32> {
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
}

/// Yield byte-offset `(start, end)` digit spans for every explicit `p. N` / `pp. N` page reference
/// in `raw`, honoring a non-alphanumeric boundary before `p`/`P`.
pub(crate) fn explicit_page_spans(raw: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    std::iter::from_fn(move || {
        while i < bytes.len() {
            let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
            if prev_ok && matches!(bytes[i], b'p' | b'P') {
                let mut j = i + 1;
                if j < bytes.len() && matches!(bytes[j], b'p' | b'P') {
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'.' {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    let start = j;
                    while j < bytes.len() && bytes[j].is_ascii_digit() {
                        j += 1;
                    }
                    if j > start {
                        i = j;
                        return Some((start, j));
                    }
                }
            }
            i += 1;
        }
        None
    })
}

fn extract_explicit_page_num_from_locator(raw: &str) -> Option<u32> {
    explicit_page_spans(raw).find_map(|(s, e)| raw[s..e].parse::<u32>().ok().filter(|&n| n > 0))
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
