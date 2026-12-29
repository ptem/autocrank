mod edit;
mod erratum;
mod guard;
mod hydrate;
mod ingest;
mod lock;
mod meta;
mod ops;
mod pdf_scan;
mod scan;
mod scan_core;
mod search;
mod tex;

pub use edit::*;
pub use erratum::set_excerpt_erratum;
pub(crate) use erratum::{excerpt_prompt_flag_suffix, format_erratum_taint_message};
pub use guard::{
    ExcerptTransitionStatus, validate_excerpt_transition, validate_library_index_transition,
    validate_sources_provenance_transition,
};
pub use hydrate::*;
pub(crate) use ingest::visit_tar_entries;
pub use ingest::*;
pub use lock::*;
pub use meta::*;
pub use ops::*;
pub use scan::*;
pub use scan_core::*;
pub use search::*;
pub use tex::unwrap_tex_env_for_display;
use tex::*;

pub(crate) use crate::fsutil::safe_join_strict_child;
use crate::fsutil::{
    FenceState, atomic_write_bytes, canonicalize_text, is_h2_heading, is_valid_slug,
    match_h2_keyword, resolve_git_user_name, serialize_toml_frontmatter, sha256_bytes, slugify,
    split_toml_frontmatter_raw, unique_slug_in, write_new_file_exclusive,
};
pub use crate::identifiers::parse_source_ref;
use crate::model::*;
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct LibraryData {
    pub index: LibraryIndex,
    /// Map of `source_id -> (excerpt_slug -> ExcerptDoc)`.
    pub excerpts: BTreeMap<String, BTreeMap<String, ExcerptDoc>>,
    /// Map of `source_id -> (excerpt_slug -> ExcerptVerifyReceipt)` loaded from `.evidence/_excerpts/`.
    pub excerpt_receipts: BTreeMap<String, BTreeMap<String, ExcerptVerifyReceipt>>,
    /// `(source_id, excerpt_slug)` pairs whose `.evidence/_excerpts/` receipt file exists on disk
    /// but failed to parse (kept distinct from absent receipts in legacy repos so we fail closed).
    pub invalid_excerpt_receipts: BTreeSet<(String, String)>,
    pub parse_errors: Vec<String>,
}

/// Effective verification state of a library excerpt, combining frontmatter `status` with
/// `.evidence/_excerpts/` receipt existence, readability, and SHA-256 body match.
/// Strictly orthogonal to `frontmatter.suspect`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveExcerptStatus {
    /// Frontmatter is `verified` and a valid `.evidence/_excerpts/` receipt matches `verbatim_body`.
    Verified,
    /// Frontmatter is `verified` and a valid receipt exists, but its `body_hash` no longer matches.
    ModifiedAfterVerify,
    /// `.evidence/_excerpts/<source>/<slug>.json` exists on disk but failed to parse (fail closed).
    UnreadableReceipt,
    /// Frontmatter is `verified` with no `.evidence/_excerpts/` receipt on disk (fail closed).
    MissingReceipt,
    /// Frontmatter is `ocr_unverified`.
    OcrUnverified,
    /// Frontmatter is `draft`.
    Draft,
    /// Excerpt document does not exist under `library/excerpts/`.
    Missing,
}

impl EffectiveExcerptStatus {
    pub fn is_verified(self) -> bool {
        matches!(self, Self::Verified)
    }

    /// Canonical machine/prompt tag shared across blind referee prompts, context dumps, and audits.
    pub fn prompt_tag(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::ModifiedAfterVerify => "modified_after_verify",
            Self::UnreadableReceipt => "corrupt_receipt",
            Self::MissingReceipt => "missing_receipt",
            Self::OcrUnverified => "ocr_unverified",
            Self::Draft => "draft",
            Self::Missing => "missing",
        }
    }

    /// Concise human-facing badge/tooltip status label.
    pub fn short_label(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::ModifiedAfterVerify => "modified",
            Self::UnreadableReceipt => "invalid receipt",
            Self::MissingReceipt => "missing receipt",
            Self::OcrUnverified => "OCR unverified",
            Self::Draft => "draft",
            Self::Missing => "missing",
        }
    }
}

/// One library excerpt reached during deterministic FIFO `walk_excerpt_bfs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisitedExcerpt {
    pub source_id: String,
    pub excerpt_slug: String,
    pub is_direct: bool,
}

impl LibraryData {
    /// Compute the canonical effective verification state for `source_id#excerpt_slug`.
    pub fn effective_excerpt_status(
        &self,
        source_id: &str,
        excerpt_slug: &str,
    ) -> EffectiveExcerptStatus {
        let Some(ex) = self
            .excerpts
            .get(source_id)
            .and_then(|m| m.get(excerpt_slug))
        else {
            return EffectiveExcerptStatus::Missing;
        };
        if self.has_invalid_excerpt_receipt(source_id, excerpt_slug) {
            return EffectiveExcerptStatus::UnreadableReceipt;
        }
        match ex.frontmatter.status {
            ExcerptStatus::Draft => EffectiveExcerptStatus::Draft,
            ExcerptStatus::OcrUnverified => EffectiveExcerptStatus::OcrUnverified,
            ExcerptStatus::Verified => match self
                .excerpt_receipts
                .get(source_id)
                .and_then(|m| m.get(excerpt_slug))
            {
                Some(rec) if rec.body_hash == excerpt_verify_hash(ex) => {
                    EffectiveExcerptStatus::Verified
                }
                Some(_) => EffectiveExcerptStatus::ModifiedAfterVerify,
                None => EffectiveExcerptStatus::MissingReceipt,
            },
        }
    }

    /// Deterministic FIFO BFS over direct excerpt seeds and their transitive `frontmatter.context`
    /// prerequisites. Excludes any `(source_id, excerpt_slug)` in `skip` (e.g. a card's own
    /// `audited_excerpt`) and includes missing context targets so callers can report them cleanly.
    pub fn walk_excerpt_bfs<I>(&self, seeds: I, skip: Option<(&str, &str)>) -> Vec<VisitedExcerpt>
    where
        I: IntoIterator<Item = (String, String)>,
    {
        let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
        if let Some((ss, se)) = skip {
            seen.insert((ss.to_string(), se.to_string()));
        }
        let mut queue: std::collections::VecDeque<VisitedExcerpt> =
            std::collections::VecDeque::new();
        for (sid, slug) in seeds {
            if seen.insert((sid.clone(), slug.clone())) {
                queue.push_back(VisitedExcerpt {
                    source_id: sid,
                    excerpt_slug: slug,
                    is_direct: true,
                });
            }
        }
        let mut out = Vec::new();
        while let Some(item) = queue.pop_front() {
            if let Some(doc) = self
                .excerpts
                .get(&item.source_id)
                .and_then(|m| m.get(&item.excerpt_slug))
            {
                for raw_ctx in &doc.frontmatter.context {
                    let (csid, cex) = resolve_excerpt_context_ref(&item.source_id, raw_ctx);
                    if seen.insert((csid.to_string(), cex.to_string())) {
                        queue.push_back(VisitedExcerpt {
                            source_id: csid.to_string(),
                            excerpt_slug: cex.to_string(),
                            is_direct: false,
                        });
                    }
                }
            }
            out.push(item);
        }
        out
    }

    /// True iff `.evidence/_excerpts/<source_id>/<excerpt_slug>.json` exists on disk but failed to parse.
    pub fn has_invalid_excerpt_receipt(&self, source_id: &str, excerpt_slug: &str) -> bool {
        self.invalid_excerpt_receipts
            .contains(&(source_id.to_string(), excerpt_slug.to_string()))
    }

    /// True iff frontmatter says `status = "verified"` and no `.evidence/_excerpts/` receipt
    /// exists on disk (neither valid nor corrupt). Treated as unverified (fail closed).
    pub fn has_missing_excerpt_receipt(&self, source_id: &str, excerpt_slug: &str) -> bool {
        self.effective_excerpt_status(source_id, excerpt_slug)
            == EffectiveExcerptStatus::MissingReceipt
    }

    /// Count excerpts whose frontmatter says `status = "verified"` without an `.evidence/_excerpts/` receipt.
    pub fn unreceipted_verified_count(&self) -> usize {
        let mut n = 0usize;
        for (src_id, ex_map) in &self.excerpts {
            for ex_slug in ex_map.keys() {
                if self.has_missing_excerpt_receipt(src_id, ex_slug) {
                    n += 1;
                }
            }
        }
        n
    }

    /// True iff `source_id#excerpt_slug` is effectively verified:
    /// `frontmatter.status == Verified`, an active `.evidence/_excerpts/` receipt exists and
    /// parses cleanly, AND its `body_hash` still matches `sha256(canonicalize_text(&doc.verbatim_body))`.
    pub fn is_excerpt_verified(&self, source_id: &str, excerpt_slug: &str) -> bool {
        self.effective_excerpt_status(source_id, excerpt_slug)
            .is_verified()
    }

    /// Return the next unverified, non-suspect `(source_id, excerpt_slug)` in deterministic sorted
    /// order after `(cur_sid, cur_ex)`, wrapping around from the top and never returning
    /// `(cur_sid, cur_ex)`. Skipping `suspect = true` keeps `Verify & next` aligned with the
    /// Library `Todo` queue instead of jumping onto flagged suspect excerpts.
    pub fn next_unverified_excerpt(&self, cur_sid: &str, cur_ex: &str) -> Option<(String, String)> {
        let mut first_before: Option<(String, String)> = None;
        let cur_key = (cur_sid, cur_ex);
        for (sid, ex_map) in &self.excerpts {
            for (ex_slug, doc) in ex_map {
                let key = (sid.as_str(), ex_slug.as_str());
                if key == cur_key
                    || doc.frontmatter.suspect
                    || doc.frontmatter.has_erratum()
                    || self.is_excerpt_verified(sid, ex_slug)
                {
                    continue;
                }
                if key > cur_key {
                    return Some((sid.clone(), ex_slug.clone()));
                }
                if first_before.is_none() {
                    first_before = Some((sid.clone(), ex_slug.clone()));
                }
            }
        }
        first_before
    }

    /// True iff frontmatter says `status = "verified"` but the `.evidence/_excerpts/` receipt
    /// hash does not match the current `verbatim_body` (post-verification edit / tamper).
    #[cfg(test)]
    pub fn is_excerpt_receipt_stale(&self, source_id: &str, excerpt_slug: &str) -> bool {
        self.effective_excerpt_status(source_id, excerpt_slug)
            == EffectiveExcerptStatus::ModifiedAfterVerify
    }
}

/// SHA-256 of canonicalized `verbatim_body` for `.evidence/_excerpts/` receipt binding.
pub fn excerpt_body_hash(verbatim_body: &str) -> String {
    sha256_bytes(canonicalize_text(verbatim_body).as_bytes())
}

/// Content-bound hash for an excerpt verification receipt.
/// Equals `excerpt_body_hash(verbatim_body)` when no inline `standing_assumptions` or
/// `[defaults]` overrides are set (preserving full compatibility with existing receipts), and
/// binds inline scope overrides when present so verified excerpts cannot silently drift.
pub fn excerpt_verify_hash_parts(fm: &ExcerptFrontmatter, verbatim_body: &str) -> String {
    let inline_scope = crate::conventions::resolve_excerpt_ambient_scope(None, fm);
    if inline_scope.is_empty() {
        return excerpt_body_hash(verbatim_body);
    }
    let mut hasher = sha2::Sha256::new();
    use sha2::Digest;
    hasher.update(canonicalize_text(verbatim_body).as_bytes());
    crate::conventions::hash_ambient_scope_into(&inline_scope, "EX_INLINE_", &mut hasher);
    hex::encode(hasher.finalize())
}

pub fn excerpt_verify_hash(doc: &ExcerptDoc) -> String {
    excerpt_verify_hash_parts(&doc.frontmatter, &doc.verbatim_body)
}

/// Resolve an excerpt `context` entry (`"other-slug"` in same source or `"other-src#slug"`).
pub fn resolve_excerpt_context_ref<'a>(
    default_source: &'a str,
    raw_ref: &'a str,
) -> (&'a str, &'a str) {
    match parse_source_ref(raw_ref) {
        (src, Some(ex)) => (src, ex),
        (slug, None) => (default_source, slug),
    }
}

/// Partition an excerpt markdown body into `(verbatim_body, notes_section)`.
/// Everything under a top-level `## Notes` heading (outside CommonMark fenced code blocks,
/// indented by at most 3 spaces, matching `Notes` on a word boundary) is excluded from hashing,
/// receipt binding, `.tex` matching, and blind referee prompts; any subsequent unfenced non-Notes
/// top-level `## ` heading resumes verbatim.
pub fn split_excerpt_body(body: &str) -> (String, String) {
    let mut verbatim = Vec::new();
    let mut notes = Vec::new();
    let mut in_notes = false;
    let mut fence = FenceState::default();
    for line in body.lines() {
        if !fence.step(line) {
            if match_h2_keyword(line, &["notes"]).is_some() {
                in_notes = true;
                continue;
            } else if in_notes && is_h2_heading(line) {
                in_notes = false;
            }
        }
        if in_notes {
            notes.push(line);
        } else {
            verbatim.push(line);
        }
    }
    (
        verbatim.join("\n").trim().to_string(),
        notes.join("\n").trim().to_string(),
    )
}

pub fn parse_excerpt_doc(raw: &str) -> Result<ExcerptDoc> {
    let (fm, body) = split_excerpt_frontmatter(raw)?;
    let (verbatim_body, notes_section) = split_excerpt_body(&body);
    Ok(ExcerptDoc {
        raw_text: raw.to_string(),
        frontmatter: fm,
        body,
        verbatim_body,
        notes_section,
    })
}

pub fn split_excerpt_frontmatter(raw: &str) -> Result<(ExcerptFrontmatter, String)> {
    let (fm_str, body) = split_toml_frontmatter_raw(raw, "excerpt")?;
    let fm: ExcerptFrontmatter =
        toml::from_str(&fm_str).context("invalid excerpt frontmatter TOML")?;
    Ok((fm, body))
}

/// Validate that `rel` is a normalized relative path residing strictly inside `<allowed_dir>/...`
/// (rejecting absolute paths, `..`, `<allowed_dir>` itself, or paths pointing into sibling dirs).
pub(crate) fn validate_library_subpath(rel: &str, allowed_dir: &str) -> Result<String> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        bail!("invalid library path `{rel}`: must be relative under `{allowed_dir}/`");
    }
    let mut normals: Vec<String> = Vec::new();
    for comp in rel_path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(seg) => {
                let s = seg
                    .to_str()
                    .ok_or_else(|| anyhow!("non-UTF-8 component in library path `{rel}`"))?;
                normals.push(s.to_string());
            }
            _ => bail!("invalid library path `{rel}`: traversal is not allowed"),
        }
    }
    if normals.len() < 2 || normals[0] != allowed_dir {
        bail!("invalid library path `{rel}`: must reside strictly inside `library/{allowed_dir}/`");
    }
    Ok(normals[1..].join("/"))
}

/// Validate that a `tex_dir` path resides strictly inside `library/blobs/...` or `library/tex/...`
/// (never `library/excerpts`, `library/transcripts`, `library/`, or outside `library/`).
pub(crate) fn validate_library_tex_dir(rel: &str) -> Result<(&'static str, String)> {
    if let Ok(sub) = validate_library_subpath(rel, "blobs") {
        return Ok(("blobs", sub));
    }
    if let Ok(sub) = validate_library_subpath(rel, "tex") {
        return Ok(("tex", sub));
    }
    bail!(
        "invalid library path `{rel}`: tex_dir must reside strictly inside `library/blobs/` or `library/tex/`"
    )
}

/// Strictly load `library/index.toml` for write paths: returns an empty index ONLY when the file
/// does not exist, and fails closed with parse errors if the file is unreadable, malformed TOML,
/// or contains invalid source keys or paths.
pub(crate) fn load_library_index_strict(root: &Path) -> Result<LibraryIndex> {
    const MAX_INDEX_BYTES: u64 = 16 * 1024 * 1024;
    let lib_dir = crate::fsutil::verify_anchored_dir_chain(root, "library")?;
    let idx_path = lib_dir.join("index.toml");
    if fs::symlink_metadata(&idx_path).is_err() {
        return Ok(LibraryIndex::default());
    }
    let raw_bytes = crate::fsutil::read_regular_file_bounded(&idx_path, MAX_INDEX_BYTES)
        .with_context(|| {
            format!(
                "refusing to update `library/index.toml` while parse errors exist: failed reading {}",
                idx_path.display()
            )
        })?;
    let raw = String::from_utf8(raw_bytes).with_context(|| {
        format!(
            "refusing to update `library/index.toml` while parse errors exist: {} is not UTF-8",
            idx_path.display()
        )
    })?;
    let idx: LibraryIndex = toml::from_str(&raw).map_err(|e| {
        anyhow!("refusing to update `library/index.toml` while parse errors exist: {e}")
    })?;
    for (slug, src) in &idx.sources {
        if !is_valid_slug(slug) {
            bail!(
                "refusing to update `library/index.toml` while parse errors exist: invalid source slug `{slug}`"
            );
        }
        if let Some(ref p) = src.pdf_blob {
            validate_library_subpath(p, "blobs").with_context(|| {
                format!(
                    "refusing to update `library/index.toml`: invalid [sources.{slug}].pdf_blob"
                )
            })?;
        }
        if let Some(ref p) = src.tex_dir {
            validate_library_tex_dir(p).with_context(|| {
                format!("refusing to update `library/index.toml`: invalid [sources.{slug}].tex_dir")
            })?;
        }
        if let Some(ref p) = src.text_cache {
            validate_library_subpath(p, "cache").with_context(|| {
                format!(
                    "refusing to update `library/index.toml`: invalid [sources.{slug}].text_cache"
                )
            })?;
        }
        if let Some(ref p) = src.transcript {
            validate_library_subpath(p, "transcripts").with_context(|| {
                format!(
                    "refusing to update `library/index.toml`: invalid [sources.{slug}].transcript"
                )
            })?;
        }
    }
    Ok(idx)
}

/// Allocate a unique slug for a newly added PDF source that collides with NEITHER existing
/// `library/index.toml` keys (including `ExternalRef`/unhydrated sources) NOR existing files/symlinks
/// under `library/blobs/<slug>.pdf`.
pub(super) fn next_unique_pdf_source_slug(
    existing: &BTreeMap<String, LibrarySource>,
    blobs_dir: &Path,
    base: &str,
) -> String {
    let clean_base = if base.is_empty() { "source" } else { base };
    let stem: String = clean_base.chars().take(58).collect();
    let stem = stem.trim_end_matches('-');
    let stem = if stem.is_empty() { "source" } else { stem };
    let is_taken = |cand: &str| {
        existing.contains_key(cand)
            || blobs_dir
                .join(format!("{cand}.pdf"))
                .symlink_metadata()
                .is_ok()
    };
    if !is_taken(stem) {
        return stem.to_string();
    }
    let mut n = 2usize;
    loop {
        let cand = format!("{stem}-{n}");
        if !is_taken(&cand) {
            return cand;
        }
        n += 1;
    }
}

fn load_library_index(lib_dir: &Path, data: &mut LibraryData) {
    const MAX_INDEX_BYTES: u64 = 16 * 1024 * 1024;
    let idx_path = lib_dir.join("index.toml");
    if fs::symlink_metadata(&idx_path).is_err() {
        return;
    }
    let idx = match crate::fsutil::read_regular_file_bounded(&idx_path, MAX_INDEX_BYTES)
        .and_then(|b| String::from_utf8(b).map_err(anyhow::Error::from))
        .and_then(|s| Ok(toml::from_str::<LibraryIndex>(&s)?))
    {
        Ok(idx) => idx,
        Err(e) => {
            data.parse_errors.push(format!("library/index.toml: {e}"));
            return;
        }
    };
    for (slug, mut src) in idx.sources {
        if !is_valid_slug(&slug) {
            data.parse_errors.push(format!(
                "library/index.toml: invalid source id `{slug}` (must be lowercase slug)"
            ));
            continue;
        }
        if let Some(ref p) = src.pdf_blob
            && let Err(e) = validate_library_subpath(p, "blobs")
        {
            data.parse_errors
                .push(format!("library/index.toml [sources.{slug}].pdf_blob: {e}"));
            src.pdf_blob = None;
        }
        if let Some(ref p) = src.tex_dir
            && let Err(e) = validate_library_tex_dir(p)
        {
            data.parse_errors
                .push(format!("library/index.toml [sources.{slug}].tex_dir: {e}"));
            src.tex_dir = None;
        }
        if let Some(ref p) = src.text_cache
            && let Err(e) = validate_library_subpath(p, "cache")
        {
            data.parse_errors.push(format!(
                "library/index.toml [sources.{slug}].text_cache: {e}"
            ));
            src.text_cache = None;
        }
        if let Some(ref p) = src.transcript
            && let Err(e) = validate_library_subpath(p, "transcripts")
        {
            data.parse_errors.push(format!(
                "library/index.toml [sources.{slug}].transcript: {e}"
            ));
            src.transcript = None;
        }
        data.index.sources.insert(slug, src);
    }
}

fn load_source_excerpts_dir(
    dir: &Path,
    src_id: &str,
    parse_errors: &mut Vec<String>,
) -> BTreeMap<String, ExcerptDoc> {
    let mut map = BTreeMap::new();
    let Ok(files) = fs::read_dir(dir) else {
        return map;
    };
    for f in files.filter_map(|e| e.ok()) {
        let Ok(ft) = f.file_type() else {
            continue;
        };
        if ft.is_symlink() || ft.is_dir() {
            continue;
        }
        let p = f.path();
        if !p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            continue;
        }
        let slug = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        if !is_valid_slug(&slug) {
            parse_errors.push(format!(
                "library/excerpts/{src_id}/{slug}.md: invalid excerpt slug"
            ));
            continue;
        }
        let Ok(f_meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if f_meta.file_type().is_symlink() || !f_meta.is_file() {
            continue;
        }
        match crate::fsutil::read_regular_file_bounded(
            &p,
            crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
        )
        .and_then(|bytes| String::from_utf8(bytes).map_err(anyhow::Error::from))
        .and_then(|raw| parse_excerpt_doc(&raw))
        {
            Ok(doc) => {
                map.insert(slug, doc);
            }
            Err(e) => parse_errors.push(format!("library/excerpts/{src_id}/{slug}.md: {e}")),
        }
    }
    map
}

fn load_library_excerpts(root: &Path, data: &mut LibraryData) {
    let ex_root = match crate::fsutil::verify_anchored_dir_chain(root, "library/excerpts") {
        Ok(p) => p,
        Err(e) => {
            data.parse_errors.push(format!("library/excerpts: {e}"));
            return;
        }
    };
    let Ok(src_dirs) = (ex_root.is_dir().then(|| fs::read_dir(&ex_root))).transpose() else {
        return;
    };
    let Some(src_dirs) = src_dirs else {
        return;
    };
    for sd in src_dirs.filter_map(|e| e.ok()) {
        let Ok(sd_ft) = sd.file_type() else {
            continue;
        };
        if sd_ft.is_symlink() || !sd_ft.is_dir() {
            continue;
        }
        let src_id = sd.file_name().to_string_lossy().to_string();
        if !is_valid_slug(&src_id) {
            data.parse_errors.push(format!(
                "library/excerpts/{src_id}: invalid source directory slug"
            ));
            continue;
        }
        let map = load_source_excerpts_dir(&sd.path(), &src_id, &mut data.parse_errors);
        if !map.is_empty() {
            data.excerpts.insert(src_id, map);
        }
    }
}

fn load_source_excerpt_receipts_dir(
    dir: &Path,
    src_id: &str,
    data: &mut LibraryData,
) -> BTreeMap<String, ExcerptVerifyReceipt> {
    let mut map = BTreeMap::new();
    let Ok(files) = fs::read_dir(dir) else {
        return map;
    };
    for f in files.filter_map(|e| e.ok()) {
        let p = f.path();
        let Ok(f_meta) = fs::symlink_metadata(&p) else {
            continue;
        };
        if f_meta.file_type().is_symlink()
            || !f_meta.is_file()
            || p.extension().and_then(|e| e.to_str()) != Some("json")
        {
            continue;
        }
        let slug = p
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_string();
        if !is_valid_slug(&slug) {
            continue;
        }
        match crate::fsutil::read_regular_file_bounded(
            &p,
            crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
        )
        .and_then(|bytes| String::from_utf8(bytes).map_err(anyhow::Error::from))
        .and_then(|raw| Ok(serde_json::from_str::<ExcerptVerifyReceipt>(&raw)?))
        {
            Ok(rec) => {
                map.insert(slug, rec);
            }
            Err(e) => {
                data.invalid_excerpt_receipts
                    .insert((src_id.to_string(), slug.clone()));
                data.parse_errors
                    .push(format!(".evidence/_excerpts/{src_id}/{slug}.json: {e}"));
            }
        }
    }
    map
}

fn load_library_excerpt_receipts(root: &Path, data: &mut LibraryData) {
    let ev_ex_root = match crate::fsutil::verify_anchored_dir_chain(root, ".evidence/_excerpts") {
        Ok(p) => p,
        Err(e) => {
            data.parse_errors.push(format!(".evidence/_excerpts: {e}"));
            return;
        }
    };
    if !fs::symlink_metadata(&ev_ex_root)
        .is_ok_and(|m| !m.file_type().is_symlink() && m.file_type().is_dir())
    {
        return;
    }
    let Ok(src_dirs) = fs::read_dir(&ev_ex_root) else {
        return;
    };
    for sd in src_dirs.filter_map(|e| e.ok()) {
        let sd_path = sd.path();
        let Ok(sd_meta) = fs::symlink_metadata(&sd_path) else {
            continue;
        };
        if sd_meta.file_type().is_symlink() || !sd_meta.file_type().is_dir() {
            continue;
        }
        let src_id = sd.file_name().to_string_lossy().to_string();
        if !is_valid_slug(&src_id) {
            continue;
        }
        let map = load_source_excerpt_receipts_dir(&sd_path, &src_id, data);
        if !map.is_empty() {
            data.excerpt_receipts.insert(src_id, map);
        }
    }
}

pub fn load_library(root: &Path) -> LibraryData {
    let mut data = LibraryData::default();
    match crate::fsutil::verify_anchored_dir_chain(root, "library") {
        Ok(lib_dir) => {
            load_library_index(&lib_dir, &mut data);
            load_library_excerpts(root, &mut data);
        }
        Err(e) => {
            data.parse_errors.push(format!("library: {e}"));
        }
    }
    load_library_excerpt_receipts(root, &mut data);
    data
}

#[cfg(test)]
pub fn write_excerpt_verify_receipt(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    verbatim_body: &str,
    method: ExcerptVerifyMethod,
    signed_by: Option<String>,
) -> Result<ExcerptVerifyReceipt> {
    write_excerpt_verify_receipt_with_hash(
        root,
        source_id,
        excerpt_slug,
        excerpt_body_hash(verbatim_body),
        method,
        signed_by,
    )
}

pub fn write_excerpt_verify_receipt_with_hash(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    body_hash: String,
    method: ExcerptVerifyMethod,
    signed_by: Option<String>,
) -> Result<ExcerptVerifyReceipt> {
    if !is_valid_slug(source_id) || !is_valid_slug(excerpt_slug) {
        bail!("invalid source or excerpt slug");
    }
    let dir = crate::fsutil::verify_anchored_dir_chain(
        root,
        &format!(".evidence/_excerpts/{source_id}"),
    )?;
    fs::create_dir_all(&dir)?;
    let attr = if method == ExcerptVerifyMethod::HumanVerified {
        signed_by.filter(|s| !s.trim().is_empty())
    } else {
        None
    };
    let rec = ExcerptVerifyReceipt {
        source_id: source_id.to_string(),
        excerpt_slug: excerpt_slug.to_string(),
        body_hash,
        method,
        verified_at: Utc::now(),
        signed_by: attr,
        extra: BTreeMap::new(),
    };
    let path = dir.join(format!("{excerpt_slug}.json"));
    if fs::symlink_metadata(&path).is_ok_and(|md| md.file_type().is_symlink() || !md.is_file()) {
        bail!(
            "refusing symlink or non-regular excerpt receipt {}",
            path.display()
        );
    }
    let data = serde_json::to_string_pretty(&rec)? + "\n";
    atomic_write_bytes(&path, data.as_bytes())?;
    Ok(rec)
}

pub fn load_single_excerpt_receipt(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
) -> Option<ExcerptVerifyReceipt> {
    if !is_valid_slug(source_id) || !is_valid_slug(excerpt_slug) {
        return None;
    }
    let dir =
        crate::fsutil::verify_anchored_dir_chain(root, &format!(".evidence/_excerpts/{source_id}"))
            .ok()?;
    let path = dir.join(format!("{excerpt_slug}.json"));
    let bytes = crate::fsutil::read_regular_file_bounded(
        &path,
        crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
    )
    .ok()?;
    let raw = String::from_utf8(bytes).ok()?;
    let rec = serde_json::from_str::<ExcerptVerifyReceipt>(&raw).ok()?;
    if rec.source_id == source_id && rec.excerpt_slug == excerpt_slug {
        Some(rec)
    } else {
        None
    }
}

pub fn remove_excerpt_verify_receipt(root: &Path, source_id: &str, excerpt_slug: &str) {
    if !is_valid_slug(source_id) || !is_valid_slug(excerpt_slug) {
        return;
    }
    let Ok(dir) =
        crate::fsutil::verify_anchored_dir_chain(root, &format!(".evidence/_excerpts/{source_id}"))
    else {
        return;
    };
    let path = dir.join(format!("{excerpt_slug}.json"));
    if fs::symlink_metadata(&path).is_ok_and(|md| !md.file_type().is_symlink() && md.is_file()) {
        let _ = fs::remove_file(path);
    }
}

/// Backfill `.evidence/_excerpts/<source>/<slug>.json` receipts for any pre-existing
/// `status = "verified"` excerpts that do not yet have a content-bound receipt.
pub fn backfill_excerpt_receipts(root: &Path) -> Result<usize> {
    let lib = load_library(root);
    let mut written = 0usize;
    for (src_id, ex_map) in &lib.excerpts {
        for (ex_slug, doc) in ex_map {
            if doc.frontmatter.status != ExcerptStatus::Verified {
                continue;
            }
            let has_receipt = lib
                .excerpt_receipts
                .get(src_id)
                .is_some_and(|m| m.contains_key(ex_slug));
            if !has_receipt && !lib.has_invalid_excerpt_receipt(src_id, ex_slug) {
                write_excerpt_verify_receipt_with_hash(
                    root,
                    src_id,
                    ex_slug,
                    excerpt_verify_hash(doc),
                    ExcerptVerifyMethod::HumanVerified,
                    None,
                )?;
                written += 1;
            }
        }
    }
    Ok(written)
}

pub fn save_library_index(root: &Path, index: &LibraryIndex) -> Result<()> {
    let p = root.join("library").join("index.toml");
    let data = toml::to_string_pretty(index)?;
    atomic_write_bytes(&p, data.as_bytes())
}

/// Read-only resolver for a source's local PDF blob (supporting both regular copies and
/// `--symlink` external PDFs created by `source add --symlink` / `source attach --symlink`).
/// Confines the blob path entry strictly inside `<root>/library/blobs/` (blocking `..`,
/// intermediate symlink escapes, and non-`blobs/` entries in `library/index.toml`), then
/// verifies the resolved target is a regular file beginning with `%PDF-`.
pub fn resolve_local_pdf_blob(root: &Path, slug: &str, src: &LibrarySource) -> Result<PathBuf> {
    if !is_valid_slug(slug) {
        bail!("invalid source id `{slug}`");
    }
    let pdf_rel = src.effective_pdf_blob(slug).ok_or_else(|| {
        anyhow!("source `{slug}` has no cached PDF blob (run `autocrank source fetch` or `autocrank source attach`)")
    })?;
    let rel_under_blobs = validate_library_subpath(&pdf_rel, "blobs")?;
    let segs: Vec<&str> = rel_under_blobs.split('/').collect();
    let Some((&leaf, parents)) = segs.split_last() else {
        bail!("invalid pdf_blob path `{pdf_rel}`: must reside strictly inside library/blobs/");
    };
    let blobs_c = crate::fsutil::verify_anchored_dir_chain(root, "library/blobs")?;
    if !blobs_c.is_dir() {
        bail!("library/blobs missing");
    }
    let mut entry_path = blobs_c.clone();
    for seg in parents {
        entry_path.push(seg);
        let meta = fs::symlink_metadata(&entry_path)
            .with_context(|| format!("PDF blob parent missing: {}", entry_path.display()))?;
        if meta.file_type().is_symlink() {
            bail!("intermediate symlink inside library/blobs is not allowed: `{pdf_rel}`");
        }
    }
    entry_path.push(leaf);
    let _entry_meta = fs::symlink_metadata(&entry_path)
        .with_context(|| format!("PDF blob missing at {}", entry_path.display()))?;
    if !entry_path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
    {
        bail!("PDF blob path must have .pdf extension: `{pdf_rel}`");
    }
    if let Some(parent) = entry_path.parent() {
        let parent_c = parent.canonicalize()?;
        if !parent_c.starts_with(&blobs_c) {
            bail!("PDF blob parent escapes library/blobs: `{pdf_rel}`");
        }
    }
    let target = entry_path
        .canonicalize()
        .with_context(|| format!("PDF blob target missing or broken symlink: `{pdf_rel}`"))?;
    if !target.is_file() {
        bail!("PDF blob is not a regular file: `{pdf_rel}`");
    }
    let mut header = [0u8; 1024];
    let mut f =
        fs::File::open(&target).with_context(|| format!("open PDF blob {}", target.display()))?;
    let n = std::io::Read::read(&mut f, &mut header)?;
    if !has_pdf_magic(&header[..n]) {
        bail!("PDF blob does not start with `%PDF-` header: `{pdf_rel}`");
    }
    Ok(target)
}

pub(super) const MAX_BIBTEX_FETCH_BYTES: usize = 512 * 1024;
pub const MAX_TRANSCRIPT_BYTES: usize = 5 * 1024 * 1024;

fn is_four_char_tag(s: &str) -> bool {
    s.len() == 4 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Parse a grouped online reference target (`stacks:...`, `kerodon:...`, `mathlib:...`, or
/// their canonical web URLs) into `(target, collection_label, display_locator)`.
pub fn parse_grouped_ref_target(raw: &str) -> Option<(GroupedRefTarget, &'static str, String)> {
    if let Some(tag) = parse_stacks_tag(raw) {
        return Some((
            GroupedRefTarget::Stacks { tag: tag.clone() },
            "Stacks Project",
            format!("Tag {tag}"),
        ));
    }
    if let Some(tag) = parse_kerodon_tag(raw) {
        return Some((
            GroupedRefTarget::Kerodon { tag: tag.clone() },
            "Kerodon",
            format!("Tag {tag}"),
        ));
    }
    if let Some((module, decl)) = parse_mathlib_ref(raw) {
        return Some((
            GroupedRefTarget::Mathlib {
                module,
                decl: decl.clone(),
            },
            "Mathlib",
            decl,
        ));
    }
    None
}

fn parse_grouped_four_char_tag(
    input: &str,
    scheme_prefix: &str,
    https_prefix: &str,
    http_prefix: &str,
) -> Option<String> {
    let s = input.trim();
    let no_qf = s
        .split(['?', '#'])
        .next()
        .unwrap_or(s)
        .trim_end_matches('/');
    let low = no_qf.to_ascii_lowercase();
    let raw_tag = if let Some(rest) = low.strip_prefix(scheme_prefix) {
        rest.trim()
    } else {
        low.strip_prefix(https_prefix)
            .or_else(|| low.strip_prefix(http_prefix))?
            .trim()
    };
    let tag = raw_tag.strip_prefix("tag ").unwrap_or(raw_tag).trim();
    is_four_char_tag(tag).then(|| tag.to_ascii_uppercase())
}

/// Parse `stacks:004Z` or `https://stacks.math.columbia.edu/tag/004Z` (never matches PDF download URLs).
pub fn parse_stacks_tag(input: &str) -> Option<String> {
    parse_grouped_four_char_tag(
        input,
        "stacks:",
        "https://stacks.math.columbia.edu/tag/",
        "http://stacks.math.columbia.edu/tag/",
    )
}

/// Parse `kerodon:0003` or `https://kerodon.net/tag/0003`.
pub fn parse_kerodon_tag(input: &str) -> Option<String> {
    parse_grouped_four_char_tag(
        input,
        "kerodon:",
        "https://kerodon.net/tag/",
        "http://kerodon.net/tag/",
    )
}

/// Parse `mathlib:Nat.prime_def_lt`, `mathlib:Module#Decl`, or a `mathlib4_docs` HTML anchor URL
/// into `(optional_module, decl_name)`.
pub fn parse_mathlib_ref(input: &str) -> Option<(Option<String>, String)> {
    let s = input.trim();
    if s.is_empty() || s.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    let low = s.to_ascii_lowercase();
    if let Some(rest_low) = low.strip_prefix("mathlib:") {
        let rest = s[s.len() - rest_low.len()..].trim();
        if rest.is_empty() {
            return None;
        }
        if let Some((m, d)) = rest.split_once('#') {
            let mt = m.trim();
            let dt = d.trim();
            if dt.is_empty() {
                return None;
            }
            return Some(((!mt.is_empty()).then(|| mt.to_string()), dt.to_string()));
        }
        return Some((None, rest.to_string()));
    }
    for prefix in [
        "https://leanprover-community.github.io/mathlib4_docs/",
        "http://leanprover-community.github.io/mathlib4_docs/",
    ] {
        if let Some(rest_low) = low.strip_prefix(prefix) {
            let rest = &s[s.len() - rest_low.len()..];
            if let Some((path_part, frag)) = rest.split_once('#') {
                let decl = frag.trim();
                let mod_clean = path_part
                    .split('?')
                    .next()
                    .unwrap_or(path_part)
                    .trim_end_matches(".html")
                    .trim_matches('/')
                    .replace('/', ".");
                if !decl.is_empty() {
                    return Some((
                        (!mod_clean.is_empty()).then_some(mod_clean),
                        decl.to_string(),
                    ));
                }
            }
        }
    }
    None
}

/// Parse an `http://` or `https://` URL into lowercase `(host, path)` via WHATWG `url::Url`
/// so authority tricks like `https://evil.com\@stacks.math.columbia.edu/...` cannot spoof hosts.
fn parse_http_host_and_path(raw: &str) -> Option<(String, String)> {
    let parsed = url::Url::parse(raw.trim()).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }
    let host = parsed
        .host_str()?
        .trim_end_matches('.')
        .to_ascii_lowercase();
    if host.is_empty() {
        return None;
    }
    let path = parsed.path().to_ascii_lowercase();
    Some((host, path))
}

pub(super) fn is_stacks_url(url: &str) -> bool {
    parse_http_host_and_path(url).is_some_and(|(host, _)| host == "stacks.math.columbia.edu")
}

pub(super) fn is_kerodon_url(url: &str) -> bool {
    parse_http_host_and_path(url)
        .is_some_and(|(host, _)| host == "kerodon.net" || host == "www.kerodon.net")
}

pub(super) fn is_mathlib_docs_url(url: &str) -> bool {
    parse_http_host_and_path(url).is_some_and(|(host, path)| {
        host == "leanprover-community.github.io"
            && (path == "/mathlib4_docs" || path.starts_with("/mathlib4_docs/"))
    })
}

pub(super) fn is_stacks_source(src: &LibrarySource) -> bool {
    src.url.as_deref().is_some_and(is_stacks_url)
}

pub(super) fn is_kerodon_source(src: &LibrarySource) -> bool {
    src.url.as_deref().is_some_and(is_kerodon_url)
}

pub(super) fn is_mathlib_source(src: &LibrarySource) -> bool {
    src.url.as_deref().is_some_and(is_mathlib_docs_url)
}

fn grouped_tag_canonical_url(base_url: &str, loc: &str) -> Option<String> {
    let tag = loc
        .strip_prefix("Tag ")
        .or_else(|| loc.strip_prefix("tag "))
        .unwrap_or(loc)
        .trim();
    is_four_char_tag(tag).then(|| format!("{base_url}{}", tag.to_ascii_uppercase()))
}

/// Deterministic canonical external link for an excerpt when available (Stacks/Kerodon tag URL,
/// Mathlib docs anchor/search URL, DOI link, or validated source `url`). Zero scraping.
pub fn excerpt_canonical_url(src: &LibrarySource, ex: &ExcerptFrontmatter) -> Option<String> {
    if let Some(loc) = ex
        .locator
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if is_stacks_source(src)
            && let Some(url) =
                grouped_tag_canonical_url("https://stacks.math.columbia.edu/tag/", loc)
        {
            return Some(url);
        }
        if is_kerodon_source(src)
            && let Some(url) = grouped_tag_canonical_url("https://kerodon.net/tag/", loc)
        {
            return Some(url);
        }
        if is_mathlib_source(src) && !loc.bytes().any(|b| b <= 0x20 || b == 0x7f) {
            if let Some((module, decl)) = loc.split_once('#') {
                let path = module.trim().replace('.', "/");
                let decl = decl.trim();
                if !path.is_empty() && !decl.is_empty() {
                    return Some(format!(
                        "https://leanprover-community.github.io/mathlib4_docs/{path}.html#{decl}"
                    ));
                }
            }
            return Some(format!(
                "https://leanprover-community.github.io/mathlib4_docs/find/?pattern={loc}"
            ));
        }
    }
    src.canonical_doi_url()
        .or_else(|| src.safe_web_url().map(str::to_string))
}

/// Parse user-entered browser/CLI locator string into `(pages, page_start, locator)`.
/// Preserves leading-zero Stacks/Kerodon tags (e.g. `"0003"` -> `Tag 0003`), parses pure page
/// numbers/ranges (`"13"`, `"p. 13"`, `"pp. 13–15"`), and keeps mixed strings (`"§II.5, p. 112"`)
/// in `locator` while still extracting `page_start = Some(112)` for PDF jumping.
pub fn parse_locator_input(
    raw: &str,
    src: Option<&LibrarySource>,
) -> (Option<String>, Option<u32>, Option<String>) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (None, None, None);
    }
    if src.is_some_and(|s| is_stacks_source(s) || is_kerodon_source(s)) {
        let bare = trimmed
            .strip_prefix("Tag ")
            .or_else(|| trimmed.strip_prefix("tag "))
            .unwrap_or(trimmed)
            .trim();
        if is_four_char_tag(bare) {
            return (
                None,
                None,
                Some(format!("Tag {}", bare.to_ascii_uppercase())),
            );
        }
    }
    // Never treat leading-zero strings like "0003" as page numbers.
    if trimmed.starts_with('0') && trimmed.len() > 1 && trimmed.bytes().all(|b| b.is_ascii_digit())
    {
        return (None, None, Some(trimmed.to_string()));
    }
    let norm_dashes = trimmed.replace(['\u{2013}', '\u{2014}'], "-");
    let low = norm_dashes.to_ascii_lowercase();
    let stripped_p = if let Some(r) = low.strip_prefix("pp.") {
        norm_dashes[norm_dashes.len() - r.len()..].trim()
    } else if let Some(r) = low.strip_prefix("p.") {
        norm_dashes[norm_dashes.len() - r.len()..].trim()
    } else {
        norm_dashes.as_str()
    };
    let is_pos_digits = |part: &str| {
        !part.is_empty() && !part.starts_with('0') && part.bytes().all(|b| b.is_ascii_digit())
    };
    if is_pos_digits(stripped_p)
        && let Ok(n) = stripped_p.parse::<u32>()
    {
        return (Some(stripped_p.to_string()), Some(n), None);
    }
    if let Some((a, b)) = stripped_p.split_once('-') {
        let a = a.trim();
        let b = b.trim();
        if is_pos_digits(a)
            && is_pos_digits(b)
            && let (Ok(a_num), Ok(b_num)) = (a.parse::<u32>(), b.parse::<u32>())
            && a_num <= b_num
        {
            return (Some(format!("{a}-{b}")), Some(a_num), None);
        }
    }
    // Mixed locator with explicit word-bounded `p. N` / `pp. N`: keep full locator AND populate `page_start`.
    fn find_page_hint(norm_dashes: &str, low: &str, marker: &str) -> Option<u32> {
        let mut offset = 0usize;
        while let Some(rel) = low[offset..].find(marker) {
            let idx = offset + rel;
            let boundary_ok = idx == 0
                || !low[..idx]
                    .chars()
                    .next_back()
                    .is_some_and(|c| c.is_ascii_alphabetic());
            let next_offset = idx + marker.len();
            if boundary_ok {
                let tail = norm_dashes[next_offset..].trim_start();
                let digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
                if !digits.is_empty()
                    && !digits.starts_with('0')
                    && let Ok(p) = digits.parse::<u32>()
                    && p > 0
                {
                    return Some(p);
                }
            }
            offset = next_offset;
        }
        None
    }
    let page_hint = find_page_hint(&norm_dashes, &low, "pp.")
        .or_else(|| find_page_hint(&norm_dashes, &low, "p."));
    (None, page_hint, Some(trimmed.to_string()))
}
#[cfg(test)]
pub fn create_excerpt(
    root: &Path,
    source_id: &str,
    title: &str,
    pages: Option<&str>,
    page_start: Option<u32>,
    initial_status: ExcerptStatus,
) -> Result<(String, PathBuf)> {
    create_excerpt_with_body(
        root,
        source_id,
        title,
        pages,
        page_start,
        initial_status,
        None,
    )
}

fn read_tex_cmd(s: &str, pos: usize) -> Option<(&str, usize)> {
    let bytes = s.as_bytes();
    if pos >= bytes.len() || bytes[pos] != b'\\' {
        return None;
    }
    let mut end = pos + 1;
    while end < bytes.len() && bytes[end].is_ascii_alphabetic() {
        end += 1;
    }
    (end > pos + 1).then(|| (&s[pos + 1..end], end))
}

fn skip_tex_comment_env(s: &str, start: usize) -> usize {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut scan = start;
    while scan < len {
        if bytes[scan] != b'\\' {
            scan += 1;
            continue;
        }
        if scan + 1 < len && bytes[scan + 1] == b'\\' {
            scan += 2;
            continue;
        }
        if let Some((ecmd, eafter)) = read_tex_cmd(s, scan)
            && ecmd == "end"
            && let Some((eenv, eclose)) = read_braced_arg(s, eafter)
            && eenv.trim() == "comment"
        {
            return eclose;
        }
        scan += 1;
    }
    len
}

fn is_nested_tex_if(bytes: &[u8], cmd: &str, after_cmd: usize) -> bool {
    if matches!(cmd, "if" | "iftrue" | "iffalse") {
        return true;
    }
    if !cmd.starts_with("if") || matches!(cmd, "iff" | "ifthenelse") {
        return false;
    }
    let next_non_ws = bytes[after_cmd..]
        .iter()
        .copied()
        .find(|b| !b.is_ascii_whitespace());
    next_non_ws != Some(b'{')
}

fn skip_tex_iffalse_block(s: &str, start: usize) -> usize {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut depth = 1usize;
    let mut scan = start;
    while scan < len {
        if bytes[scan] != b'\\' {
            scan += 1;
            continue;
        }
        if scan + 1 < len && bytes[scan + 1] == b'\\' {
            scan += 2;
            continue;
        }
        let Some((inner_cmd, inner_after)) = read_tex_cmd(s, scan) else {
            scan += 1;
            continue;
        };
        if inner_cmd == "fi" {
            depth -= 1;
            if depth == 0 {
                return inner_after;
            }
        } else if inner_cmd == "else" && depth == 1 {
            return inner_after;
        } else if is_nested_tex_if(bytes, inner_cmd, inner_after) {
            depth += 1;
        }
        scan = inner_after;
    }
    len
}

/// Strip `\begin{comment}...\end{comment}` and `\iffalse...\fi` blocks (tracking nested TeX
/// conditionals conservatively) from `%`-stripped TeX source so commented-out theorems never
/// satisfy `OpenedTexExact`.
fn strip_tex_comment_blocks(s: &str) -> String {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;

    while i < len {
        if bytes[i] == b'\\' {
            // Preserve `\\` control symbol intact so `\\iffalse` is not parsed as `\iffalse`.
            if i + 1 < len && bytes[i + 1] == b'\\' {
                out.push_str("\\\\");
                i += 2;
                continue;
            }
            if let Some((cmd, after_cmd)) = read_tex_cmd(s, i) {
                if cmd == "begin"
                    && let Some((env_raw, after_begin)) = read_braced_arg(s, after_cmd)
                    && env_raw.trim() == "comment"
                {
                    out.push(' ');
                    i = skip_tex_comment_env(s, after_begin);
                    continue;
                }
                if cmd == "iffalse" {
                    out.push(' ');
                    i = skip_tex_iffalse_block(s, after_cmd);
                    continue;
                }
            }
        }
        let Some(ch) = s[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub(super) fn collect_tex_files(dir: &Path, depth: usize, out: &mut Vec<String>) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(|e| e.ok()) {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let p = entry.path();
        if ft.is_dir() {
            collect_tex_files(&p, depth + 1, out);
        } else if p
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("tex"))
            && let Ok(raw) = fs::read_to_string(&p)
        {
            out.push(strip_tex_comment_blocks(&strip_tex_comments(&raw)));
        }
    }
}

pub(super) fn collect_theorem_env_sets(
    tex_files: &[String],
) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut trusted: BTreeSet<String> = [
        "theorem",
        "theorem*",
        "thm",
        "thm*",
        "lemma",
        "lemma*",
        "lem",
        "lem*",
        "proposition",
        "proposition*",
        "prop",
        "prop*",
        "corollary",
        "corollary*",
        "cor",
        "cor*",
        "definition",
        "definition*",
        "defn",
        "defn*",
        "def",
        "def*",
        "fact",
        "fact*",
        "claim",
        "claim*",
        "notation",
        "notation*",
        "assumption",
        "assumption*",
    ]
    .into_iter()
    .map(String::from)
    .collect();
    let mut conjectures: BTreeSet<String> = ["conjecture", "conjecture*", "conj", "conj*"]
        .into_iter()
        .map(String::from)
        .collect();

    for tex in tex_files {
        let mut idx = 0usize;
        while let Some(pos) = tex[idx..].find("\\newtheorem") {
            let mut cur = idx + pos + "\\newtheorem".len();
            if tex.as_bytes().get(cur) == Some(&b'*') {
                cur += 1;
            }
            if let Some((env_name, after_env)) = read_braced_arg(tex, cur) {
                let mut rest_idx = after_env;
                let trimmed_rest = &tex[rest_idx..];
                let ws_len = trimmed_rest.len() - trimmed_rest.trim_start().len();
                rest_idx += ws_len;
                if tex[rest_idx..].starts_with('[') {
                    let after_opt = strip_leading_opt_bracket(&tex[rest_idx..]);
                    rest_idx = tex.len() - after_opt.len();
                }
                if let Some((display, end_idx)) = read_braced_arg(tex, rest_idx) {
                    let env_clean = env_name.trim().to_string();
                    let disp_low = display.trim().to_ascii_lowercase();
                    if [
                        "conjecture",
                        "open problem",
                        "hypothesis",
                        "hypotheses",
                        "question",
                    ]
                    .iter()
                    .any(|kw| disp_low.contains(kw))
                    {
                        trusted.remove(&env_clean);
                        conjectures.insert(env_clean);
                    } else if [
                        "remark",
                        "counterexample",
                        "example",
                        "warning",
                        "proof",
                        "note",
                        "comment",
                        "problem",
                        "exercise",
                    ]
                    .iter()
                    .any(|kw| disp_low.contains(kw))
                    {
                        trusted.remove(&env_clean);
                        conjectures.remove(&env_clean);
                    } else if [
                        "theorem",
                        "lemma",
                        "proposition",
                        "corollary",
                        "definition",
                        "fact",
                        "claim",
                        "notation",
                        "assumption",
                    ]
                    .iter()
                    .any(|kw| disp_low.contains(kw))
                    {
                        conjectures.remove(&env_clean);
                        trusted.insert(env_clean);
                    }
                    idx = end_idx;
                    continue;
                }
            }
            idx = cur;
        }
    }
    (trusted, conjectures)
}

pub(super) fn extract_matching_env_blocks(
    tex: &str,
    allowed: &BTreeSet<String>,
) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    let mut idx = 0usize;
    while let Some(pos) = tex[idx..].find("\\begin") {
        let start = idx + pos;
        let after_cmd = start + "\\begin".len();
        if tex
            .as_bytes()
            .get(after_cmd)
            .is_some_and(|b| b.is_ascii_alphabetic())
        {
            idx = after_cmd;
            continue;
        }
        let Some((env_raw, body_start)) = read_braced_arg(tex, after_cmd) else {
            idx = after_cmd;
            continue;
        };
        let env_name = env_raw.trim().to_string();
        if !allowed.contains(&env_name) {
            idx = body_start;
            continue;
        }
        let begin_pat = format!("\\begin{{{env_name}}}");
        let end_pat = format!("\\end{{{env_name}}}");
        let mut depth = 1usize;
        let mut scan = body_start;
        let mut matched_end: Option<(usize, usize)> = None;
        while scan < tex.len() {
            let next_b = tex[scan..].find(&begin_pat).map(|o| scan + o);
            let next_e = tex[scan..].find(&end_pat).map(|o| scan + o);
            match (next_b, next_e) {
                (Some(b), Some(e)) if b < e => {
                    depth += 1;
                    scan = b + begin_pat.len();
                }
                (_, Some(e)) => {
                    depth -= 1;
                    if depth == 0 {
                        matched_end = Some((e, e + end_pat.len()));
                        break;
                    }
                    scan = e + end_pat.len();
                }
                _ => break,
            }
        }
        if let Some((end_start, end_after)) = matched_end {
            out.push((
                env_name,
                tex[start..end_after].to_string(),
                tex[body_start..end_start].to_string(),
            ));
            idx = end_after;
        } else {
            idx = body_start;
        }
    }
    out
}

/// Mechanical anti-hallucination check: returns true iff `source_id` has fetched raw `.tex`
/// (`OpenedTex`) and the excerpt's verbatim body exactly matches a complete theorem-like
/// environment (`\begin{theorem}...\end{theorem}`, `\begin{lemma}...`, custom `\newtheorem`, etc.)
/// in `library/blobs/<source>-src/` after stripping `%` comments, `\label{...}`, and collapsing
/// whitespace. Never matches interior substrings, comments, remarks, or hypothesis-dropped slices;
/// conjecture environments require explicit `\begin{conjecture}...\end{conjecture}` framing.
pub fn excerpt_matches_source_tex(root: &Path, source_id: &str, body: &str) -> bool {
    let (verbatim, _) = split_excerpt_body(body);
    let needle = canonicalize_whitespace(&strip_tex_labels(&strip_tex_comments(&verbatim)));
    if needle.is_empty() {
        return false;
    }
    let lib = load_library(root);
    let Some(src) = lib.index.sources.get(source_id) else {
        return false;
    };
    if src.provenance != SourceProvenance::OpenedTex {
        return false;
    }
    let Some(ref tex_rel) = src.tex_dir else {
        return false;
    };
    let Ok((tex_root_name, tex_sub)) = validate_library_tex_dir(tex_rel) else {
        return false;
    };
    let Ok(tex_dir) = crate::fsutil::safe_join_strict_child_anchored(
        root,
        &format!("library/{tex_root_name}"),
        &tex_sub,
    ) else {
        return false;
    };
    if !tex_dir.is_dir() {
        return false;
    }
    let mut tex_files = Vec::new();
    collect_tex_files(&tex_dir, 0, &mut tex_files);
    if tex_files.is_empty() {
        return false;
    }
    let (trusted_envs, conjecture_envs) = collect_theorem_env_sets(&tex_files);
    let mut all_allowed: BTreeSet<String> = trusted_envs.clone();
    all_allowed.extend(conjecture_envs.iter().cloned());

    for tex in &tex_files {
        for (env_name, full_block, inner) in extract_matching_env_blocks(tex, &all_allowed) {
            let full_canon = canonicalize_whitespace(&strip_tex_labels(&full_block));
            if needle == full_canon {
                return true;
            }
            if trusted_envs.contains(&env_name) {
                let inner_canon = canonicalize_whitespace(&strip_tex_labels(&inner));
                if needle == inner_canon {
                    return true;
                }
                let inner_no_opt =
                    canonicalize_whitespace(&strip_tex_labels(strip_leading_opt_bracket(&inner)));
                if needle == inner_no_opt {
                    return true;
                }
            }
        }
    }
    false
}

/// Options for creating a new library excerpt with optional locator, body, and metadata links.
#[derive(Debug, Clone, Copy, Default)]
pub struct CreateExcerptOpts<'a> {
    pub slug: Option<&'a str>,
    pub pages: Option<&'a str>,
    pub page_start: Option<u32>,
    pub locator: Option<&'a str>,
    pub initial_status: ExcerptStatus,
    pub body: Option<&'a str>,
    pub note: Option<&'a str>,
    pub context: &'a [String],
    pub conventions: &'a [String],
    pub standing_assumptions: Option<&'a str>,
    pub defaults: &'a [(String, String)],
}

#[cfg(test)]
pub fn create_excerpt_with_body(
    root: &Path,
    source_id: &str,
    title: &str,
    pages: Option<&str>,
    page_start: Option<u32>,
    initial_status: ExcerptStatus,
    body: Option<&str>,
) -> Result<(String, PathBuf)> {
    create_excerpt_with_meta(
        root,
        source_id,
        title,
        CreateExcerptOpts {
            pages,
            page_start,
            initial_status,
            body,
            ..CreateExcerptOpts::default()
        },
    )
}

pub fn create_excerpt_with_meta(
    root: &Path,
    source_id: &str,
    title: &str,
    opts: CreateExcerptOpts<'_>,
) -> Result<(String, PathBuf)> {
    let CreateExcerptOpts {
        slug: explicit_slug,
        pages,
        page_start,
        locator,
        initial_status,
        body,
        note,
        context,
        conventions,
        standing_assumptions,
        defaults,
    } = opts;
    if !is_valid_slug(source_id) {
        bail!("invalid source id `{source_id}`");
    }
    let clean_sa = standing_assumptions
        .map(|s| s.replace("\r\n", "\n"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    if let Some(ref sa) = clean_sa {
        crate::fsutil::validate_no_control_bytes(sa, "standing assumptions")
            .map_err(|e| anyhow::anyhow!("{e}"))?;
    }
    let mut clean_defaults = BTreeMap::new();
    for (k, v) in defaults {
        let kt = k.trim();
        let vt = v.trim();
        crate::conventions::validate_default_assignment(kt, vt, true)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        clean_defaults.insert(kt.to_string(), vt.to_string());
    }
    let inline_scope_empty = clean_sa.is_none() && clean_defaults.is_empty();
    let lib = load_library(root);
    let Some(src_entry) = lib.index.sources.get(source_id) else {
        bail!("unknown library source `{source_id}` (add it first via `autocrank source add`)");
    };
    let dir =
        crate::fsutil::verify_anchored_dir_chain(root, &format!("library/excerpts/{source_id}"))?;
    fs::create_dir_all(&dir)?;

    let (text, auto_verified) = match body.map(str::trim).filter(|s| !s.is_empty()) {
        Some(b) => {
            if let Some(ctrl) = b
                .bytes()
                .find(|&c| c < 0x20 && !matches!(c, b'\n' | b'\r' | b'\t'))
            {
                bail!(
                    "excerpt body contains ASCII control byte 0x{ctrl:02x} (common when double-quoted LaTeX like `\\beta` or `\\tau` is expanded by the shell); pass `--stdin <<'EOF'` instead"
                );
            }
            let matched = initial_status != ExcerptStatus::Verified
                && inline_scope_empty
                && excerpt_matches_source_tex(root, source_id, b);
            (format!("{b}\n"), matched)
        }
        None => {
            let stub_target = if src_entry.expects_pdf_blob() {
                "against the PDF page"
            } else {
                "against the source"
            };
            (
                format!(
                    "Transcribe the exact theorem statement and hypotheses here, then verify {stub_target}.\n"
                ),
                false,
            )
        }
    };
    let final_status = if auto_verified {
        ExcerptStatus::Verified
    } else {
        initial_status
    };
    let fm = ExcerptFrontmatter {
        title: title.to_string(),
        pages: pages
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        page_start,
        locator: locator
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        status: final_status,
        suspect: false,
        erratum: None,
        superseded_by: None,
        context: context
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        conventions: conventions
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect(),
        standing_assumptions: clean_sa,
        defaults: clean_defaults,
    };
    let mut rendered_body = format!("\n{text}");
    if let Some(n) = note.map(str::trim).filter(|s| !s.is_empty()) {
        let bullet = if n.starts_with("- ") {
            n.to_string()
        } else {
            format!("- {n}")
        };
        rendered_body = append_note_to_excerpt_body(&rendered_body, &bullet);
    }
    let content = serialize_toml_frontmatter(&fm, &rendered_body)?;
    let base_slug = match explicit_slug.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) if is_valid_slug(s) => s.to_string(),
        Some(s) => bail!("invalid --slug `{s}` (expected lowercase letters, digits, hyphens)"),
        None => slugify(title),
    };
    let mut slug = String::new();
    let mut path = PathBuf::new();
    for attempt in 0..1000usize {
        let candidate = if attempt == 0 {
            if explicit_slug.is_some() {
                base_slug.clone()
            } else {
                unique_slug_in(&dir, &base_slug, ".md")
            }
        } else {
            if explicit_slug.is_some() {
                bail!("excerpt `{source_id}#{base_slug}` already exists");
            }
            format!("{base_slug}-{}", attempt + 1)
        };
        let cand_path = dir.join(format!("{candidate}.md"));
        match write_new_file_exclusive(&cand_path, content.as_bytes()) {
            Ok(()) => {
                slug = candidate;
                path = cand_path;
                break;
            }
            Err(_) if cand_path.exists() => continue,
            Err(e) => return Err(e),
        }
    }
    if slug.is_empty() {
        bail!(
            "failed to allocate a unique excerpt slug in {}",
            dir.display()
        );
    }
    if final_status == ExcerptStatus::Verified {
        let (verbatim, _) = split_excerpt_body(&text);
        let (method, signed_by) = if auto_verified {
            (ExcerptVerifyMethod::OpenedTexExact, None)
        } else {
            (
                ExcerptVerifyMethod::HumanVerified,
                resolve_git_user_name(root),
            )
        };
        write_excerpt_verify_receipt_with_hash(
            root,
            source_id,
            &slug,
            excerpt_verify_hash_parts(&fm, &verbatim),
            method,
            signed_by,
        )?;
    }
    Ok((slug, path))
}

fn collapse_inline_reason(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_ws = false;
    for ch in raw.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !prev_ws && !out.is_empty() {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            out.push(ch);
            prev_ws = false;
        }
    }
    out.trim().to_string()
}

pub(super) fn append_note_to_excerpt_body(body: &str, bullet: &str) -> String {
    let norm = body.replace("\r\n", "\n");
    let mut lines: Vec<&str> = norm.lines().collect();
    let mut fence = FenceState::default();
    let mut last_notes_idx: Option<usize> = None;
    let mut next_h2_idx: Option<usize> = None;
    for (idx, line) in lines.iter().enumerate() {
        if fence.step(line) {
            continue;
        }
        if match_h2_keyword(line, &["notes"]).is_some() {
            last_notes_idx = Some(idx);
            next_h2_idx = None;
        } else if last_notes_idx.is_some() && next_h2_idx.is_none() && is_h2_heading(line) {
            next_h2_idx = Some(idx);
        }
    }
    if let Some(notes_idx) = last_notes_idx {
        let mut insert_at = next_h2_idx.unwrap_or(lines.len());
        while insert_at > notes_idx + 1 && lines[insert_at - 1].trim().is_empty() {
            insert_at -= 1;
        }
        if insert_at == notes_idx + 1 {
            lines.insert(insert_at, "");
            insert_at += 1;
        }
        lines.insert(insert_at, bullet);
        if next_h2_idx.is_some()
            && insert_at + 1 < lines.len()
            && !lines[insert_at + 1].trim().is_empty()
        {
            lines.insert(insert_at + 1, "");
        }
        let mut out = lines.join("\n");
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out
    } else {
        let trimmed_end = norm.trim_end_matches('\n');
        if trimmed_end.is_empty() {
            format!("\n## Notes\n\n{bullet}\n")
        } else {
            format!("{trimmed_end}\n\n## Notes\n\n{bullet}\n")
        }
    }
}

/// Set or clear the human-gated `suspect` flag on a library `SRC` excerpt.
/// Does not alter `merkle_hash`, so flagging or clearing doubt never stales downstream receipts.
#[cfg(test)]
pub fn set_excerpt_suspect(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    suspect: bool,
) -> Result<()> {
    set_excerpt_suspect_with_reason(root, source_id, excerpt_slug, suspect, None)
}

/// Same as `set_excerpt_suspect`, optionally appending a single-line reason under unhashed
/// `## Notes` while asserting `verbatim_body` SHA-256 invariance fail-closed before writing.
pub fn set_excerpt_suspect_with_reason(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    suspect: bool,
    reason: Option<&str>,
) -> Result<()> {
    if !is_valid_slug(source_id) || !is_valid_slug(excerpt_slug) {
        bail!("invalid source or excerpt slug");
    }
    let p = crate::fsutil::safe_join_anchored(
        root,
        "library/excerpts",
        &format!("{source_id}/{excerpt_slug}.md"),
    )?;
    let raw_bytes =
        crate::fsutil::read_regular_file_bounded(&p, crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES)
            .with_context(|| format!("read {}", p.display()))?;
    let raw =
        String::from_utf8(raw_bytes).with_context(|| format!("decode UTF-8 in {}", p.display()))?;
    let (mut fm, body) = split_excerpt_frontmatter(&raw)?;
    let (old_verbatim, _) = split_excerpt_body(&body);
    let old_hash = excerpt_body_hash(&old_verbatim);
    fm.suspect = suspect;
    let updated_body = if let Some(clean_reason) =
        reason.map(collapse_inline_reason).filter(|s| !s.is_empty())
    {
        let today = chrono::Utc::now().format("%Y-%m-%d");
        let label = if suspect {
            "Suspect"
        } else {
            "Suspect cleared"
        };
        let bullet = format!("- {label} ({today}): {clean_reason}");
        let next_body = append_note_to_excerpt_body(&body, &bullet);
        let (new_verbatim, _) = split_excerpt_body(&next_body);
        if excerpt_body_hash(&new_verbatim) != old_hash {
            bail!(
                "refusing to write suspect reason: internal check detected verbatim excerpt body drift"
            );
        }
        next_body
    } else {
        body
    };
    let updated = serialize_toml_frontmatter(&fm, &updated_body)?;
    atomic_write_bytes(&p, updated.as_bytes())?;
    Ok(())
}

pub const AGENT_ENV_VARS: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CODEX_CI",
    "CODEX_SANDBOX",
    "GEMINI_CLI",
    "ANTIGRAVITY_AGENT",
    "CURSOR_AGENT",
    "OPENCODE",
    "AUTOCRANK_COOK_WORKER",
];

/// Enforce that a human-only CLI gate (`source verify-excerpt`, `source suspect --clear`, `verify`)
/// can only run in a real human interactive TTY and never from an agent harness shell.
pub fn check_human_only_gate<F>(action: &str, is_tty: bool, mut env_lookup: F) -> Result<()>
where
    F: FnMut(&str) -> Option<String>,
{
    for var in AGENT_ENV_VARS {
        if let Some(val) = env_lookup(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty()
                && !trimmed.eq_ignore_ascii_case("0")
                && !trimmed.eq_ignore_ascii_case("false")
            {
                bail!(
                    "refusing to run `{action}` from an agent shell (`{var}` is set).\n\
                     This action is human-only: run it yourself in a regular interactive terminal (outside this agent/IDE) or `autocrank serve`."
                );
            }
        }
    }
    if !is_tty {
        bail!(
            "refusing to run `{action}` without an interactive terminal (TTY).\n\
             This action is human-only: run this command interactively yourself or use `autocrank serve`."
        );
    }
    Ok(())
}

#[derive(Debug)]
pub enum SaveExcerptError {
    BadInput(String),
    NotFound(String),
    Conflict(String),
    Internal(anyhow::Error),
}

impl std::fmt::Display for SaveExcerptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SaveExcerptError::BadInput(m)
            | SaveExcerptError::NotFound(m)
            | SaveExcerptError::Conflict(m) => f.write_str(m),
            SaveExcerptError::Internal(e) => write!(f, "{e:#}"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SaveExcerptOutcome {
    pub auto_verified: bool,
    pub verified: bool,
}

pub(super) const EXCERPT_CONFLICT_MSG: &str = "Excerpt changed on disk since you opened it (possibly by an agent). Reload to avoid clobbering.";

/// Validate slugs, locate the excerpt file, and verify its on-disk SHA-256 without parsing
/// existing frontmatter/UTF-8 (allowing raw edits to repair broken files).
pub(super) fn verify_excerpt_sha_on_disk(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    expected_sha256: &str,
    conflict_msg: &str,
) -> std::result::Result<(PathBuf, Vec<u8>), SaveExcerptError> {
    if !is_valid_slug(source_id) || !is_valid_slug(excerpt_slug) {
        return Err(SaveExcerptError::BadInput(
            "Invalid source or excerpt slug".into(),
        ));
    }
    let path = crate::fsutil::safe_join_anchored(
        root,
        "library/excerpts",
        &format!("{source_id}/{excerpt_slug}.md"),
    )
    .map_err(|e| SaveExcerptError::BadInput(e.to_string()))?;
    match fs::symlink_metadata(&path) {
        Ok(md) if !md.file_type().is_symlink() && md.is_file() => {}
        Ok(_) => {
            return Err(SaveExcerptError::BadInput(format!(
                "Refusing symlink or non-regular excerpt `{source_id}#{excerpt_slug}`."
            )));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(SaveExcerptError::NotFound(format!(
                "Excerpt `{source_id}#{excerpt_slug}` not found (it may have been deleted or renamed)."
            )));
        }
        Err(e) => return Err(SaveExcerptError::Internal(e.into())),
    }
    let existing_bytes = crate::fsutil::read_regular_file_bounded(
        &path,
        crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
    )
    .map_err(SaveExcerptError::Internal)?;
    if sha256_bytes(&existing_bytes) != expected_sha256 {
        return Err(SaveExcerptError::Conflict(conflict_msg.to_string()));
    }
    Ok((path, existing_bytes))
}

pub(super) struct LoadedExcerptForEdit {
    pub(super) path: PathBuf,
    pub(super) fm: ExcerptFrontmatter,
    pub(super) body: String,
}

/// Validate slugs, verify on-disk SHA-256, and parse existing frontmatter + body for structured
/// excerpt edits (single disk read, hash, and parse).
pub(super) fn load_excerpt_for_edit(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    expected_sha256: &str,
    conflict_msg: &str,
) -> std::result::Result<LoadedExcerptForEdit, SaveExcerptError> {
    let (path, existing_bytes) =
        verify_excerpt_sha_on_disk(root, source_id, excerpt_slug, expected_sha256, conflict_msg)?;
    let raw_existing = String::from_utf8(existing_bytes)
        .map_err(|e| SaveExcerptError::Internal(anyhow::anyhow!("invalid UTF-8: {e}")))?;
    let (fm, body) = split_excerpt_frontmatter(&raw_existing)
        .map_err(|e| SaveExcerptError::BadInput(format!("Invalid excerpt frontmatter: {e}")))?;
    Ok(LoadedExcerptForEdit { path, fm, body })
}

pub(super) struct ExcerptCommit<'a> {
    pub(super) path: &'a Path,
    pub(super) fm: ExcerptFrontmatter,
    pub(super) body: String,
    /// When `Some`, written verbatim (with CRLF normalized) if `fm.status` did not change.
    pub(super) raw_if_unmodified: Option<&'a str>,
    pub(super) want_verify: bool,
}

/// Commit a validated excerpt document and synchronize its `.evidence/_excerpts/` receipt
/// (writing the receipt before updating `status = "verified"` on disk).
pub(super) fn commit_excerpt_checked(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    commit: ExcerptCommit<'_>,
) -> std::result::Result<SaveExcerptOutcome, SaveExcerptError> {
    let ExcerptCommit {
        path,
        mut fm,
        body,
        raw_if_unmodified,
        want_verify,
    } = commit;
    if want_verify && fm.suspect {
        return Err(SaveExcerptError::BadInput(
            "Cannot verify suspect excerpt; clear suspect flag with a reason or escalate via Audit as claim.".into(),
        ));
    }
    let inline_scope_empty =
        crate::conventions::resolve_excerpt_ambient_scope(None, &fm).is_empty();
    let matches_tex = inline_scope_empty && excerpt_matches_source_tex(root, source_id, &body);
    let auto_verified = !fm.suspect && fm.status != ExcerptStatus::Verified && matches_tex;
    let need_rewrite_fm = auto_verified || (want_verify && fm.status != ExcerptStatus::Verified);
    if need_rewrite_fm {
        fm.status = ExcerptStatus::Verified;
    }
    let to_write = match raw_if_unmodified {
        Some(raw) if !need_rewrite_fm => raw.replace("\r\n", "\n"),
        _ => {
            let fm_str = toml::to_string_pretty(&fm).map_err(|e| {
                SaveExcerptError::Internal(anyhow::anyhow!("serialize excerpt frontmatter: {e}"))
            })?;
            format!("+++\n{fm_str}+++\n{body}")
        }
    };

    if fm.status == ExcerptStatus::Verified {
        let (verbatim, _) = split_excerpt_body(&body);
        let new_hash = excerpt_verify_hash_parts(&fm, &verbatim);
        let existing = load_single_excerpt_receipt(root, source_id, excerpt_slug);
        if matches_tex && !fm.suspect {
            write_excerpt_verify_receipt_with_hash(
                root,
                source_id,
                excerpt_slug,
                new_hash,
                ExcerptVerifyMethod::OpenedTexExact,
                None,
            )
            .map_err(SaveExcerptError::Internal)?;
        } else if want_verify {
            let signer = match existing {
                Some(ref prev)
                    if prev.method == ExcerptVerifyMethod::HumanVerified
                        && prev.body_hash == new_hash =>
                {
                    prev.signed_by
                        .clone()
                        .or_else(|| resolve_git_user_name(root))
                }
                _ => resolve_git_user_name(root),
            };
            write_excerpt_verify_receipt_with_hash(
                root,
                source_id,
                excerpt_slug,
                new_hash,
                ExcerptVerifyMethod::HumanVerified,
                signer,
            )
            .map_err(SaveExcerptError::Internal)?;
        }
        // Plain `Save` without `want_verify` and without an exact OpenedTex match intentionally
        // leaves `.evidence/_excerpts/` untouched: `## Notes`-only edits preserve the existing
        // receipt (`OpenedTexExact` or original `HumanVerified` attribution), while edits to
        // `verbatim_body` or forged `status = "verified"` frontmatter surface cleanly as `MOD`
        // or missing-receipt until explicitly re-verified.
        atomic_write_bytes(path, to_write.as_bytes()).map_err(SaveExcerptError::Internal)?;
    } else {
        atomic_write_bytes(path, to_write.as_bytes()).map_err(SaveExcerptError::Internal)?;
        remove_excerpt_verify_receipt(root, source_id, excerpt_slug);
    }

    Ok(SaveExcerptOutcome {
        auto_verified,
        verified: want_verify || auto_verified,
    })
}

/// Save raw Markdown/frontmatter edits to an existing library excerpt with optimistic concurrency,
/// `OpenedTexExact` / `HumanVerified` receipt synchronization, and legacy card restamping.
/// Writes the verification receipt before updating `status = "verified"` on disk so receipt write
/// failures never leave an unreceipted verified excerpt claiming `"Saved & verified"`.
#[cfg(test)]
pub(crate) fn save_excerpt_raw(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    raw_text: &str,
    expected_sha256: &str,
    want_verify: bool,
) -> std::result::Result<SaveExcerptOutcome, SaveExcerptError> {
    let (path, _) = verify_excerpt_sha_on_disk(
        root,
        source_id,
        excerpt_slug,
        expected_sha256,
        EXCERPT_CONFLICT_MSG,
    )?;
    let (fm, body) = split_excerpt_frontmatter(raw_text)
        .map_err(|e| SaveExcerptError::BadInput(format!("Invalid excerpt frontmatter: {e}")))?;
    commit_excerpt_checked(
        root,
        source_id,
        excerpt_slug,
        ExcerptCommit {
            path: &path,
            fm,
            body,
            raw_if_unmodified: Some(raw_text),
            want_verify,
        },
    )
}

pub fn set_excerpt_status(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    status: ExcerptStatus,
) -> Result<()> {
    if !is_valid_slug(source_id) || !is_valid_slug(excerpt_slug) {
        bail!("invalid source or excerpt slug");
    }
    let p = crate::fsutil::safe_join_anchored(
        root,
        "library/excerpts",
        &format!("{source_id}/{excerpt_slug}.md"),
    )?;
    let raw_bytes =
        crate::fsutil::read_regular_file_bounded(&p, crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES)
            .with_context(|| format!("read {}", p.display()))?;
    let raw =
        String::from_utf8(raw_bytes).with_context(|| format!("decode UTF-8 in {}", p.display()))?;
    let (mut fm, body) = split_excerpt_frontmatter(&raw)?;
    if status == ExcerptStatus::Verified && fm.suspect {
        bail!(
            "Cannot verify suspect excerpt `{source_id}#{excerpt_slug}`; clear suspect flag with a reason or escalate via `autocrank card from-excerpt`."
        );
    }
    fm.status = status;
    let updated = format!("+++\n{}+++\n{}", toml::to_string_pretty(&fm)?, body);
    if status == ExcerptStatus::Verified {
        let (verbatim, _) = split_excerpt_body(&body);
        let signer = resolve_git_user_name(root);
        write_excerpt_verify_receipt_with_hash(
            root,
            source_id,
            excerpt_slug,
            excerpt_verify_hash_parts(&fm, &verbatim),
            ExcerptVerifyMethod::HumanVerified,
            signer,
        )?;
        atomic_write_bytes(&p, updated.as_bytes())?;
    } else {
        atomic_write_bytes(&p, updated.as_bytes())?;
        remove_excerpt_verify_receipt(root, source_id, excerpt_slug);
    }
    Ok(())
}

#[cfg(test)]
fn test_source(citation: &str, provenance: SourceProvenance) -> LibrarySource {
    LibrarySource {
        citation: citation.to_string(),
        provenance,
        kind: None,
        arxiv_id: None,
        doi: None,
        url: None,
        pdf_url: None,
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
    }
}

#[cfg(test)]
mod tests;
