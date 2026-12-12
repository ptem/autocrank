use crate::merkle::{canonicalize_text, sha256_bytes};
use crate::model::*;
use crate::workspace::{is_valid_slug, safe_join, slugify, unique_slug_in};
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use tokio::process::Command;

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
            Self::OcrUnverified => "ocr_unverified",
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
                Some(rec) if rec.body_hash == excerpt_body_hash(&ex.verbatim_body) => {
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

/// Split `"source-id#excerpt-slug"` into `("source-id", Some("excerpt-slug"))`.
pub fn parse_source_ref(s: &str) -> (&str, Option<&str>) {
    match s.split_once('#') {
        Some((src, ex)) if !ex.trim().is_empty() => (src.trim(), Some(ex.trim())),
        _ => (s.trim(), None),
    }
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
    let mut fence = crate::workspace::FenceState::default();
    for line in body.lines() {
        if !fence.step(line) {
            if crate::workspace::match_h2_keyword(line, &["notes"]).is_some() {
                in_notes = true;
                continue;
            } else if in_notes && crate::workspace::is_h2_heading(line) {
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
    let stripped_bom = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let norm = stripped_bom.replace("\r\n", "\n");
    let mut lines = norm.split_inclusive('\n');
    let first = lines
        .next()
        .ok_or_else(|| anyhow!("empty excerpt file (missing TOML frontmatter)"))?;
    let delim = match first.trim() {
        "+++" => "+++",
        "---" => "---",
        _ => bail!("missing TOML frontmatter in excerpt (expected `+++` or `---`)"),
    };
    let mut fm_lines = Vec::new();
    let mut consumed = first.len();
    let mut closed = false;
    for line in lines {
        consumed += line.len();
        if line.trim() == delim {
            closed = true;
            break;
        }
        fm_lines.push(line);
    }
    if !closed {
        bail!("unterminated excerpt frontmatter");
    }
    let fm: ExcerptFrontmatter =
        toml::from_str(&fm_lines.concat()).context("invalid excerpt frontmatter TOML")?;
    Ok((fm, norm[consumed..].to_string()))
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
fn validate_library_tex_dir(rel: &str) -> Result<(&'static str, String)> {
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

/// Strictly confine `rel_under_dir` to a proper descendant of `dir` (never `dir` itself and never
/// escaping through symlinks or `..`).
fn safe_join_strict_child(dir: &Path, rel_under_dir: &str) -> Result<PathBuf> {
    let dir_c = dir
        .canonicalize()
        .with_context(|| format!("canonicalize {}", dir.display()))?;
    let target = safe_join(dir, rel_under_dir)?;
    if target == dir_c || !target.starts_with(&dir_c) {
        bail!(
            "path `{rel_under_dir}` must be strictly inside `{}`",
            dir.display()
        );
    }
    Ok(target)
}

/// Strictly load `library/index.toml` for write paths: returns an empty index ONLY when the file
/// does not exist, and fails closed with parse errors if the file is unreadable, malformed TOML,
/// or contains invalid source keys.
pub(crate) fn load_library_index_strict(root: &Path) -> Result<LibraryIndex> {
    let idx_path = root.join("library").join("index.toml");
    if !idx_path.exists() {
        return Ok(LibraryIndex::default());
    }
    let raw = fs::read_to_string(&idx_path).with_context(|| {
        format!(
            "refusing to update `library/index.toml` while parse errors exist: failed reading {}",
            idx_path.display()
        )
    })?;
    let idx: LibraryIndex = toml::from_str(&raw).map_err(|e| {
        anyhow!("refusing to update `library/index.toml` while parse errors exist: {e}")
    })?;
    for slug in idx.sources.keys() {
        if !is_valid_slug(slug) {
            bail!(
                "refusing to update `library/index.toml` while parse errors exist: invalid source slug `{slug}`"
            );
        }
    }
    Ok(idx)
}

/// Allocate a unique slug for a newly added PDF source that collides with NEITHER existing
/// `library/index.toml` keys (including `ExternalRef`/unhydrated sources) NOR existing files/symlinks
/// under `library/blobs/<slug>.pdf`.
fn next_unique_pdf_source_slug(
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

pub fn load_library(root: &Path) -> LibraryData {
    let mut data = LibraryData::default();
    let lib_dir = root.join("library");
    let idx_path = lib_dir.join("index.toml");
    if idx_path.is_file() {
        match fs::read_to_string(&idx_path)
            .map_err(anyhow::Error::from)
            .and_then(|s| Ok(toml::from_str::<LibraryIndex>(&s)?))
        {
            Ok(idx) => {
                for (slug, src) in idx.sources {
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
                    }
                    if let Some(ref p) = src.tex_dir
                        && let Err(e) = validate_library_tex_dir(p)
                    {
                        data.parse_errors
                            .push(format!("library/index.toml [sources.{slug}].tex_dir: {e}"));
                    }
                    if let Some(ref p) = src.text_cache
                        && let Err(e) = validate_library_subpath(p, "cache")
                    {
                        data.parse_errors.push(format!(
                            "library/index.toml [sources.{slug}].text_cache: {e}"
                        ));
                    }
                    if let Some(ref p) = src.transcript
                        && let Err(e) = validate_library_subpath(p, "transcripts")
                    {
                        data.parse_errors.push(format!(
                            "library/index.toml [sources.{slug}].transcript: {e}"
                        ));
                    }
                    data.index.sources.insert(slug, src);
                }
            }
            Err(e) => data.parse_errors.push(format!("library/index.toml: {e}")),
        }
    }

    let ex_root = lib_dir.join("excerpts");
    if ex_root.is_dir()
        && let Ok(src_dirs) = fs::read_dir(&ex_root)
    {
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
            let mut map = BTreeMap::new();
            if let Ok(files) = fs::read_dir(sd.path()) {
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
                        data.parse_errors.push(format!(
                            "library/excerpts/{src_id}/{slug}.md: invalid excerpt slug"
                        ));
                        continue;
                    }
                    match fs::read_to_string(&p)
                        .map_err(anyhow::Error::from)
                        .and_then(|raw| parse_excerpt_doc(&raw))
                    {
                        Ok(doc) => {
                            map.insert(slug, doc);
                        }
                        Err(e) => data
                            .parse_errors
                            .push(format!("library/excerpts/{src_id}/{slug}.md: {e}")),
                    }
                }
            }
            if !map.is_empty() {
                data.excerpts.insert(src_id, map);
            }
        }
    }

    let ev_ex_root = root.join(".evidence").join("_excerpts");
    if ev_ex_root.is_dir()
        && let Ok(src_dirs) = fs::read_dir(&ev_ex_root)
    {
        for sd in src_dirs.filter_map(|e| e.ok()) {
            if !sd.path().is_dir() {
                continue;
            }
            let src_id = sd.file_name().to_string_lossy().to_string();
            let mut map = BTreeMap::new();
            if let Ok(files) = fs::read_dir(sd.path()) {
                for f in files.filter_map(|e| e.ok()) {
                    let p = f.path();
                    if !p.is_file() || p.extension().and_then(|e| e.to_str()) != Some("json") {
                        continue;
                    }
                    let slug = p
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                        .to_string();
                    match fs::read_to_string(&p)
                        .map_err(anyhow::Error::from)
                        .and_then(|raw| Ok(serde_json::from_str::<ExcerptVerifyReceipt>(&raw)?))
                    {
                        Ok(rec) => {
                            map.insert(slug, rec);
                        }
                        Err(e) => {
                            data.invalid_excerpt_receipts
                                .insert((src_id.clone(), slug.clone()));
                            data.parse_errors
                                .push(format!(".evidence/_excerpts/{src_id}/{slug}.json: {e}"));
                        }
                    }
                }
            }
            if !map.is_empty() {
                data.excerpt_receipts.insert(src_id, map);
            }
        }
    }

    data
}

pub fn write_excerpt_verify_receipt(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    verbatim_body: &str,
    method: ExcerptVerifyMethod,
    signed_by: Option<String>,
) -> Result<ExcerptVerifyReceipt> {
    if !is_valid_slug(source_id) || !is_valid_slug(excerpt_slug) {
        bail!("invalid source or excerpt slug");
    }
    let dir = root.join(".evidence").join("_excerpts").join(source_id);
    fs::create_dir_all(&dir)?;
    let attr = if method == ExcerptVerifyMethod::HumanVerified {
        signed_by.filter(|s| !s.trim().is_empty())
    } else {
        None
    };
    let rec = ExcerptVerifyReceipt {
        source_id: source_id.to_string(),
        excerpt_slug: excerpt_slug.to_string(),
        body_hash: excerpt_body_hash(verbatim_body),
        method,
        verified_at: Utc::now(),
        signed_by: attr,
        extra: BTreeMap::new(),
    };
    let path = dir.join(format!("{excerpt_slug}.json"));
    let data = serde_json::to_string_pretty(&rec)? + "\n";
    crate::workspace::atomic_write_bytes(&path, data.as_bytes())?;
    Ok(rec)
}

pub fn remove_excerpt_verify_receipt(root: &Path, source_id: &str, excerpt_slug: &str) {
    if !is_valid_slug(source_id) || !is_valid_slug(excerpt_slug) {
        return;
    }
    let path = root
        .join(".evidence")
        .join("_excerpts")
        .join(source_id)
        .join(format!("{excerpt_slug}.json"));
    let _ = fs::remove_file(path);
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
                write_excerpt_verify_receipt(
                    root,
                    src_id,
                    ex_slug,
                    &doc.verbatim_body,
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
    crate::workspace::atomic_write_bytes(&p, data.as_bytes())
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
    let rel_path = Path::new(&pdf_rel);
    if rel_path.is_absolute() {
        bail!("invalid pdf_blob path `{pdf_rel}`: must be relative under blobs/");
    }
    let mut normals: Vec<&std::ffi::OsStr> = Vec::new();
    for comp in rel_path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::Normal(seg) => normals.push(seg),
            _ => bail!("invalid pdf_blob path `{pdf_rel}`: path traversal is not allowed"),
        }
    }
    if normals.len() < 2 || normals[0] != "blobs" {
        bail!("invalid pdf_blob path `{pdf_rel}`: must reside strictly inside library/blobs/");
    }
    let lib_dir = root.join("library");
    let blobs_dir = lib_dir.join("blobs");
    let lib_c = lib_dir
        .canonicalize()
        .with_context(|| format!("canonicalize {}", lib_dir.display()))?;
    let blobs_c = blobs_dir
        .canonicalize()
        .with_context(|| format!("canonicalize {}", blobs_dir.display()))?;
    if !blobs_c.starts_with(&lib_c) {
        bail!("library/blobs escapes library root");
    }
    let mut entry_path = blobs_c.clone();
    for seg in &normals[1..normals.len() - 1] {
        entry_path.push(seg);
        let meta = fs::symlink_metadata(&entry_path)
            .with_context(|| format!("PDF blob parent missing: {}", entry_path.display()))?;
        if meta.file_type().is_symlink() {
            bail!("intermediate symlink inside library/blobs is not allowed: `{pdf_rel}`");
        }
    }
    entry_path.push(normals[normals.len() - 1]);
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

const MAX_BIBTEX_FETCH_BYTES: usize = 512 * 1024;
pub const MAX_TRANSCRIPT_BYTES: usize = 5 * 1024 * 1024;

/// Check ISO 32000-1 `%PDF-` magic header within the first 1024 bytes (tolerant of leading UTF-8 BOM).
pub fn has_pdf_magic(bytes: &[u8]) -> bool {
    let head = &bytes[..bytes.len().min(1024)];
    head.windows(5).any(|w| w == b"%PDF-")
}

fn non_pdf_guidance_error(path: &Path) -> anyhow::Error {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .map(slugify)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "source-id".to_string());
    let detail = match ext.as_str() {
        "pptx" | "ppt" | "key" | "odp" | "docx" | "doc" | "odt" => format!(
            "`{}` is not a PDF (`.{ext}`). Register the source first (`autocrank source add --kind notes --id {stem} --citation \"...\"`), then export/convert to PDF (`soffice --headless --convert-to pdf ...` -> `autocrank source attach {stem} <file.pdf>`) or save a Markdown transcript (`autocrank source attach-transcript {stem} <transcript.md>`).",
            path.display()
        ),
        "png" | "jpg" | "jpeg" | "webp" | "heic" | "tif" | "tiff" | "mp4" | "mov" | "mkv"
        | "webm" | "mp3" | "m4a" | "wav" => format!(
            "`{}` is a media file (`.{ext}`), not a PDF. Register the source (`autocrank source add --kind notes --id {stem} --citation \"...\"`), transcribe key statements into a Markdown transcript (`autocrank source attach-transcript {stem} <transcript.md>`), and capture load-bearing theorems via `autocrank source add-excerpt`.",
            path.display()
        ),
        _ => format!(
            "`{}` is not a valid PDF (missing `%PDF-` header). For BibTeX files use `.bib`; for Markdown/text transcripts register a source (`autocrank source add --kind notes --citation \"...\"`) and run `autocrank source attach-transcript <id> {}`.",
            path.display(),
            path.display()
        ),
    };
    anyhow!("{detail}")
}

/// Detect whether `input` looks like an arXiv identifier, arXiv URL, or arXiv DOI (`10.48550/arXiv.*`)
/// and return the canonical arXiv ID (strictly validated; never matches local paths or query tails).
pub fn normalize_arxiv_id(input: &str) -> Option<String> {
    let s = input.trim();
    if s.is_empty() || s.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return None;
    }
    // Strip query / fragment before prefix checks so `.../abs/2412.04241?context=math` works.
    let no_qf = s.split(['?', '#']).next().unwrap_or(s).trim();
    let lower = no_qf.to_ascii_lowercase();
    let stripped = if let Some(rest) = lower.strip_prefix("https://arxiv.org/abs/") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("http://arxiv.org/abs/") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("https://arxiv.org/pdf/") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("http://arxiv.org/pdf/") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("https://arxiv.org/html/") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("http://arxiv.org/html/") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("https://doi.org/10.48550/arxiv.") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("http://doi.org/10.48550/arxiv.") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("https://dx.doi.org/10.48550/arxiv.") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("http://dx.doi.org/10.48550/arxiv.") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("doi:10.48550/arxiv.") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("10.48550/arxiv.") {
        &no_qf[no_qf.len() - rest.len()..]
    } else if let Some(rest) = lower.strip_prefix("arxiv:") {
        &no_qf[no_qf.len() - rest.len()..]
    } else {
        no_qf
    };
    let clean = stripped
        .trim_end_matches(".pdf")
        .trim_end_matches(".PDF")
        .trim_end_matches('/')
        .trim();

    let is_valid_version_tail = |tail: &str| -> bool {
        if tail.is_empty() {
            return true;
        }
        let Some(ver) = tail.strip_prefix('v') else {
            return false;
        };
        !ver.is_empty() && ver.len() <= 3 && ver.bytes().all(|b| b.is_ascii_digit())
    };

    // Modern form: YYMM.NNNN[N][vN] (strict full match)
    let bytes = clean.as_bytes();
    if bytes.len() >= 9 && bytes[0..4].iter().all(|b| b.is_ascii_digit()) && bytes[4] == b'.' {
        let rest = &clean[5..];
        let num_len = rest.bytes().take_while(|b| b.is_ascii_digit()).count();
        if (4..=5).contains(&num_len) && is_valid_version_tail(&rest[num_len..]) {
            return Some(clean.to_string());
        }
    }

    // Legacy form: <archive>[.<subject>]/YYMMNNN[vN] (strict full match)
    if let Some((cat, num)) = clean.split_once('/')
        && !num.contains('/')
        && !cat.is_empty()
        && !cat.starts_with('.')
        && !cat.ends_with('.')
        && !cat.contains("..")
        && cat
            .bytes()
            .all(|b| b.is_ascii_alphabetic() || b == b'-' || b == b'.')
    {
        let archive = cat.split('.').next().unwrap_or("");
        let known_archive = matches!(
            archive.to_ascii_lowercase().as_str(),
            "math"
                | "math-ph"
                | "alg-geom"
                | "dg-ga"
                | "funct-an"
                | "q-alg"
                | "solv-int"
                | "adap-org"
                | "chao-dyn"
                | "comp-gas"
                | "patt-sol"
                | "cs"
                | "stat"
                | "q-bio"
                | "q-fin"
                | "econ"
                | "eess"
                | "quant-ph"
                | "hep-th"
                | "hep-ph"
                | "hep-ex"
                | "hep-lat"
                | "gr-qc"
                | "astro-ph"
                | "cond-mat"
                | "nucl-th"
                | "nucl-ex"
                | "nlin"
                | "physics"
        );
        if known_archive {
            let num_len = num.bytes().take_while(|b| b.is_ascii_digit()).count();
            if num_len == 7 && is_valid_version_tail(&num[num_len..]) {
                return Some(clean.to_string());
            }
        }
    }
    None
}

/// Normalize a DOI string (`10.xxxx/...`, `doi:...`, `DOI: ...`, `https://doi.org/...`, `http(s)://dx.doi.org/...`).
/// Rejects whitespace, control chars, `?`, `#`, `\`, and `.` / `..` path segments.
pub fn normalize_doi(input: &str) -> Option<String> {
    let mut s = input.trim();
    if s.is_empty() {
        return None;
    }
    let low = s.to_ascii_lowercase();
    for prefix in [
        "https://doi.org/",
        "http://doi.org/",
        "https://dx.doi.org/",
        "http://dx.doi.org/",
        "doi:",
    ] {
        if let Some(rest) = low.strip_prefix(prefix) {
            s = s[s.len() - rest.len()..].trim();
            break;
        }
    }
    // Trim trailing prose punctuation (keep balanced parens inside DOIs like `10.1002/(SICI)...`).
    while let Some(last) = s.chars().last() {
        match last {
            '.' | ',' | ';' => s = &s[..s.len() - last.len_utf8()],
            ')' if s.matches(')').count() > s.matches('(').count() => {
                s = &s[..s.len() - 1];
            }
            _ => break,
        }
    }
    if s.is_empty()
        || s.bytes()
            .any(|b| b <= 0x20 || b == 0x7f || matches!(b, b'?' | b'#' | b'\\'))
    {
        return None;
    }
    let (prefix, suffix) = s.split_once('/')?;
    let reg = prefix.strip_prefix("10.")?;
    if !(4..=9).contains(&reg.len()) || !reg.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if suffix.is_empty() || suffix.split('/').any(|seg| seg == "." || seg == "..") {
        return None;
    }
    Some(s.to_string())
}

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

/// Parse `stacks:004Z` or `https://stacks.math.columbia.edu/tag/004Z` (never matches PDF download URLs).
pub fn parse_stacks_tag(input: &str) -> Option<String> {
    let s = input.trim();
    let no_qf = s
        .split(['?', '#'])
        .next()
        .unwrap_or(s)
        .trim_end_matches('/');
    let low = no_qf.to_ascii_lowercase();
    let raw_tag = if let Some(rest) = low.strip_prefix("stacks:") {
        rest.trim()
    } else {
        low.strip_prefix("https://stacks.math.columbia.edu/tag/")
            .or_else(|| low.strip_prefix("http://stacks.math.columbia.edu/tag/"))?
            .trim()
    };
    let tag = raw_tag.strip_prefix("tag ").unwrap_or(raw_tag).trim();
    if is_four_char_tag(tag) {
        Some(tag.to_ascii_uppercase())
    } else {
        None
    }
}

/// Parse `kerodon:0003` or `https://kerodon.net/tag/0003`.
pub fn parse_kerodon_tag(input: &str) -> Option<String> {
    let s = input.trim();
    let no_qf = s
        .split(['?', '#'])
        .next()
        .unwrap_or(s)
        .trim_end_matches('/');
    let low = no_qf.to_ascii_lowercase();
    let raw_tag = if let Some(rest) = low.strip_prefix("kerodon:") {
        rest.trim()
    } else {
        low.strip_prefix("https://kerodon.net/tag/")
            .or_else(|| low.strip_prefix("http://kerodon.net/tag/"))?
            .trim()
    };
    let tag = raw_tag.strip_prefix("tag ").unwrap_or(raw_tag).trim();
    if is_four_char_tag(tag) {
        Some(tag.to_ascii_uppercase())
    } else {
        None
    }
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

fn is_stacks_url(url: &str) -> bool {
    parse_http_host_and_path(url).is_some_and(|(host, _)| host == "stacks.math.columbia.edu")
}

fn is_kerodon_url(url: &str) -> bool {
    parse_http_host_and_path(url)
        .is_some_and(|(host, _)| host == "kerodon.net" || host == "www.kerodon.net")
}

fn is_mathlib_docs_url(url: &str) -> bool {
    parse_http_host_and_path(url).is_some_and(|(host, path)| {
        host == "leanprover-community.github.io"
            && (path == "/mathlib4_docs" || path.starts_with("/mathlib4_docs/"))
    })
}

fn is_stacks_source(src: &LibrarySource) -> bool {
    src.url.as_deref().is_some_and(is_stacks_url)
}

fn is_kerodon_source(src: &LibrarySource) -> bool {
    src.url.as_deref().is_some_and(is_kerodon_url)
}

fn is_mathlib_source(src: &LibrarySource) -> bool {
    src.url.as_deref().is_some_and(is_mathlib_docs_url)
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
        if is_stacks_source(src) {
            let tag = loc
                .strip_prefix("Tag ")
                .or_else(|| loc.strip_prefix("tag "))
                .unwrap_or(loc)
                .trim();
            if is_four_char_tag(tag) {
                return Some(format!(
                    "https://stacks.math.columbia.edu/tag/{}",
                    tag.to_ascii_uppercase()
                ));
            }
        }
        if is_kerodon_source(src) {
            let tag = loc
                .strip_prefix("Tag ")
                .or_else(|| loc.strip_prefix("tag "))
                .unwrap_or(loc)
                .trim();
            if is_four_char_tag(tag) {
                return Some(format!(
                    "https://kerodon.net/tag/{}",
                    tag.to_ascii_uppercase()
                ));
            }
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

const MAX_ARXIV_XML_BYTES: u64 = 2 * 1024 * 1024;
const MAX_PDF_FETCH_BYTES: u64 = 150 * 1024 * 1024;
const MAX_EPRINT_FETCH_BYTES: u64 = 100 * 1024 * 1024;
const MAX_EPRINT_UNCOMPRESSED_BYTES: u64 = 100 * 1024 * 1024;
const MAX_EPRINT_FILES: usize = 2_000;

fn is_safe_public_ipv4(ip: std::net::Ipv4Addr) -> bool {
    let octets = ip.octets();
    let is_cgnat = octets[0] == 100 && (octets[1] & 0b1100_0000) == 64;
    !(ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_broadcast()
        || ip.is_multicast()
        || is_cgnat)
}

fn is_safe_public_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => is_safe_public_ipv4(v4),
        std::net::IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_safe_public_ipv4(v4);
            }
            let seg0 = v6.segments()[0];
            let is_unique_local = (seg0 & 0xfe00) == 0xfc00;
            let is_link_local = (seg0 & 0xffc0) == 0xfe80;
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || is_unique_local
                || is_link_local)
        }
    }
}

fn is_safe_public_https_url(u: &url::Url) -> bool {
    if u.scheme() != "https" {
        return false;
    }
    match u.host() {
        Some(url::Host::Domain(dom)) => {
            let low = dom.trim_end_matches('.').to_ascii_lowercase();
            #[expect(
                clippy::case_sensitive_file_extension_comparisons,
                reason = "lowercased DNS domain suffix, not a file extension"
            )]
            let is_local_domain = low.ends_with(".local");
            !(low.is_empty()
                || low == "localhost"
                || low.ends_with(".localhost")
                || is_local_domain
                || low.ends_with(".internal")
                || low.ends_with(".home.arpa"))
        }
        Some(url::Host::Ipv4(ip)) => is_safe_public_ipv4(ip),
        Some(url::Host::Ipv6(ip)) => is_safe_public_ip(std::net::IpAddr::V6(ip)),
        None => false,
    }
}

fn is_safe_arxiv_https_url(u: &url::Url) -> bool {
    if u.scheme() != "https" {
        return false;
    }
    match u.host() {
        Some(url::Host::Domain(dom)) => {
            let low = dom.trim_end_matches('.').to_ascii_lowercase();
            low == "arxiv.org" || low == "export.arxiv.org"
        }
        _ => false,
    }
}

/// DNS resolver that rejects loopback, private, link-local, ULA, and CGNAT addresses
/// at connection time (closing DNS-rebinding and private-DNS SSRF vectors).
struct SafePublicDnsResolver;

impl reqwest::dns::Resolve for SafePublicDnsResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let resolved = tokio::net::lookup_host((host.as_str(), 0)).await?;
            let public_addrs: Vec<std::net::SocketAddr> =
                resolved.filter(|sa| is_safe_public_ip(sa.ip())).collect();
            if public_addrs.is_empty() {
                let err: Box<dyn std::error::Error + Send + Sync> = Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!("blocked connection to non-public IP address for `{host}`"),
                ));
                return Err(err);
            }
            let iter: reqwest::dns::Addrs = Box::new(public_addrs.into_iter());
            Ok(iter)
        })
    }
}

#[derive(Clone, Copy)]
enum LibraryHttpPolicy {
    Doi,
    Arxiv,
    PublicHttps,
}

fn build_safe_library_http_client(
    policy: LibraryHttpPolicy,
    timeout_secs: u64,
) -> Result<reqwest::Client> {
    let redirect = reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= 5 {
            attempt.error("too many redirects")
        } else {
            let allowed = match policy {
                LibraryHttpPolicy::Arxiv => is_safe_arxiv_https_url(attempt.url()),
                LibraryHttpPolicy::Doi | LibraryHttpPolicy::PublicHttps => {
                    is_safe_public_https_url(attempt.url())
                }
            };
            if !allowed {
                attempt.error("blocked disallowed, non-HTTPS, or private/loopback redirect target")
            } else {
                attempt.follow()
            }
        }
    });
    Ok(reqwest::Client::builder()
        .user_agent("autocrank/0.1 (math research workbench)")
        .connect_timeout(std::time::Duration::from_secs(20))
        .timeout(std::time::Duration::from_secs(timeout_secs))
        .dns_resolver(std::sync::Arc::new(SafePublicDnsResolver))
        .redirect(redirect)
        .build()?)
}

async fn read_bounded_bytes(
    mut resp: reqwest::Response,
    max_bytes: u64,
    label: &str,
) -> Result<Vec<u8>> {
    if let Some(cl) = resp.content_length()
        && cl > max_bytes
    {
        bail!("{label} exceeds {max_bytes} byte limit ({cl} bytes declared)");
    }
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if (buf.len() as u64).saturating_add(chunk.len() as u64) > max_bytes {
            bail!("{label} exceeded {max_bytes} byte limit");
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

fn remove_local_text_cache(lib_dir: &Path, slug: &str) {
    if !is_valid_slug(slug) {
        return;
    }
    let cache_dir = lib_dir.join("cache");
    if let Ok(p) = safe_join_strict_child(&cache_dir, &format!("{slug}.pages.txt")) {
        let _ = fs::remove_file(p);
    }
}

/// Decompress gzip bytes using `gunzip -c` with a strict output byte cap and timeout
/// (blocking decompression bombs before touching disk). Returns `Ok(None)` if input is not gzip.
async fn bounded_gunzip(raw_bytes: &[u8], max_bytes: u64) -> Result<Option<Vec<u8>>> {
    if raw_bytes.len() < 2 || raw_bytes[0] != 0x1f || raw_bytes[1] != 0x8b {
        return Ok(None);
    }
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut child = Command::new("gunzip")
        .arg("-c")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .context("failed spawning `gunzip -c`")?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| anyhow!("missing gunzip stdin"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| anyhow!("missing gunzip stdout"))?;
    let input = raw_bytes.to_vec();
    let work = async move {
        let write_fut = async move {
            let _ = stdin.write_all(&input).await;
            let _ = stdin.shutdown().await;
        };
        let read_fut = async move {
            let mut out = Vec::new();
            let mut limited = stdout.take(max_bytes.saturating_add(1));
            limited.read_to_end(&mut out).await?;
            Ok::<Vec<u8>, std::io::Error>(out)
        };
        let ((), read_res) = tokio::join!(write_fut, read_fut);
        let out = read_res?;
        if (out.len() as u64) > max_bytes {
            let _ = child.kill().await;
            bail!("arXiv e-print decompressed payload exceeded {max_bytes} byte limit");
        }
        let status = child.wait().await?;
        if !status.success() {
            return Ok(None);
        }
        Ok(Some(out))
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), work)
        .await
        .map_err(|_| anyhow!("gunzip timed out while unpacking arXiv e-print"))?
}

fn parse_tar_octal(field: &[u8]) -> Option<u64> {
    if field.first().is_some_and(|&b| b & 0x80 != 0) {
        // GNU base-256 positive integer encoding
        let mut v = u64::from(field[0] & 0x7f);
        for &b in &field[1..] {
            v = v.checked_shl(8)?.checked_add(u64::from(b))?;
        }
        return Some(v);
    }
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let s = std::str::from_utf8(&field[..end]).ok()?.trim();
    if s.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(s, 8).ok()
}

fn verify_tar_header_checksum(hdr: &[u8; 512]) -> bool {
    let Some(expected) = parse_tar_octal(&hdr[148..156]) else {
        return false;
    };
    let mut unsigned_sum: u64 = 0;
    let mut signed_sum: i64 = 0;
    for (idx, &b) in hdr.iter().enumerate() {
        let val = if (148..156).contains(&idx) { b' ' } else { b };
        unsigned_sum += u64::from(val);
        signed_sum += i64::from(val as i8);
    }
    unsigned_sum == expected || (signed_sum >= 0 && signed_sum as u64 == expected)
}

fn parse_tar_cstr(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).to_string()
}

fn parse_pax_path(payload: &[u8]) -> Option<String> {
    let mut pos = 0usize;
    while pos < payload.len() {
        let sp = payload[pos..].iter().position(|&b| b == b' ')?;
        let len_str = std::str::from_utf8(&payload[pos..pos + sp]).ok()?;
        let rec_len: usize = len_str.parse().ok()?;
        if rec_len == 0 || pos + rec_len > payload.len() {
            break;
        }
        let rec = &payload[pos + sp + 1..pos + rec_len];
        let rec = rec.strip_suffix(b"\n").unwrap_or(rec);
        if let Some(val) = rec.strip_prefix(b"path=") {
            return Some(String::from_utf8_lossy(val).to_string());
        }
        pos += rec_len;
    }
    None
}

/// Pure-Rust safe POSIX/ustar/GNU/PAX tar extractor: extracts ONLY regular files and directories
/// strictly inside `tex_dir`, silently ignoring symlinks, hardlinks, FIFOs, and device nodes,
/// rejecting path traversal (`..` / absolute paths), and enforcing file-count and byte caps.
/// Returns `Ok(true)` if `tar_bytes` was recognized as a tar archive, `Ok(false)` otherwise.
fn try_extract_tar_safe(tar_bytes: &[u8], tex_dir: &Path) -> Result<bool> {
    if tar_bytes.len() < 512 {
        return Ok(false);
    }
    let first_hdr: &[u8; 512] = tar_bytes[..512]
        .try_into()
        .map_err(|_| anyhow!("invalid tar header slice"))?;
    if first_hdr.iter().all(|&b| b == 0) || !verify_tar_header_checksum(first_hdr) {
        return Ok(false);
    }
    let tex_c = tex_dir.canonicalize()?;
    let mut offset = 0usize;
    let mut file_count = 0usize;
    let mut total_written = 0u64;
    let mut next_long_name: Option<String> = None;

    while offset + 512 <= tar_bytes.len() {
        let hdr: &[u8; 512] = tar_bytes[offset..offset + 512]
            .try_into()
            .map_err(|_| anyhow!("invalid tar header"))?;
        offset += 512;
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        if !verify_tar_header_checksum(hdr) {
            bail!("corrupt tar header checksum in arXiv e-print");
        }
        let size = parse_tar_octal(&hdr[124..136])
            .ok_or_else(|| anyhow!("invalid tar entry size in arXiv e-print"))?;
        let padded = ((size as usize).saturating_add(511) / 512).saturating_mul(512);
        if offset.saturating_add(size as usize) > tar_bytes.len() {
            bail!("truncated tar entry in arXiv e-print");
        }
        let payload = &tar_bytes[offset..offset + size as usize];
        offset = offset.saturating_add(padded).min(tar_bytes.len());

        let typeflag = hdr[156];
        if typeflag == b'L' {
            // GNU LongName for next entry
            next_long_name = Some(parse_tar_cstr(payload));
            continue;
        }
        if typeflag == b'x' {
            if let Some(p) = parse_pax_path(payload) {
                next_long_name = Some(p);
            }
            continue;
        }
        if typeflag == b'g' || typeflag == b'K' {
            continue;
        }

        let raw_name = if let Some(long) = next_long_name.take() {
            long
        } else {
            let name = parse_tar_cstr(&hdr[0..100]);
            let prefix = if &hdr[257..262] == b"ustar" {
                parse_tar_cstr(&hdr[345..500])
            } else {
                String::new()
            };
            if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            }
        };

        // Only extract regular files (0 / NUL) and directories (5); skip symlinks (2),
        // hardlinks (1), devices (3/4), FIFOs (6), and unknown types safely.
        if !matches!(typeflag, b'0' | 0 | b'5') {
            continue;
        }

        let clean = raw_name
            .trim()
            .trim_start_matches("./")
            .trim_end_matches('/');
        if clean.is_empty() || clean == "." {
            continue;
        }
        if clean.contains('\0') || clean.contains('\\') {
            bail!("invalid path `{clean}` in arXiv tarball");
        }
        let dest = safe_join_strict_child(&tex_c, clean)
            .with_context(|| format!("rejected unsafe tar entry path `{raw_name}`"))?;

        if typeflag == b'5' {
            fs::create_dir_all(&dest)?;
            continue;
        }

        file_count += 1;
        if file_count > MAX_EPRINT_FILES {
            bail!("arXiv tarball exceeds {MAX_EPRINT_FILES} file limit");
        }
        total_written = total_written.saturating_add(size);
        if total_written > MAX_EPRINT_UNCOMPRESSED_BYTES {
            bail!("arXiv tarball exceeds {MAX_EPRINT_UNCOMPRESSED_BYTES} uncompressed byte cap");
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, payload)?;
    }
    Ok(true)
}

/// Safely unpack an arXiv e-print payload (`.tar.gz`, `.tar`, single `.tex.gz`, or plain `.tex`)
/// into `tex_dir` without ever invoking `tar -xzf` or allowing symlinks, hardlinks, traversal,
/// or decompression bombs.
async fn unpack_arxiv_eprint_safe(raw_bytes: &[u8], tex_dir: &Path) -> Result<bool> {
    if raw_bytes.is_empty() || raw_bytes.starts_with(b"%PDF") {
        return Ok(false);
    }
    if tex_dir.exists() {
        fs::remove_dir_all(tex_dir)?;
    }
    fs::create_dir_all(tex_dir)?;

    let maybe_gunzipped = bounded_gunzip(raw_bytes, MAX_EPRINT_UNCOMPRESSED_BYTES).await?;
    let payload: &[u8] = maybe_gunzipped.as_deref().unwrap_or(raw_bytes);

    let extracted_tar = try_extract_tar_safe(payload, tex_dir)?;
    if !extracted_tar
        && !payload.is_empty()
        && (maybe_gunzipped.is_some()
            || payload.windows(14).any(|w| w == b"\\documentclass")
            || payload.windows(6).any(|w| w == b"\\begin"))
    {
        fs::write(tex_dir.join("main.tex"), payload)?;
    }

    let has_tex = dir_has_tex_files(tex_dir);
    if !has_tex {
        let _ = fs::remove_dir_all(tex_dir);
    }
    Ok(has_tex)
}

fn decode_xml_entities(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(amp) = rest.find('&') {
        out.push_str(&rest[..amp]);
        let after_amp = &rest[amp + 1..];
        if let Some(semi) = after_amp.find(';') {
            let entity = &after_amp[..semi];
            let decoded = match entity {
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "amp" => Some('&'),
                _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                    u32::from_str_radix(&entity[2..], 16)
                        .ok()
                        .and_then(char::from_u32)
                }
                _ if entity.starts_with('#') => {
                    entity[1..].parse::<u32>().ok().and_then(char::from_u32)
                }
                _ => None,
            };
            if let Some(ch) = decoded {
                out.push(ch);
                rest = &after_amp[semi + 1..];
                continue;
            }
        }
        out.push('&');
        rest = after_amp;
    }
    out.push_str(rest);
    out
}

/// Find the next opening `<tag ...>` (respecting tag-name boundaries), returning
/// `(start_offset, after_gt_offset, is_self_closing)`.
fn find_xml_open_tag(xml: &str, tag: &str) -> Option<(usize, usize, bool)> {
    let open = format!("<{tag}");
    let bytes = xml.as_bytes();
    let mut search = 0usize;
    while let Some(rel) = xml[search..].find(&open) {
        let start = search + rel;
        let name_end = start + open.len();
        let next_byte = bytes.get(name_end).copied();
        let valid_boundary =
            next_byte.is_some_and(|b| matches!(b, b'>' | b'/') || b.is_ascii_whitespace());
        if !valid_boundary {
            search = name_end;
            continue;
        }
        let gt_rel = xml[name_end..].find('>')?;
        let gt_idx = name_end + gt_rel;
        let self_closing = xml[name_end..gt_idx].trim_end().ends_with('/');
        return Some((start, gt_idx + 1, self_closing));
    }
    None
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let close = format!("</{tag}>");
    let mut cursor = xml;
    while let Some((_, after_gt, self_closing)) = find_xml_open_tag(cursor, tag) {
        if self_closing {
            cursor = &cursor[after_gt..];
            continue;
        }
        let end = cursor[after_gt..].find(&close)? + after_gt;
        return Some(
            decode_xml_entities(&cursor[after_gt..end])
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" "),
        );
    }
    None
}

fn extract_arxiv_citation(atom_xml: &str, arxiv_id: &str) -> String {
    let mut entry = atom_xml;
    let mut search = atom_xml;
    while let Some((start, after_gt, self_closing)) = find_xml_open_tag(search, "entry") {
        if self_closing {
            search = &search[after_gt..];
            continue;
        }
        entry = &search[start..];
        break;
    }
    let title = extract_xml_tag(entry, "title").unwrap_or_else(|| format!("arXiv:{arxiv_id}"));
    let year = extract_xml_tag(entry, "published")
        .map(|d| d.chars().take(4).collect::<String>())
        .unwrap_or_default();
    let mut authors = Vec::new();
    let mut cursor = entry;
    while let Some((_, after_gt, self_closing)) = find_xml_open_tag(cursor, "author") {
        let rest = &cursor[after_gt..];
        if self_closing {
            cursor = rest;
            continue;
        }
        if let Some(a_end) = rest.find("</author>") {
            if let Some(name) = extract_xml_tag(&rest[..a_end], "name") {
                authors.push(name);
            }
            cursor = &rest[a_end + "</author>".len()..];
        } else {
            break;
        }
    }
    let author_str = match authors.len() {
        0 => String::new(),
        1 => format!("{}, ", authors[0]),
        2 => format!("{} & {}, ", authors[0], authors[1]),
        _ => format!("{} et al., ", authors[0]),
    };
    if year.is_empty() {
        format!("{author_str}{title} (arXiv:{arxiv_id})")
    } else {
        format!("{author_str}{title} ({year}, arXiv:{arxiv_id})")
    }
}

/// Add an arXiv paper into `library/`: fetches Atom metadata, PDF blob, and raw `.tex` source.
pub async fn add_arxiv_source(
    root: &Path,
    arxiv_id: &str,
    explicit_id: Option<&str>,
) -> Result<(String, LibrarySource)> {
    let lib_dir = root.join("library");
    let blobs_dir = lib_dir.join("blobs");
    fs::create_dir_all(&blobs_dir)?;
    fs::create_dir_all(lib_dir.join("excerpts"))?;

    let mut index = load_library_index_strict(root)?;
    let slug = match explicit_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) if is_valid_slug(s) => s.to_string(),
        Some(s) => slugify(s),
        None => slugify(&format!("arxiv-{arxiv_id}")),
    };
    if index.sources.contains_key(&slug) {
        bail!(
            "source `{slug}` already exists; use `autocrank source fetch` to re-hydrate or `autocrank source edit {slug}` to update metadata, or choose another `--id`"
        );
    }

    let client = build_safe_library_http_client(LibraryHttpPolicy::Arxiv, 60)?;

    // 1. Metadata
    let api_url = format!("https://export.arxiv.org/api/query?id_list={arxiv_id}");
    let (citation, metadata_ok) = match client.get(&api_url).send().await {
        Ok(resp) if resp.status().is_success() => {
            match read_bounded_bytes(resp, MAX_ARXIV_XML_BYTES, "arXiv Atom XML").await {
                Ok(raw) => {
                    let xml = String::from_utf8_lossy(&raw);
                    (extract_arxiv_citation(&xml, arxiv_id), true)
                }
                Err(_) => (format!("arXiv:{arxiv_id}"), false),
            }
        }
        _ => (format!("arXiv:{arxiv_id}"), false),
    };

    // 2. PDF download
    let pdf_rel = format!("blobs/{slug}.pdf");
    let pdf_path = safe_join_strict_child(&blobs_dir, &format!("{slug}.pdf"))?;
    let pdf_url = format!("https://arxiv.org/pdf/{arxiv_id}.pdf");
    let mut sha256 = None;
    let mut has_pdf = false;
    if let Ok(resp) = client.get(&pdf_url).send().await
        && resp.status().is_success()
    {
        let bytes = read_bounded_bytes(resp, MAX_PDF_FETCH_BYTES, "arXiv PDF").await?;
        if bytes.starts_with(b"%PDF") {
            sha256 = Some(sha256_bytes(&bytes));
            crate::workspace::atomic_write_bytes(&pdf_path, &bytes)?;
            has_pdf = true;
        }
    }

    // 3. Raw TeX e-print download & safe unpack
    let tex_rel = format!("blobs/{slug}-src");
    let tex_dir = safe_join_strict_child(&blobs_dir, &format!("{slug}-src"))?;
    let eprint_url = format!("https://arxiv.org/e-print/{arxiv_id}");
    let mut has_tex = false;
    if let Ok(resp) = client.get(&eprint_url).send().await
        && resp.status().is_success()
    {
        let bytes = read_bounded_bytes(resp, MAX_EPRINT_FETCH_BYTES, "arXiv e-print").await?;
        has_tex = unpack_arxiv_eprint_safe(&bytes, &tex_dir).await?;
    }

    if !metadata_ok && !has_pdf && !has_tex {
        bail!("failed to reach arXiv for `{arxiv_id}` (offline or rate-limited)");
    }

    // Extract page text cache if born-digital PDF and no TeX
    let mut text_cache = None;
    if has_pdf && !has_tex {
        text_cache = try_extract_pdf_pages(&lib_dir, &slug, &pdf_path).await;
    }

    let provenance = if has_tex {
        SourceProvenance::OpenedTex
    } else if has_pdf {
        SourceProvenance::LocalPdf
    } else {
        SourceProvenance::AbstractOnly
    };

    let entry = LibrarySource {
        citation,
        provenance,
        kind: Some(SourceKind::Arxiv),
        arxiv_id: Some(arxiv_id.to_string()),
        doi: None,
        url: None,
        pdf_url: None,
        identifier: None,
        bibtex: None,
        ref_note: if has_tex {
            "arXiv PDF + raw LaTeX source fetched".into()
        } else if has_pdf {
            "arXiv PDF fetched (no TeX source available)".into()
        } else {
            "arXiv metadata only (offline or PDF unavailable)".into()
        },
        pdf_blob: has_pdf.then_some(pdf_rel),
        tex_dir: has_tex.then_some(tex_rel),
        text_cache,
        transcript: None,
        sha256,
    };

    index.sources.insert(slug.clone(), entry.clone());
    save_library_index(root, &index)?;
    Ok((slug, entry))
}

fn dir_has_tex_files_depth(dir: &Path, depth: usize) -> bool {
    if depth > 6 {
        return false;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for e in entries.filter_map(|x| x.ok()) {
        let Ok(ft) = e.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let p = e.path();
        if ft.is_dir() {
            if dir_has_tex_files_depth(&p, depth + 1) {
                return true;
            }
        } else if p
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("tex"))
        {
            return true;
        }
    }
    false
}

fn dir_has_tex_files(dir: &Path) -> bool {
    dir_has_tex_files_depth(dir, 0)
}

/// Extract page-indexed text using `pdftotext` if installed. Returns relative cache path only if
/// the PDF actually has a usable text layer (not an image-only scan).
async fn try_extract_pdf_pages(lib_dir: &Path, slug: &str, pdf_path: &Path) -> Option<String> {
    if !is_valid_slug(slug) {
        return None;
    }
    let out = Command::new("pdftotext")
        .args([pdf_path.to_str()?, "-"])
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let non_ws = text.chars().filter(|c| !c.is_whitespace()).count();
    if non_ws < 120 {
        // Likely scanned / image-only PDF
        return None;
    }
    let cache_dir = lib_dir.join("cache");
    fs::create_dir_all(&cache_dir).ok()?;
    let rel = format!("cache/{slug}.pages.txt");
    let dest = safe_join_strict_child(&cache_dir, &format!("{slug}.pages.txt")).ok()?;
    let mut formatted = String::new();
    for (idx, page) in text.split('\x0c').enumerate() {
        if page.trim().is_empty() {
            continue;
        }
        formatted.push_str(&format!("=== PAGE {} ===\n{}\n", idx + 1, page.trim()));
    }
    fs::write(dest, formatted).ok()?;
    Some(rel)
}

#[derive(Debug, Default, Clone)]
pub struct PdfAddOptions<'a> {
    pub citation: Option<&'a str>,
    pub explicit_id: Option<&'a str>,
    pub kind: Option<SourceKind>,
    pub doi: Option<&'a str>,
    pub url: Option<&'a str>,
    pub identifier: Option<&'a str>,
    pub ref_note: Option<&'a str>,
    pub use_symlink: bool,
    pub scanned: bool,
    pub unrefereed: bool,
    pub transcript: Option<&'a Path>,
}

/// Register a local PDF file (copying or symlinking into `library/blobs/`).
/// Detects automatically via `pdftotext` whether it's born-digital (`local_pdf`) or a scan (`scanned_pdf`).
#[cfg(test)]
pub async fn add_local_pdf(
    root: &Path,
    pdf_src: &Path,
    citation: Option<&str>,
    explicit_id: Option<&str>,
    use_symlink: bool,
) -> Result<(String, LibrarySource)> {
    add_local_pdf_with_options(
        root,
        pdf_src,
        &PdfAddOptions {
            citation,
            explicit_id,
            use_symlink,
            ..Default::default()
        },
    )
    .await
}

pub async fn add_local_pdf_with_options(
    root: &Path,
    pdf_src: &Path,
    opts: &PdfAddOptions<'_>,
) -> Result<(String, LibrarySource)> {
    if !pdf_src.is_file() {
        bail!("PDF file not found: {}", pdf_src.display());
    }
    let bytes = fs::read(pdf_src)?;
    if !has_pdf_magic(&bytes) {
        return Err(non_pdf_guidance_error(pdf_src));
    }
    let lib_dir = root.join("library");
    let blobs_dir = lib_dir.join("blobs");
    fs::create_dir_all(&blobs_dir)?;
    fs::create_dir_all(lib_dir.join("excerpts"))?;

    let stem = pdf_src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("source");
    let mut index = load_library_index_strict(root)?;
    let slug = match opts.explicit_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            let cand = if is_valid_slug(s) {
                s.to_string()
            } else {
                slugify(s)
            };
            if index.sources.contains_key(&cand) {
                bail!(
                    "source `{cand}` already exists; use `autocrank source edit {cand}` to update metadata or choose another `--id`"
                );
            }
            cand
        }
        None => {
            let base = slugify(stem);
            next_unique_pdf_source_slug(&index.sources, &blobs_dir, &base)
        }
    };

    let sha = sha256_bytes(&bytes);
    let pdf_rel = format!("blobs/{slug}.pdf");
    let lib_c = lib_dir.canonicalize()?;
    let blobs_c = blobs_dir.canonicalize()?;
    if !blobs_c.starts_with(&lib_c) {
        bail!("library/blobs escapes library root");
    }
    let dest = blobs_c.join(format!("{slug}.pdf"));
    if dest.symlink_metadata().is_ok() {
        fs::remove_file(&dest)?;
    }
    if opts.use_symlink {
        #[cfg(unix)]
        std::os::unix::fs::symlink(pdf_src.canonicalize()?, &dest)?;
        #[cfg(not(unix))]
        fs::write(&dest, &bytes)?;
    } else {
        fs::write(&dest, &bytes)?;
    }

    let text_cache = if opts.scanned {
        remove_local_text_cache(&lib_dir, &slug);
        None
    } else {
        try_extract_pdf_pages(&lib_dir, &slug, &dest).await
    };
    let provenance = if opts.unrefereed {
        SourceProvenance::UnrefereedPreprint
    } else if opts.scanned || text_cache.is_none() {
        SourceProvenance::ScannedPdf
    } else {
        SourceProvenance::LocalPdf
    };

    let clean_doi = opts.doi.and_then(normalize_doi);
    let clean_url = opts
        .url
        .map(str::trim)
        .filter(|u| crate::model::is_safe_http_url(u))
        .map(str::to_string);
    let default_note = if opts.scanned {
        "Scanned/handwritten PDF (`--scanned`); inspect visually via `source render-page` or attach a transcript.".to_string()
    } else if text_cache.is_some() {
        "Local PDF indexed by page; create verified excerpts for load-bearing theorems.".to_string()
    } else {
        "Scanned/unindexed PDF; transcribe specific theorems into excerpts and verify side-by-side."
            .to_string()
    };

    let mut entry = LibrarySource {
        citation: opts.citation.unwrap_or(stem).to_string(),
        provenance,
        kind: Some(opts.kind.unwrap_or(SourceKind::Pdf)),
        arxiv_id: None,
        doi: clean_doi,
        url: clean_url,
        pdf_url: None,
        identifier: opts
            .identifier
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        bibtex: None,
        ref_note: opts
            .ref_note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(default_note),
        pdf_blob: Some(pdf_rel),
        tex_dir: None,
        text_cache,
        transcript: None,
        sha256: Some(sha),
    };

    index.sources.insert(slug.clone(), entry.clone());
    save_library_index(root, &index)?;
    if let Some(tr_path) = opts.transcript {
        let _ = attach_transcript(root, &slug, tr_path)?;
        if let Some(refreshed) = load_library_index_strict(root)?.sources.get(&slug).cloned() {
            entry = refreshed;
        }
    }
    Ok((slug, entry))
}

/// Download a direct HTTP/HTTPS PDF URL into `library/blobs/`, index pages via `pdftotext`,
/// and store its canonical PDF URL so `autocrank source fetch` can re-hydrate it after `git clone`.
pub async fn add_url_pdf(
    root: &Path,
    url: &str,
    citation: Option<&str>,
    explicit_id: Option<&str>,
) -> Result<(String, LibrarySource)> {
    add_url_pdf_with_options(
        root,
        url,
        &PdfAddOptions {
            citation,
            explicit_id,
            ..Default::default()
        },
    )
    .await
}

pub async fn add_url_pdf_with_options(
    root: &Path,
    url: &str,
    opts: &PdfAddOptions<'_>,
) -> Result<(String, LibrarySource)> {
    let trimmed = url.trim();
    let parsed_url = url::Url::parse(trimmed)
        .with_context(|| format!("expected a valid https:// PDF URL, got `{trimmed}`"))?;
    if !is_safe_public_https_url(&parsed_url) {
        bail!(
            "refusing to fetch non-HTTPS or private/loopback PDF URL `{trimmed}` (only public https:// URLs are allowed)"
        );
    }

    let url_stem = trimmed
        .split(['?', '#'])
        .next()
        .unwrap_or(trimmed)
        .rsplit('/')
        .next()
        .unwrap_or("paper")
        .trim_end_matches(".pdf")
        .trim_end_matches(".PDF");
    let stem = if url_stem.is_empty() {
        "paper"
    } else {
        url_stem
    };

    let lib_dir = root.join("library");
    let blobs_dir = lib_dir.join("blobs");
    fs::create_dir_all(&blobs_dir)?;
    let mut index = load_library_index_strict(root)?;
    let slug = match opts.explicit_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            let cand = if is_valid_slug(s) {
                s.to_string()
            } else {
                slugify(s)
            };
            if index.sources.contains_key(&cand) {
                bail!(
                    "source `{cand}` already exists; use `autocrank source edit {cand}` to update metadata or choose another `--id`"
                );
            }
            cand
        }
        None => {
            let base = slugify(stem);
            next_unique_pdf_source_slug(&index.sources, &blobs_dir, &base)
        }
    };

    let client = build_safe_library_http_client(LibraryHttpPolicy::PublicHttps, 60)?;
    let resp = client
        .get(parsed_url)
        .send()
        .await
        .with_context(|| format!("failed to fetch `{trimmed}`"))?;
    let status = resp.status();
    if !status.is_success() {
        bail!("HTTP {status} fetching `{trimmed}`");
    }
    let bytes = read_bounded_bytes(resp, MAX_PDF_FETCH_BYTES, "PDF download").await?;
    if !has_pdf_magic(&bytes) {
        bail!(
            "URL `{trimmed}` did not return a PDF payload (missing `%PDF-` header). To cite a webpage or reference without a PDF, use `autocrank source add --citation \"...\" --url \"{trimmed}\"`."
        );
    }

    let sha = sha256_bytes(&bytes);
    let pdf_rel = format!("blobs/{slug}.pdf");
    let dest = safe_join_strict_child(&blobs_dir, &format!("{slug}.pdf"))?;
    crate::workspace::atomic_write_bytes(&dest, &bytes)?;

    let text_cache = if opts.scanned {
        remove_local_text_cache(&lib_dir, &slug);
        None
    } else {
        try_extract_pdf_pages(&lib_dir, &slug, &dest).await
    };
    let provenance = if opts.unrefereed {
        SourceProvenance::UnrefereedPreprint
    } else if opts.scanned || text_cache.is_none() {
        SourceProvenance::ScannedPdf
    } else {
        SourceProvenance::LocalPdf
    };
    let default_note = if opts.scanned {
        "Direct PDF downloaded (`--scanned`); inspect visually via `source render-page` or attach a transcript.".to_string()
    } else if text_cache.is_some() {
        "Direct PDF downloaded & indexed by page; visually verify dense math pages via `source render-page`.".to_string()
    } else {
        "Direct PDF downloaded (unindexed/scanned); transcribe excerpts visually via `source render-page`.".to_string()
    };

    let entry = LibrarySource {
        citation: opts.citation.unwrap_or(stem).to_string(),
        provenance,
        kind: Some(opts.kind.unwrap_or(SourceKind::Pdf)),
        arxiv_id: None,
        doi: opts.doi.and_then(normalize_doi),
        url: None,
        pdf_url: Some(trimmed.to_string()),
        identifier: opts
            .identifier
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        bibtex: None,
        ref_note: opts
            .ref_note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(default_note),
        pdf_blob: Some(pdf_rel),
        tex_dir: None,
        text_cache,
        transcript: None,
        sha256: Some(sha),
    };

    index.sources.insert(slug.clone(), entry.clone());
    save_library_index(root, &index)?;
    Ok((slug, entry))
}

/// Collect `.pdf` files from a mix of files and directories in deterministic sorted order.
pub fn collect_pdf_files(paths: &[PathBuf]) -> Vec<PathBuf> {
    fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut kids: Vec<PathBuf> = entries.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        kids.sort();
        for p in kids {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if p.is_dir() {
                if name.starts_with('.') || name == "target" {
                    continue;
                }
                walk(&p, out);
            } else if p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
            {
                out.push(p);
            }
        }
    }

    let mut out = Vec::new();
    for p in paths {
        if p.is_dir() {
            walk(p, &mut out);
        } else if p.is_file() {
            out.push(p.clone());
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Attach a local PDF file to an existing registered source in `library/index.toml`.
/// Verifies SHA-256 against the recorded hash unless `force` is true.
pub async fn attach_local_pdf(
    root: &Path,
    source_id: &str,
    pdf_src: &Path,
    use_symlink: bool,
    force: bool,
    scanned: bool,
) -> Result<(LibrarySource, bool)> {
    if !is_valid_slug(source_id) {
        bail!("invalid source id `{source_id}`");
    }
    if !pdf_src.is_file() {
        bail!("PDF file not found: {}", pdf_src.display());
    }
    let mut index = load_library_index_strict(root)?;
    let Some(existing) = index.sources.get(source_id).cloned() else {
        bail!("unknown library source `{source_id}` (check `autocrank source list`)");
    };

    let bytes = fs::read(pdf_src)?;
    if !has_pdf_magic(&bytes) {
        return Err(non_pdf_guidance_error(pdf_src));
    }
    let actual_sha = sha256_bytes(&bytes);
    let hash_matched = match existing.sha256.as_deref() {
        Some(expected) if expected != actual_sha => {
            if !force {
                bail!(
                    "SHA-256 mismatch for `{source_id}`: library/index.toml expects `{}`, but `{}` has `{}` (pass --force to attach anyway and update the recorded hash)",
                    &expected[..12.min(expected.len())],
                    pdf_src.display(),
                    &actual_sha[..12.min(actual_sha.len())]
                );
            }
            false
        }
        _ => true,
    };

    let lib_dir = root.join("library");
    let blobs_dir = lib_dir.join("blobs");
    fs::create_dir_all(&blobs_dir)?;
    let lib_c = lib_dir.canonicalize()?;
    let blobs_c = blobs_dir.canonicalize()?;
    if !blobs_c.starts_with(&lib_c) {
        bail!("library/blobs escapes library root");
    }
    let pdf_rel = format!("blobs/{source_id}.pdf");
    let dest = blobs_c.join(format!("{source_id}.pdf"));
    if dest.symlink_metadata().is_ok() {
        fs::remove_file(&dest)?;
    }
    if use_symlink {
        #[cfg(unix)]
        std::os::unix::fs::symlink(pdf_src.canonicalize()?, &dest)?;
        #[cfg(not(unix))]
        fs::write(&dest, &bytes)?;
    } else {
        fs::write(&dest, &bytes)?;
    }

    let treat_as_scanned = scanned
        || (existing.provenance == SourceProvenance::ScannedPdf
            && hash_matched
            && existing.sha256.is_some());
    let text_cache = if treat_as_scanned {
        remove_local_text_cache(&lib_dir, source_id);
        None
    } else {
        try_extract_pdf_pages(&lib_dir, source_id, &dest).await
    };

    let target_prov = if existing.provenance == SourceProvenance::UnrefereedPreprint {
        SourceProvenance::UnrefereedPreprint
    } else if scanned {
        SourceProvenance::ScannedPdf
    } else if matches!(
        existing.provenance,
        SourceProvenance::ExternalRef
            | SourceProvenance::AbstractOnly
            | SourceProvenance::RecalledUnverified
            | SourceProvenance::ScannedPdf
    ) {
        if existing.provenance == SourceProvenance::ScannedPdf
            && hash_matched
            && existing.sha256.is_some()
        {
            SourceProvenance::ScannedPdf
        } else if text_cache.is_some() {
            SourceProvenance::LocalPdf
        } else {
            SourceProvenance::ScannedPdf
        }
    } else {
        existing.provenance
    };

    // Preserve tracked `library/index.toml` verbatim on hash-matched hydration so running
    // `source fetch --from` or `source attach` on a machine with/without `pdftotext` never
    // dirties Git or alters shared provenance/Merkle hashes unless explicitly changed.
    let prov_changed = target_prov != existing.provenance;
    let clear_cache = scanned && existing.text_cache.is_some();
    let needs_index_update = !hash_matched
        || existing.sha256.is_none()
        || existing.pdf_blob.as_deref() != Some(pdf_rel.as_str())
        || prov_changed
        || clear_cache;
    let mut updated = existing;
    if needs_index_update {
        updated.pdf_blob = Some(pdf_rel);
        if updated.sha256.is_none() || !hash_matched {
            updated.sha256 = Some(actual_sha);
        }
        updated.provenance = target_prov;
        if scanned || target_prov == SourceProvenance::ScannedPdf {
            updated.text_cache = None;
            remove_local_text_cache(&lib_dir, source_id);
        } else if text_cache.is_some() {
            updated.text_cache = text_cache;
        }
        index.sources.insert(source_id.to_string(), updated.clone());
        save_library_index(root, &index)?;
    }
    Ok((updated, hash_matched))
}

#[derive(Debug, Clone)]
pub struct ManualSourceOpts<'a> {
    pub id: Option<&'a str>,
    pub kind: SourceKind,
    pub citation: &'a str,
    pub doi: Option<&'a str>,
    pub url: Option<&'a str>,
    pub identifier: Option<&'a str>,
    pub ref_note: Option<&'a str>,
    pub bibtex: Option<&'a str>,
    pub unrefereed: bool,
    pub transcript: Option<&'a Path>,
}

fn next_unique_source_slug(existing: &BTreeMap<String, LibrarySource>, base: &str) -> String {
    let clean = slugify(base);
    if !existing.contains_key(&clean) {
        return clean;
    }
    for n in 2..=9999 {
        let cand = format!("{clean}-{n}");
        if !existing.contains_key(&cand) {
            return cand;
        }
    }
    format!("{clean}-{}", Utc::now().timestamp())
}

fn validate_opt_http_url(raw: Option<&str>) -> Result<Option<String>> {
    let Some(u) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if !crate::model::is_safe_http_url(u) {
        bail!(
            "invalid URL `{u}` (must start with `https://` or `http://` and contain no whitespace)"
        );
    }
    Ok(Some(u.to_string()))
}

#[derive(Debug, Default, Clone)]
pub struct EditSourceOpts<'a> {
    pub citation: Option<&'a str>,
    pub kind: Option<SourceKind>,
    pub doi: Option<&'a str>,
    pub url: Option<&'a str>,
    pub identifier: Option<&'a str>,
    pub ref_note: Option<&'a str>,
}

/// Safely update editable metadata fields on an existing `LibrarySource` in `library/index.toml`.
/// Never alters `provenance`, `pdf_blob`, `sha256`, `arxiv_id`, `tex_dir`, `text_cache`,
/// `transcript`, or `bibtex`. Migrates legacy `downloadable_pdf_url()` into `pdf_url` before
/// changing `kind`, `doi`, or `url`, and guards canonical hosts on grouped Stacks/Kerodon/Mathlib sources.
pub fn edit_library_source(
    root: &Path,
    source_id: &str,
    opts: &EditSourceOpts<'_>,
) -> Result<(LibrarySource, bool)> {
    if !is_valid_slug(source_id) {
        bail!("invalid source id `{source_id}`");
    }
    let mut index = load_library_index_strict(root)?;
    let Some(mut src) = index.sources.get(source_id).cloned() else {
        bail!("unknown library source `{source_id}`");
    };

    let was_stacks = source_id == "stacks-project" || is_stacks_source(&src);
    let was_kerodon = source_id == "kerodon" || is_kerodon_source(&src);
    let was_mathlib = source_id == "mathlib4" || is_mathlib_source(&src);

    // Preserve legacy URL-downloaded PDF hydration before changing kind/doi/url.
    if (opts.kind.is_some() || opts.doi.is_some() || opts.url.is_some())
        && src.pdf_url.is_none()
        && let Some(legacy_pdf) = src.downloadable_pdf_url()
    {
        src.pdf_url = Some(legacy_pdf.to_string());
    }

    let mut citation_changed = false;
    if let Some(raw_cit) = opts.citation {
        let cit = raw_cit.trim();
        if cit.is_empty() {
            bail!("citation cannot be empty");
        }
        if crate::merkle::canonicalize_text(&src.citation) != crate::merkle::canonicalize_text(cit)
        {
            citation_changed = true;
        }
        src.citation = cit.to_string();
    }
    if let Some(k) = opts.kind {
        src.kind = Some(k);
    }
    if let Some(raw_doi) = opts.doi {
        let t = raw_doi.trim();
        src.doi =
            if t.is_empty() {
                None
            } else {
                Some(normalize_doi(t).ok_or_else(|| {
                    anyhow!("invalid DOI `{t}` (expected `10.<prefix>/<suffix>`)")
                })?)
            };
    }
    if let Some(raw_url) = opts.url {
        let next_url = validate_opt_http_url(Some(raw_url))?;
        if was_stacks && !next_url.as_deref().is_some_and(is_stacks_url) {
            bail!(
                "Stacks Project source URL must retain host `stacks.math.columbia.edu` so tag links and locators stay intact"
            );
        }
        if was_kerodon && !next_url.as_deref().is_some_and(is_kerodon_url) {
            bail!(
                "Kerodon source URL must retain host `kerodon.net` so tag links and locators stay intact"
            );
        }
        if was_mathlib && !next_url.as_deref().is_some_and(is_mathlib_docs_url) {
            bail!(
                "Mathlib source URL must retain `https://leanprover-community.github.io/mathlib4_docs/...` so declaration links stay intact"
            );
        }
        src.url = next_url;
    }
    if let Some(raw_id) = opts.identifier {
        let t = raw_id.trim();
        src.identifier = (!t.is_empty()).then(|| t.to_string());
    }
    if let Some(raw_note) = opts.ref_note {
        src.ref_note = raw_note.trim().to_string();
    }

    index.sources.insert(source_id.to_string(), src.clone());
    save_library_index(root, &index)?;
    Ok((src, citation_changed))
}

/// Register a reference-only source (book, journal paper, notes, formal reference) without requiring a PDF.
pub fn add_reference_source(
    root: &Path,
    opts: &ManualSourceOpts<'_>,
) -> Result<(String, LibrarySource)> {
    let cit = opts.citation.trim();
    if cit.is_empty() {
        bail!("citation cannot be empty");
    }
    let clean_url = validate_opt_http_url(opts.url)?;
    let clean_doi = match opts.doi.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(
            normalize_doi(raw)
                .ok_or_else(|| anyhow!("invalid DOI `{raw}` (expected `10.<prefix>/<suffix>`)"))?,
        ),
        None => None,
    };

    let lib_dir = root.join("library");
    fs::create_dir_all(lib_dir.join("excerpts"))?;
    let mut index = load_library_index_strict(root)?;
    let slug = match opts.id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) if is_valid_slug(s) => s.to_string(),
        Some(s) => slugify(s),
        None => next_unique_source_slug(&index.sources, cit),
    };
    if index.sources.contains_key(&slug) {
        bail!(
            "source `{slug}` already exists; use `autocrank source edit {slug}` to update metadata or choose another `--id`"
        );
    }

    let provenance = if opts.unrefereed {
        SourceProvenance::UnrefereedPreprint
    } else {
        SourceProvenance::ExternalRef
    };
    let effective_url =
        clean_url.or_else(|| clean_doi.as_ref().map(|d| format!("https://doi.org/{d}")));
    let default_note = "Reference entry (no local PDF attached); pin exact theorem statements in excerpts and verify against the source.".to_string();

    let mut entry = LibrarySource {
        citation: cit.to_string(),
        provenance,
        kind: Some(opts.kind),
        arxiv_id: None,
        doi: clean_doi,
        url: effective_url,
        pdf_url: None,
        identifier: opts
            .identifier
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        bibtex: opts
            .bibtex
            .map(|b| b.replace("\r\n", "\n").trim().to_string())
            .filter(|s| !s.is_empty()),
        ref_note: opts
            .ref_note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or(default_note),
        pdf_blob: None,
        tex_dir: None,
        text_cache: None,
        transcript: None,
        sha256: None,
    };

    index.sources.insert(slug.clone(), entry.clone());
    save_library_index(root, &index)?;
    if let Some(tr_path) = opts.transcript {
        let _ = attach_transcript(root, &slug, tr_path)?;
        if let Some(refreshed) = load_library_index_strict(root)?.sources.get(&slug).cloned() {
            entry = refreshed;
        }
    }
    Ok((slug, entry))
}

#[derive(Debug, Default)]
pub struct BibImportReport {
    pub added: Vec<(String, LibrarySource)>,
    pub skipped: Vec<(String, String)>,
}

/// Import one or more BibTeX entries into `library/index.toml` without clobbering existing sources.
pub fn import_bibtex_str(
    root: &Path,
    bib_text: &str,
    explicit_id: Option<&str>,
    explicit_citation: Option<&str>,
    explicit_kind: Option<SourceKind>,
    unrefereed: bool,
) -> Result<BibImportReport> {
    let entries = crate::bibtex::parse_bibtex(bib_text)?;
    if entries.len() > 1 && (explicit_id.is_some() || explicit_citation.is_some()) {
        bail!(
            "`--id` and `--citation` cannot be used when importing {} BibTeX entries at once",
            entries.len()
        );
    }
    let lib_dir = root.join("library");
    fs::create_dir_all(lib_dir.join("excerpts"))?;
    let mut index = load_library_index_strict(root)?;
    let mut report = BibImportReport::default();

    for bib in entries {
        let doi = bib.clean_doi();
        let arxiv_id = bib.clean_arxiv_id();
        // Skip duplicates matching existing DOI or arXiv ID
        if let Some(ref d) = doi
            && let Some((existing_slug, _)) = index.sources.iter().find(|(_, s)| {
                s.doi
                    .as_deref()
                    .is_some_and(|ed| ed.eq_ignore_ascii_case(d))
            })
        {
            report.skipped.push((
                bib.cite_key.clone(),
                format!("DOI already registered as `{existing_slug}`"),
            ));
            continue;
        }
        if let Some(ref aid) = arxiv_id
            && let Some((existing_slug, _)) = index
                .sources
                .iter()
                .find(|(_, s)| s.arxiv_id.as_deref() == Some(aid.as_str()))
        {
            report.skipped.push((
                bib.cite_key.clone(),
                format!("arXiv:{aid} already registered as `{existing_slug}`"),
            ));
            continue;
        }
        let desired_slug = match explicit_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(s) if is_valid_slug(s) => s.to_string(),
            Some(s) => slugify(s),
            None => slugify(&bib.cite_key),
        };
        if index.sources.contains_key(&desired_slug) {
            report.skipped.push((
                bib.cite_key.clone(),
                format!("slug `{desired_slug}` already exists in library/index.toml"),
            ));
            continue;
        }
        let citation = explicit_citation
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| bib.format_citation());
        let kind = explicit_kind.unwrap_or_else(|| bib.infer_kind());
        let url = bib
            .clean_url()
            .or_else(|| doi.as_ref().map(|d| format!("https://doi.org/{d}")));
        let provenance = if unrefereed {
            SourceProvenance::UnrefereedPreprint
        } else {
            SourceProvenance::ExternalRef
        };
        let note = if let Some(ref aid) = arxiv_id {
            format!(
                "Imported from BibTeX (`{}`); run `autocrank source fetch` to hydrate arXiv:{aid} PDF/TeX.",
                bib.cite_key
            )
        } else {
            format!(
                "Imported from BibTeX (`{}`); attach a local PDF or pin verified theorem excerpts.",
                bib.cite_key
            )
        };
        let entry = LibrarySource {
            citation,
            provenance,
            kind: Some(kind),
            arxiv_id,
            doi,
            url,
            pdf_url: None,
            identifier: bib.clean_isbn(),
            bibtex: Some(bib.raw_bibtex.replace("\r\n", "\n")),
            ref_note: note,
            pdf_blob: None,
            tex_dir: None,
            text_cache: None,
            transcript: None,
            sha256: None,
        };
        index.sources.insert(desired_slug.clone(), entry.clone());
        report.added.push((desired_slug, entry));
    }
    if !report.added.is_empty() {
        save_library_index(root, &index)?;
    }
    Ok(report)
}

/// Resolve a DOI directly via `https://doi.org/<doi>` with `Accept: application/x-bibtex`
/// (zero HTML scraping; strict HTTPS redirect and 512 KB streaming caps).
/// If `doi` is an arXiv DOI (`10.48550/arXiv.*`), fetches arXiv PDF/TeX via `add_arxiv_source`
/// and records the DOI as well.
pub async fn add_doi_source(
    root: &Path,
    raw_doi: &str,
    explicit_id: Option<&str>,
    explicit_citation: Option<&str>,
    explicit_kind: Option<SourceKind>,
    unrefereed: bool,
) -> Result<(String, LibrarySource)> {
    let doi = normalize_doi(raw_doi)
        .ok_or_else(|| anyhow!("invalid DOI `{raw_doi}` (expected `10.<prefix>/<suffix>`)"))?;
    if let Some(aid) = normalize_arxiv_id(&doi) {
        let (slug, mut entry) = add_arxiv_source(root, &aid, explicit_id).await?;
        let mut index = load_library_index_strict(root)?;
        if let Some(saved) = index.sources.get_mut(&slug) {
            saved.doi = Some(doi.clone());
            if let Some(cit) = explicit_citation.map(str::trim).filter(|s| !s.is_empty()) {
                saved.citation = cit.to_string();
            }
            entry = saved.clone();
            save_library_index(root, &index)?;
        }
        return Ok((slug, entry));
    }

    // Fail closed on corrupt library/index.toml or duplicate explicit_id before hitting the network.
    let pre_index = load_library_index_strict(root)?;
    if let Some(raw_id) = explicit_id.map(str::trim).filter(|s| !s.is_empty()) {
        let cand = if is_valid_slug(raw_id) {
            raw_id.to_string()
        } else {
            slugify(raw_id)
        };
        if pre_index.sources.contains_key(&cand) {
            bail!(
                "source `{cand}` already exists; use `autocrank source edit {cand}` to update metadata or choose another `--id`"
            );
        }
    }

    let mut req_url = url::Url::parse("https://doi.org/")?;
    {
        let mut segs = req_url
            .path_segments_mut()
            .map_err(|_| anyhow!("failed to construct doi.org URL"))?;
        for seg in doi.split('/') {
            segs.push(seg);
        }
    }

    let client = build_safe_library_http_client(LibraryHttpPolicy::Doi, 20)?;
    let fetch_res = client
        .get(req_url.clone())
        .header(
            reqwest::header::ACCEPT,
            "application/x-bibtex; charset=utf-8",
        )
        .send()
        .await;

    match fetch_res {
        Ok(resp) if resp.status().is_success() => {
            let buf =
                read_bounded_bytes(resp, MAX_BIBTEX_FETCH_BYTES as u64, "DOI BibTeX response")
                    .await?;
            let body = String::from_utf8(buf).context("DOI response was not valid UTF-8 BibTeX")?;
            let entries = crate::bibtex::parse_bibtex(&body).with_context(|| {
                format!("`doi.org` did not return parseable BibTeX for `{doi}` (pass `--citation \"...\"` to register manually)")
            })?;
            let bib = &entries[0];
            let citation = explicit_citation
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| bib.format_citation());
            let kind = explicit_kind.unwrap_or_else(|| bib.infer_kind());
            let mut index = load_library_index_strict(root)?;
            if let Some((existing_slug, existing_src)) = index.sources.iter().find(|(_, s)| {
                s.doi
                    .as_deref()
                    .is_some_and(|ed| ed.eq_ignore_ascii_case(&doi))
            }) {
                return Ok((existing_slug.clone(), existing_src.clone()));
            }
            let slug = match explicit_id.map(str::trim).filter(|s| !s.is_empty()) {
                Some(s) if is_valid_slug(s) => s.to_string(),
                Some(s) => slugify(s),
                None => next_unique_source_slug(&index.sources, &bib.cite_key),
            };
            if index.sources.contains_key(&slug) {
                bail!(
                    "source `{slug}` already exists; use `autocrank source edit {slug}` to update metadata or choose another `--id`"
                );
            }
            let entry = LibrarySource {
                citation,
                provenance: if unrefereed {
                    SourceProvenance::UnrefereedPreprint
                } else {
                    SourceProvenance::ExternalRef
                },
                kind: Some(kind),
                arxiv_id: bib.clean_arxiv_id(),
                doi: Some(doi.clone()),
                url: Some(format!("https://doi.org/{doi}")),
                pdf_url: None,
                identifier: bib.clean_isbn(),
                bibtex: Some(bib.raw_bibtex.replace("\r\n", "\n")),
                ref_note: format!(
                    "Resolved BibTeX via doi.org ({doi}); attach a local PDF or pin verified theorem excerpts."
                ),
                pdf_blob: None,
                tex_dir: None,
                text_cache: None,
                transcript: None,
                sha256: None,
            };
            fs::create_dir_all(root.join("library").join("excerpts"))?;
            index.sources.insert(slug.clone(), entry.clone());
            save_library_index(root, &index)?;
            Ok((slug, entry))
        }
        Ok(resp) => {
            if let Some(cit) = explicit_citation.map(str::trim).filter(|s| !s.is_empty()) {
                return add_reference_source(
                    root,
                    &ManualSourceOpts {
                        id: explicit_id,
                        kind: explicit_kind.unwrap_or(SourceKind::Paper),
                        citation: cit,
                        doi: Some(&doi),
                        url: Some(&format!("https://doi.org/{doi}")),
                        identifier: None,
                        ref_note: Some(
                            "Registered with manual citation (doi.org returned non-200).",
                        ),
                        bibtex: None,
                        unrefereed,
                        transcript: None,
                    },
                );
            }
            bail!(
                "HTTP {} fetching BibTeX for DOI `{doi}` from doi.org (pass `--citation \"...\"` to register offline)",
                resp.status()
            );
        }
        Err(e) => {
            if let Some(cit) = explicit_citation.map(str::trim).filter(|s| !s.is_empty()) {
                return add_reference_source(
                    root,
                    &ManualSourceOpts {
                        id: explicit_id,
                        kind: explicit_kind.unwrap_or(SourceKind::Paper),
                        citation: cit,
                        doi: Some(&doi),
                        url: Some(&format!("https://doi.org/{doi}")),
                        identifier: None,
                        ref_note: Some("Registered offline with manual citation."),
                        bibtex: None,
                        unrefereed,
                        transcript: None,
                    },
                );
            }
            Err(e).with_context(|| {
                format!("failed to fetch BibTeX for DOI `{doi}` (pass `--citation \"...\"` to register offline)")
            })
        }
    }
}

#[derive(Debug, Clone)]
pub enum GroupedRefTarget {
    Stacks {
        tag: String,
    },
    Kerodon {
        tag: String,
    },
    Mathlib {
        module: Option<String>,
        decl: String,
    },
}

#[derive(Debug, Clone)]
pub struct GroupedRefOutcome {
    pub source_id: String,
    pub excerpt_slug: Option<String>,
    pub reused_excerpt: bool,
    pub source: LibrarySource,
}

/// Upsert a shared reference source (`stacks-project`, `kerodon`, or `mathlib4`) and create or
/// reuse an excerpt matched by exact `locator`, OR create a standalone source when `explicit_id`
/// is provided on CLI.
pub fn add_grouped_reference_excerpt(
    root: &Path,
    target: &GroupedRefTarget,
    explicit_id: Option<&str>,
    explicit_title: Option<&str>,
    explicit_citation: Option<&str>,
) -> Result<GroupedRefOutcome> {
    let lib_dir = root.join("library");
    fs::create_dir_all(lib_dir.join("excerpts"))?;
    let mut index = load_library_index_strict(root)?;
    let data = load_library(root);

    let (
        default_src_id,
        default_src_cit,
        default_src_url,
        kind,
        locator,
        ex_title,
        ex_base_slug,
        note_extra,
    ) = match target {
        GroupedRefTarget::Stacks { tag } => (
            "stacks-project",
            "The Stacks Project".to_string(),
            "https://stacks.math.columbia.edu".to_string(),
            SourceKind::Reference,
            format!("Tag {tag}"),
            explicit_title
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("Tag {tag}")),
            format!("tag-{}", tag.to_ascii_lowercase()),
            "Stacks Project living reference; pin exact tag statements as verified excerpts."
                .to_string(),
        ),
        GroupedRefTarget::Kerodon { tag } => (
            "kerodon",
            "Kerodon (J. Lurie)".to_string(),
            "https://kerodon.net".to_string(),
            SourceKind::Reference,
            format!("Tag {tag}"),
            explicit_title
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| format!("Tag {tag}")),
            format!("tag-{}", tag.to_ascii_lowercase()),
            "Kerodon living reference; pin exact tag statements as verified excerpts.".to_string(),
        ),
        GroupedRefTarget::Mathlib { module, decl } => {
            let toolchain_note = fs::read_to_string(root.join("lean-toolchain"))
                .ok()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .map(|tc| format!("Mathlib4 formal library (workspace toolchain: {tc})."))
                .unwrap_or_else(|| {
                    "Mathlib4 formal library; record exact declaration signatures in excerpts."
                        .to_string()
                });
            let loc = match module {
                Some(m) => format!("{m}#{decl}"),
                None => decl.clone(),
            };
            // Derive slug from `decl` (after `#`) so long module paths never truncate away the declaration name.
            let base_slug = slugify(decl);
            let title = explicit_title
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or_else(|| decl.clone());
            (
                "mathlib4",
                "Mathlib4".to_string(),
                "https://leanprover-community.github.io/mathlib4_docs".to_string(),
                SourceKind::Formal,
                loc,
                title,
                base_slug,
                toolchain_note,
            )
        }
    };

    // Explicit `--id` escape hatch creates a standalone source with its direct tag/decl URL.
    if let Some(custom_id) = explicit_id.map(str::trim).filter(|s| !s.is_empty()) {
        let slug = if is_valid_slug(custom_id) {
            custom_id.to_string()
        } else {
            slugify(custom_id)
        };
        if index.sources.contains_key(&slug) {
            bail!(
                "source `{slug}` already exists; use `autocrank source edit {slug}` to update metadata or choose another `--id`"
            );
        }
        let direct_url = match target {
            GroupedRefTarget::Stacks { tag } => {
                format!("https://stacks.math.columbia.edu/tag/{tag}")
            }
            GroupedRefTarget::Kerodon { tag } => format!("https://kerodon.net/tag/{tag}"),
            GroupedRefTarget::Mathlib {
                module: Some(m),
                decl,
            } => format!(
                "https://leanprover-community.github.io/mathlib4_docs/{}.html#{decl}",
                m.replace('.', "/")
            ),
            GroupedRefTarget::Mathlib { module: None, decl } => {
                format!("https://leanprover-community.github.io/mathlib4_docs/find/?pattern={decl}")
            }
        };
        let cit = explicit_citation
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{default_src_cit}, {locator}"));
        let entry = LibrarySource {
            citation: cit,
            provenance: SourceProvenance::ExternalRef,
            kind: Some(kind),
            arxiv_id: None,
            doi: None,
            url: Some(direct_url),
            pdf_url: None,
            identifier: Some(locator),
            bibtex: None,
            ref_note: note_extra,
            pdf_blob: None,
            tex_dir: None,
            text_cache: None,
            transcript: None,
            sha256: None,
        };
        index.sources.insert(slug.clone(), entry.clone());
        save_library_index(root, &index)?;
        return Ok(GroupedRefOutcome {
            source_id: slug,
            excerpt_slug: None,
            reused_excerpt: false,
            source: entry,
        });
    }

    // Shared grouped source: upsert source if absent, then reuse or create excerpt by exact locator match.
    let src_entry = if let Some(existing) = index.sources.get(default_src_id).cloned() {
        existing
    } else {
        let entry = LibrarySource {
            citation: explicit_citation
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .unwrap_or(default_src_cit),
            provenance: SourceProvenance::ExternalRef,
            kind: Some(kind),
            arxiv_id: None,
            doi: None,
            url: Some(default_src_url),
            pdf_url: None,
            identifier: None,
            bibtex: None,
            ref_note: note_extra,
            pdf_blob: None,
            tex_dir: None,
            text_cache: None,
            transcript: None,
            sha256: None,
        };
        index
            .sources
            .insert(default_src_id.to_string(), entry.clone());
        save_library_index(root, &index)?;
        entry
    };

    if let Some(ex_map) = data.excerpts.get(default_src_id)
        && let Some((existing_slug, _)) = ex_map.iter().find(|(_, doc)| {
            doc.frontmatter
                .locator
                .as_deref()
                .is_some_and(|l| l.eq_ignore_ascii_case(&locator))
        })
    {
        return Ok(GroupedRefOutcome {
            source_id: default_src_id.to_string(),
            excerpt_slug: Some(existing_slug.clone()),
            reused_excerpt: true,
            source: src_entry,
        });
    }

    let dir = lib_dir.join("excerpts").join(default_src_id);
    fs::create_dir_all(&dir)?;
    let ex_slug = unique_slug_in(&dir, &ex_base_slug, ".md");
    let path = dir.join(format!("{ex_slug}.md"));
    let fm = ExcerptFrontmatter {
        title: ex_title,
        pages: None,
        page_start: None,
        locator: Some(locator),
        status: ExcerptStatus::Draft,
        suspect: false,
        context: Vec::new(),
        conventions: Vec::new(),
    };
    let stub =
        "Transcribe the exact statement and hypotheses here, then verify against the source.\n";
    let content = format!("+++\n{}+++\n\n{stub}", toml::to_string_pretty(&fm)?);
    fs::write(&path, content)?;
    Ok(GroupedRefOutcome {
        source_id: default_src_id.to_string(),
        excerpt_slug: Some(ex_slug),
        reused_excerpt: false,
        source: src_entry,
    })
}

/// Attach a UTF-8 Markdown or plain-text transcript (`<= 5 MB`) into tracked `library/transcripts/<id>.md`.
pub fn attach_transcript(root: &Path, source_id: &str, src_path: &Path) -> Result<PathBuf> {
    if !is_valid_slug(source_id) {
        bail!("invalid source id `{source_id}`");
    }
    if !src_path.is_file() {
        bail!("transcript file not found: {}", src_path.display());
    }
    let meta = fs::metadata(src_path)?;
    if meta.len() as usize > MAX_TRANSCRIPT_BYTES {
        bail!(
            "transcript `{}` is {:.1} MB (exceeds 5 MB git-sync limit)",
            src_path.display(),
            (meta.len() as f64) / (1024.0 * 1024.0)
        );
    }
    let bytes = fs::read(src_path)?;
    let text = String::from_utf8(bytes).with_context(|| {
        format!(
            "transcript `{}` must be valid UTF-8 text",
            src_path.display()
        )
    })?;

    let mut index = load_library_index_strict(root)?;
    let Some(entry) = index.sources.get_mut(source_id) else {
        bail!("unknown library source `{source_id}` (check `autocrank source list`)");
    };

    let lib_dir = root.join("library");
    let tr_dir = lib_dir.join("transcripts");
    fs::create_dir_all(&tr_dir)?;
    let tr_rel = format!("transcripts/{source_id}.md");
    let dest = safe_join_strict_child(&tr_dir, &format!("{source_id}.md"))?;
    let same_file = dest.is_file()
        && src_path
            .canonicalize()
            .ok()
            .zip(dest.canonicalize().ok())
            .is_some_and(|(a, b)| a == b);
    if !same_file {
        crate::workspace::atomic_write_bytes(&dest, text.replace("\r\n", "\n").as_bytes())?;
    }
    entry.transcript = Some(tr_rel);
    save_library_index(root, &index)?;
    Ok(dest)
}

/// Download missing git-ignored arXiv PDF/TeX blobs and local text cache without mutating `library/index.toml`.
pub async fn hydrate_arxiv_source(root: &Path, slug: &str, src: &LibrarySource) -> Result<()> {
    if !is_valid_slug(slug) {
        bail!("invalid source id `{slug}`");
    }
    let Some(ref arxiv_id) = src.arxiv_id else {
        bail!("source `{slug}` has no arxiv_id");
    };
    let lib_dir = root.join("library");
    let blobs_dir = lib_dir.join("blobs");
    fs::create_dir_all(&blobs_dir)?;
    let client = build_safe_library_http_client(LibraryHttpPolicy::Arxiv, 60)?;

    let pdf_rel = src
        .pdf_blob
        .clone()
        .unwrap_or_else(|| format!("blobs/{slug}.pdf"));
    let pdf_sub = validate_library_subpath(&pdf_rel, "blobs")?;
    let pdf_path = safe_join_strict_child(&blobs_dir, &pdf_sub)?;
    let mut has_pdf = pdf_path.is_file();
    if !has_pdf {
        let pdf_url = format!("https://arxiv.org/pdf/{arxiv_id}.pdf");
        if let Ok(resp) = client.get(&pdf_url).send().await
            && resp.status().is_success()
        {
            let bytes = read_bounded_bytes(resp, MAX_PDF_FETCH_BYTES, "arXiv PDF").await?;
            if bytes.starts_with(b"%PDF") {
                crate::workspace::atomic_write_bytes(&pdf_path, &bytes)?;
                has_pdf = true;
            }
        }
    }

    let tex_rel = src
        .tex_dir
        .clone()
        .unwrap_or_else(|| format!("blobs/{slug}-src"));
    let (tex_root_name, tex_sub) = validate_library_tex_dir(&tex_rel)?;
    let tex_root_dir = lib_dir.join(tex_root_name);
    fs::create_dir_all(&tex_root_dir)?;
    let tex_dir = safe_join_strict_child(&tex_root_dir, &tex_sub)?;
    let mut has_tex = tex_dir.is_dir() && dir_has_tex_files(&tex_dir);
    if !has_tex && src.tex_dir.is_some() {
        let eprint_url = format!("https://arxiv.org/e-print/{arxiv_id}");
        if let Ok(resp) = client.get(&eprint_url).send().await
            && resp.status().is_success()
        {
            let bytes = read_bounded_bytes(resp, MAX_EPRINT_FETCH_BYTES, "arXiv e-print").await?;
            has_tex = unpack_arxiv_eprint_safe(&bytes, &tex_dir).await?;
        }
    }

    if !has_pdf && !has_tex {
        bail!("failed to hydrate arXiv:{arxiv_id} for `{slug}` (offline or unavailable)");
    }
    if has_pdf && !has_tex {
        if src.provenance == SourceProvenance::ScannedPdf {
            remove_local_text_cache(&lib_dir, slug);
        } else {
            let _ = try_extract_pdf_pages(&lib_dir, slug, &pdf_path).await;
        }
    }
    Ok(())
}

/// Download a missing git-ignored URL PDF blob and build local text cache without mutating `library/index.toml`.
/// Returns `Ok(Some(warning))` if the downloaded PDF's SHA-256 differs from the recorded hash.
pub async fn hydrate_url_pdf(
    root: &Path,
    slug: &str,
    src: &LibrarySource,
) -> Result<Option<String>> {
    if !is_valid_slug(slug) {
        bail!("invalid source id `{slug}`");
    }
    let Some(url) = src.downloadable_pdf_url() else {
        bail!("source `{slug}` has no downloadable PDF URL");
    };
    let trimmed = url.trim();
    let parsed_url = url::Url::parse(trimmed).with_context(|| {
        format!("expected a valid https:// PDF URL for `{slug}`, got `{trimmed}`")
    })?;
    if !is_safe_public_https_url(&parsed_url) {
        bail!(
            "refusing to hydrate non-HTTPS or private/loopback PDF URL for `{slug}`: `{trimmed}`"
        );
    }

    let lib_dir = root.join("library");
    let blobs_dir = lib_dir.join("blobs");
    fs::create_dir_all(&blobs_dir)?;
    let pdf_rel = src
        .effective_pdf_blob(slug)
        .unwrap_or_else(|| format!("blobs/{slug}.pdf"));
    let pdf_sub = validate_library_subpath(&pdf_rel, "blobs")?;
    let dest = safe_join_strict_child(&blobs_dir, &pdf_sub)?;

    let client = build_safe_library_http_client(LibraryHttpPolicy::PublicHttps, 60)?;
    let resp = client
        .get(parsed_url)
        .send()
        .await
        .with_context(|| format!("failed to fetch `{trimmed}`"))?;
    let status = resp.status();
    if !status.is_success() {
        bail!("HTTP {status} fetching `{trimmed}`");
    }
    let bytes = read_bounded_bytes(resp, MAX_PDF_FETCH_BYTES, "PDF hydration download").await?;
    if !has_pdf_magic(&bytes) {
        bail!("URL `{trimmed}` did not return a PDF payload (missing `%PDF-` header)");
    }

    crate::workspace::atomic_write_bytes(&dest, &bytes)?;
    if src.provenance == SourceProvenance::ScannedPdf {
        remove_local_text_cache(&lib_dir, slug);
    } else {
        let _ = try_extract_pdf_pages(&lib_dir, slug, &dest).await;
    }

    let actual_sha = sha256_bytes(&bytes);
    let warn = match src.sha256.as_deref() {
        Some(expected) if expected != actual_sha => Some(format!(
            "downloaded `{slug}` differs from recorded sha256 {} (got {})",
            &expected[..12.min(expected.len())],
            &actual_sha[..12.min(actual_sha.len())]
        )),
        _ => None,
    };
    Ok(warn)
}

/// Scan local directories/files and attach any missing library PDFs whose SHA-256 matches `library/index.toml`.
pub async fn hydrate_local_pdfs_from_paths(
    root: &Path,
    search_paths: &[PathBuf],
    use_symlink: bool,
) -> Result<Vec<(String, PathBuf)>> {
    let candidates = collect_pdf_files(search_paths);
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut by_sha: BTreeMap<String, PathBuf> = BTreeMap::new();
    for p in candidates {
        if let Ok(bytes) = fs::read(&p) {
            by_sha.entry(sha256_bytes(&bytes)).or_insert(p);
        }
    }

    let lib = load_library(root);
    let mut hydrated = Vec::new();
    for (slug, src) in &lib.index.sources {
        let missing = src.expects_pdf_blob() && resolve_local_pdf_blob(root, slug, src).is_err();
        if !missing {
            continue;
        }
        if let Some(ref want_sha) = src.sha256
            && let Some(found_path) = by_sha.get(want_sha)
        {
            let keep_scanned = src.provenance == SourceProvenance::ScannedPdf;
            attach_local_pdf(root, slug, found_path, use_symlink, false, keep_scanned).await?;
            hydrated.push((slug.clone(), found_path.clone()));
        }
    }
    Ok(hydrated)
}

/// Parse a 1-indexed page selector like `"83"` or `"76-84"` into `(first, last)`.
pub fn parse_page_range(spec: &str) -> Result<(u32, u32)> {
    let s = spec.trim();
    if let Some((a, b)) = s.split_once('-') {
        let start: u32 = a
            .trim()
            .parse()
            .with_context(|| format!("invalid start page in `{spec}`"))?;
        let end: u32 = b
            .trim()
            .parse()
            .with_context(|| format!("invalid end page in `{spec}`"))?;
        if start == 0 || end < start {
            bail!("invalid page range `{spec}` (pages are 1-indexed and start <= end)");
        }
        Ok((start, end))
    } else {
        let p: u32 = s
            .parse()
            .with_context(|| format!("invalid page number `{spec}`"))?;
        if p == 0 {
            bail!("page numbers are 1-indexed (got 0)");
        }
        Ok((p, p))
    }
}

/// Render selected PDF page(s) of a library source to PNG images using `pdftoppm`
/// so dense LaTeX/subscripts can be inspected visually without `pdftotext` corruption.
pub async fn render_pdf_pages(
    root: &Path,
    source_id: &str,
    page_spec: &str,
    out_dir: Option<&Path>,
    dpi: u32,
) -> Result<Vec<PathBuf>> {
    if !is_valid_slug(source_id) {
        bail!("invalid source id `{source_id}`");
    }
    let (first, last) = parse_page_range(page_spec)?;
    if last.saturating_sub(first) >= 40 {
        bail!(
            "refusing to render {} pages at once (max 40 per call); split the range",
            last - first + 1
        );
    }
    let lib = load_library(root);
    let src = lib
        .index
        .sources
        .get(source_id)
        .ok_or_else(|| anyhow!("unknown library source `{source_id}`"))?;
    let pdf_path = resolve_local_pdf_blob(root, source_id, src)?;

    let target_dir = match out_dir {
        Some(d) => d.to_path_buf(),
        None => root
            .join("library")
            .join("cache")
            .join("pages")
            .join(source_id),
    };
    fs::create_dir_all(&target_dir)?;

    let prefix = target_dir.join(format!("{source_id}-p"));
    let out = Command::new("pdftoppm")
        .args([
            "-png",
            "-r",
            &dpi.clamp(72, 400).to_string(),
            "-f",
            &first.to_string(),
            "-l",
            &last.to_string(),
        ])
        .arg(&pdf_path)
        .arg(&prefix)
        .output()
        .await
        .context("failed to run `pdftoppm` (install `poppler-utils` or enter `nix develop`)")?;
    if !out.status.success() {
        bail!(
            "`pdftoppm` failed (exit {:?}): {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let prefix_name = format!("{source_id}-p-");
    let mut rendered = Vec::new();
    for entry in fs::read_dir(&target_dir)?.filter_map(|e| e.ok()) {
        let p = entry.path();
        let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if let Some(rest) = name.strip_prefix(&prefix_name)
            && let Some(num_str) = rest.strip_suffix(".png")
            && let Ok(pg) = num_str.parse::<u32>()
            && pg >= first
            && pg <= last
        {
            rendered.push((pg, p));
        }
    }
    rendered.sort_by_key(|(pg, _)| *pg);
    Ok(rendered.into_iter().map(|(_, p)| p).collect())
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

fn canonicalize_whitespace(s: &str) -> String {
    s.replace("\r\n", "\n")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Strip TeX `%` comments to end-of-line while preserving escaped `\%` and line-break `\\`.
fn strip_tex_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for line in s.replace("\r\n", "\n").split_inclusive('\n') {
        let mut chars = line.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '\\' {
                out.push(c);
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else if c == '%' {
                if line.ends_with('\n') {
                    out.push('\n');
                }
                break;
            } else {
                out.push(c);
            }
        }
    }
    out
}

/// Remove `\label{...}` commands (with balanced braces) so label formatting never blocks exact matching.
fn strip_tex_labels(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if s[i..].starts_with("\\label") {
            let after_cmd = i + 6;
            let next_ok = bytes
                .get(after_cmd)
                .is_none_or(|b| !b.is_ascii_alphabetic());
            if next_ok {
                let mut j = after_cmd;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if bytes.get(j) == Some(&b'{') {
                    let mut depth = 0usize;
                    let mut k = j;
                    while k < bytes.len() {
                        if bytes[k] == b'\\' && k + 1 < bytes.len() {
                            k += 2;
                            continue;
                        }
                        if bytes[k] == b'{' {
                            depth += 1;
                        } else if bytes[k] == b'}' {
                            depth -= 1;
                            if depth == 0 {
                                k += 1;
                                break;
                            }
                        }
                        k += 1;
                    }
                    if depth == 0 {
                        i = k;
                        continue;
                    }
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

/// Strip an optional leading `[title]` argument immediately after `\begin{theorem}` (balanced brackets/braces).
fn strip_leading_opt_bracket(s: &str) -> &str {
    let trimmed = s.trim_start();
    if !trimmed.starts_with('[') {
        return trimmed;
    }
    let bytes = trimmed.as_bytes();
    let mut bracket_depth = 0usize;
    let mut brace_depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        match bytes[i] {
            b'{' => brace_depth += 1,
            b'}' => brace_depth = brace_depth.saturating_sub(1),
            b'[' if brace_depth == 0 => bracket_depth += 1,
            b']' if brace_depth == 0 => {
                bracket_depth = bracket_depth.saturating_sub(1);
                if bracket_depth == 0 {
                    return &trimmed[i + 1..];
                }
            }
            _ => {}
        }
        i += 1;
    }
    trimmed
}

fn read_braced_arg(s: &str, start: usize) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let mut i = start;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if bytes.get(i) != Some(&b'{') {
        return None;
    }
    let inner_start = i + 1;
    let mut depth = 0usize;
    let mut k = i;
    while k < bytes.len() {
        if bytes[k] == b'\\' && k + 1 < bytes.len() {
            k += 2;
            continue;
        }
        if bytes[k] == b'{' {
            depth += 1;
        } else if bytes[k] == b'}' {
            depth -= 1;
            if depth == 0 {
                return Some((s[inner_start..k].to_string(), k + 1));
            }
        }
        k += 1;
    }
    None
}

/// Strip `\begin{comment}...\end{comment}` and `\iffalse...\fi` blocks (tracking nested TeX
/// conditionals conservatively) from `%`-stripped TeX source so commented-out theorems never
/// satisfy `OpenedTexExact`.
fn strip_tex_comment_blocks(s: &str) -> String {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;

    let read_cmd = |pos: usize| -> Option<(&str, usize)> {
        if pos >= len || bytes[pos] != b'\\' {
            return None;
        }
        let mut end = pos + 1;
        while end < len && bytes[end].is_ascii_alphabetic() {
            end += 1;
        }
        if end > pos + 1 {
            Some((&s[pos + 1..end], end))
        } else {
            None
        }
    };

    while i < len {
        if bytes[i] == b'\\' {
            // Preserve `\\` control symbol intact so `\\iffalse` is not parsed as `\iffalse`.
            if i + 1 < len && bytes[i + 1] == b'\\' {
                out.push_str("\\\\");
                i += 2;
                continue;
            }
            if let Some((cmd, after_cmd)) = read_cmd(i) {
                if cmd == "begin"
                    && let Some((env_raw, after_begin)) = read_braced_arg(s, after_cmd)
                    && env_raw.trim() == "comment"
                {
                    let mut scan = after_begin;
                    let mut end_idx = len;
                    while scan < len {
                        if bytes[scan] == b'\\' {
                            if scan + 1 < len && bytes[scan + 1] == b'\\' {
                                scan += 2;
                                continue;
                            }
                            if let Some((ecmd, eafter)) = read_cmd(scan)
                                && ecmd == "end"
                                && let Some((eenv, eclose)) = read_braced_arg(s, eafter)
                                && eenv.trim() == "comment"
                            {
                                end_idx = eclose;
                                break;
                            }
                        }
                        scan += 1;
                    }
                    out.push(' ');
                    i = end_idx;
                    continue;
                }
                if cmd == "iffalse" {
                    let mut depth = 1usize;
                    let mut scan = after_cmd;
                    let mut end_idx = len;
                    while scan < len {
                        if bytes[scan] == b'\\' {
                            if scan + 1 < len && bytes[scan + 1] == b'\\' {
                                scan += 2;
                                continue;
                            }
                            if let Some((inner_cmd, inner_after)) = read_cmd(scan) {
                                if inner_cmd == "fi" {
                                    depth -= 1;
                                    scan = inner_after;
                                    if depth == 0 {
                                        end_idx = scan;
                                        break;
                                    }
                                    continue;
                                }
                                if inner_cmd == "else" && depth == 1 {
                                    end_idx = inner_after;
                                    break;
                                }
                                let next_non_ws = bytes[inner_after..]
                                    .iter()
                                    .copied()
                                    .find(|b| !b.is_ascii_whitespace());
                                let is_nested_if = matches!(inner_cmd, "if" | "iftrue" | "iffalse")
                                    || (inner_cmd.starts_with("if")
                                        && inner_cmd != "iff"
                                        && inner_cmd != "ifthenelse"
                                        && next_non_ws != Some(b'{'));
                                if is_nested_if {
                                    depth += 1;
                                }
                                scan = inner_after;
                                continue;
                            }
                        }
                        scan += 1;
                    }
                    out.push(' ');
                    i = end_idx;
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

fn collect_tex_files(dir: &Path, depth: usize, out: &mut Vec<String>) {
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

fn collect_theorem_env_sets(tex_files: &[String]) -> (BTreeSet<String>, BTreeSet<String>) {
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

fn extract_matching_env_blocks(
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
    let Ok(tex_dir) = safe_join_strict_child(&root.join("library").join(tex_root_name), &tex_sub)
    else {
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
        pages,
        page_start,
        None,
        initial_status,
        body,
        &[],
        &[],
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "public excerpt creation helper; refactor into options struct later"
)]
pub fn create_excerpt_with_meta(
    root: &Path,
    source_id: &str,
    title: &str,
    pages: Option<&str>,
    page_start: Option<u32>,
    locator: Option<&str>,
    initial_status: ExcerptStatus,
    body: Option<&str>,
    context: &[String],
    conventions: &[String],
) -> Result<(String, PathBuf)> {
    if !is_valid_slug(source_id) {
        bail!("invalid source id `{source_id}`");
    }
    let lib = load_library(root);
    let Some(src_entry) = lib.index.sources.get(source_id) else {
        bail!("unknown library source `{source_id}` (add it first via `autocrank source add`)");
    };
    let dir = root.join("library").join("excerpts").join(source_id);
    fs::create_dir_all(&dir)?;
    let slug = unique_slug_in(&dir, &slugify(title), ".md");
    let path = dir.join(format!("{slug}.md"));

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
    };
    let content = format!("+++\n{}+++\n\n{text}", toml::to_string_pretty(&fm)?);
    fs::write(&path, content)?;
    if final_status == ExcerptStatus::Verified {
        let (verbatim, _) = split_excerpt_body(&text);
        let (method, signed_by) = if auto_verified {
            (ExcerptVerifyMethod::OpenedTexExact, None)
        } else {
            (
                ExcerptVerifyMethod::HumanVerified,
                crate::workspace::resolve_git_user_name(root),
            )
        };
        write_excerpt_verify_receipt(root, source_id, &slug, &verbatim, method, signed_by)?;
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

fn append_note_to_excerpt_body(body: &str, bullet: &str) -> String {
    let norm = body.replace("\r\n", "\n");
    let mut lines: Vec<&str> = norm.lines().collect();
    let mut fence = crate::workspace::FenceState::default();
    let mut last_notes_idx: Option<usize> = None;
    let mut next_h2_idx: Option<usize> = None;
    for (idx, line) in lines.iter().enumerate() {
        if fence.step(line) {
            continue;
        }
        if crate::workspace::match_h2_keyword(line, &["notes"]).is_some() {
            last_notes_idx = Some(idx);
            next_h2_idx = None;
        } else if last_notes_idx.is_some()
            && next_h2_idx.is_none()
            && crate::workspace::is_h2_heading(line)
        {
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
    let p = safe_join(
        &root.join("library").join("excerpts"),
        &format!("{source_id}/{excerpt_slug}.md"),
    )?;
    let raw = fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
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
    let updated = format!("+++\n{}+++\n{}", toml::to_string_pretty(&fm)?, updated_body);
    fs::write(&p, updated)?;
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
                     This sign-off is human-only: run it yourself in a regular interactive terminal (outside this agent/IDE) or `autocrank serve`."
                );
            }
        }
    }
    if !is_tty {
        bail!(
            "refusing to run `{action}` without an interactive terminal (TTY).\n\
             This sign-off is human-only: run this command interactively yourself or use `autocrank serve`."
        );
    }
    Ok(())
}

/// Enforce that `autocrank source verify-excerpt` can only run in a real human interactive TTY
/// and never from an agent harness shell.
pub fn check_human_excerpt_verify_gate<F>(is_tty: bool, env_lookup: F) -> Result<()>
where
    F: FnMut(&str) -> Option<String>,
{
    check_human_only_gate("source verify-excerpt", is_tty, env_lookup)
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

/// Save raw Markdown/frontmatter edits to an existing library excerpt with optimistic concurrency,
/// `OpenedTexExact` / `HumanVerified` receipt synchronization, and legacy card restamping.
/// Writes the verification receipt before updating `status = "verified"` on disk so receipt write
/// failures never leave an unreceipted verified excerpt claiming `"Saved & verified"`.
pub fn save_excerpt_raw(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    raw_text: &str,
    expected_sha256: &str,
    want_verify: bool,
) -> std::result::Result<SaveExcerptOutcome, SaveExcerptError> {
    if !is_valid_slug(source_id) || !is_valid_slug(excerpt_slug) {
        return Err(SaveExcerptError::BadInput(
            "Invalid source or excerpt slug".into(),
        ));
    }
    let path = safe_join(
        &root.join("library").join("excerpts"),
        &format!("{source_id}/{excerpt_slug}.md"),
    )
    .map_err(|e| SaveExcerptError::BadInput(e.to_string()))?;
    if !path.is_file() {
        return Err(SaveExcerptError::NotFound(format!(
            "Excerpt `{source_id}#{excerpt_slug}` not found (it may have been deleted or renamed)."
        )));
    }
    let existing_bytes = fs::read(&path).map_err(|e| SaveExcerptError::Internal(e.into()))?;
    let cur_sha = crate::merkle::sha256_bytes(&existing_bytes);
    if cur_sha != expected_sha256 {
        return Err(SaveExcerptError::Conflict(
            "Excerpt changed on disk since you opened it (possibly by an agent). Reload to avoid clobbering."
                .into(),
        ));
    }
    let (mut fm, body) = split_excerpt_frontmatter(raw_text)
        .map_err(|e| SaveExcerptError::BadInput(format!("Invalid excerpt frontmatter: {e}")))?;
    let pre_eval = crate::workspace::Workspace::load(root)
        .ok()
        .map(|w| crate::merkle::evaluate_workspace(&w));
    let matches_tex = excerpt_matches_source_tex(root, source_id, &body);
    let auto_verified = fm.status != ExcerptStatus::Verified && matches_tex;
    let need_rewrite_fm = auto_verified || (want_verify && fm.status != ExcerptStatus::Verified);
    let to_write = if need_rewrite_fm {
        fm.status = ExcerptStatus::Verified;
        match toml::to_string_pretty(&fm) {
            Ok(fm_str) => format!("+++\n{fm_str}+++\n{body}"),
            Err(_) => raw_text.replace("\r\n", "\n"),
        }
    } else {
        raw_text.replace("\r\n", "\n")
    };

    if fm.status == ExcerptStatus::Verified {
        let (verbatim, _) = split_excerpt_body(&body);
        let new_hash = excerpt_body_hash(&verbatim);
        let existing = load_library(root)
            .excerpt_receipts
            .get(source_id)
            .and_then(|m| m.get(excerpt_slug))
            .cloned();
        if matches_tex {
            write_excerpt_verify_receipt(
                root,
                source_id,
                excerpt_slug,
                &verbatim,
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
                        .or_else(|| crate::workspace::resolve_git_user_name(root))
                }
                _ => crate::workspace::resolve_git_user_name(root),
            };
            write_excerpt_verify_receipt(
                root,
                source_id,
                excerpt_slug,
                &verbatim,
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
        crate::workspace::atomic_write_bytes(&path, to_write.as_bytes())
            .map_err(SaveExcerptError::Internal)?;
    } else {
        crate::workspace::atomic_write_bytes(&path, to_write.as_bytes())
            .map_err(SaveExcerptError::Internal)?;
        remove_excerpt_verify_receipt(root, source_id, excerpt_slug);
    }

    if let Some(pre) = pre_eval
        && let Ok(ws_after) = crate::workspace::Workspace::load(root)
    {
        let post = crate::merkle::evaluate_workspace(&ws_after);
        crate::merkle::restamp_legacy_receipts(&ws_after, &pre, &post)
            .map_err(SaveExcerptError::Internal)?;
    }

    Ok(SaveExcerptOutcome {
        auto_verified,
        verified: want_verify || auto_verified,
    })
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
    let pre_eval = crate::workspace::Workspace::load(root)
        .ok()
        .map(|w| crate::merkle::evaluate_workspace(&w));
    let p = safe_join(
        &root.join("library").join("excerpts"),
        &format!("{source_id}/{excerpt_slug}.md"),
    )?;
    let raw = fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
    let (mut fm, body) = split_excerpt_frontmatter(&raw)?;
    fm.status = status;
    let updated = format!("+++\n{}+++\n{}", toml::to_string_pretty(&fm)?, body);
    if status == ExcerptStatus::Verified {
        let (verbatim, _) = split_excerpt_body(&body);
        let signer = crate::workspace::resolve_git_user_name(root);
        write_excerpt_verify_receipt(
            root,
            source_id,
            excerpt_slug,
            &verbatim,
            ExcerptVerifyMethod::HumanVerified,
            signer,
        )?;
        crate::workspace::atomic_write_bytes(&p, updated.as_bytes())?;
    } else {
        crate::workspace::atomic_write_bytes(&p, updated.as_bytes())?;
        remove_excerpt_verify_receipt(root, source_id, excerpt_slug);
    }
    if let Some(pre) = pre_eval
        && let Ok(ws_after) = crate::workspace::Workspace::load(root)
    {
        let post = crate::merkle::evaluate_workspace(&ws_after);
        crate::merkle::restamp_legacy_receipts(&ws_after, &pre, &post)?;
    }
    Ok(())
}

/// Flip every unverified (`draft` / `ocr_unverified` / tampered-receipt) excerpt under `source_id`
/// to `verified`, write content-bound `.evidence/_excerpts/` receipts, and cryptographically
/// re-stamp any matching legacy `.evidence/` receipts without staling cones.
/// Returns `(verified_excerpt_count, restamped_card_count)`.
pub fn verify_all_source_excerpts(root: &Path, source_id: &str) -> Result<(usize, usize)> {
    if !is_valid_slug(source_id) {
        bail!("invalid source id `{source_id}`");
    }
    let lib = load_library(root);
    if !lib.index.sources.contains_key(source_id) {
        bail!("unknown library source `{source_id}`");
    }
    let pre_eval = crate::workspace::Workspace::load(root)
        .ok()
        .map(|w| crate::merkle::evaluate_workspace(&w));
    let signer = crate::workspace::resolve_git_user_name(root);
    let mut verified_count = 0usize;
    if let Some(ex_map) = lib.excerpts.get(source_id) {
        for ex_slug in ex_map.keys() {
            if lib.is_excerpt_verified(source_id, ex_slug) {
                continue;
            }
            let p = safe_join(
                &root.join("library").join("excerpts"),
                &format!("{source_id}/{ex_slug}.md"),
            )?;
            let raw = fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
            let (mut fm, body) = split_excerpt_frontmatter(&raw)?;
            fm.status = ExcerptStatus::Verified;
            let updated = format!("+++\n{}+++\n{}", toml::to_string_pretty(&fm)?, body);
            fs::write(&p, updated)?;
            let (verbatim, _) = split_excerpt_body(&body);
            write_excerpt_verify_receipt(
                root,
                source_id,
                ex_slug,
                &verbatim,
                ExcerptVerifyMethod::HumanVerified,
                signer.clone(),
            )?;
            verified_count += 1;
        }
    }
    let mut restamped = 0usize;
    if verified_count > 0
        && let Some(pre) = pre_eval
        && let Ok(ws_after) = crate::workspace::Workspace::load(root)
    {
        let post = crate::merkle::evaluate_workspace(&ws_after);
        restamped = crate::merkle::restamp_legacy_receipts(&ws_after, &pre, &post)?;
    }
    Ok((verified_count, restamped))
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub tier: &'static str,
    pub source_id: String,
    pub location: String,
    pub snippet: String,
    pub excerpt_slug: Option<String>,
}

/// Detailed search report including exact per-source hit totals even when `hits` is truncated at `max_hits`.
#[derive(Debug, Clone, Default)]
pub struct SearchReport {
    pub hits: Vec<SearchHit>,
    pub total_matches: usize,
    pub per_source_counts: BTreeMap<String, usize>,
    pub shown_per_source: BTreeMap<String, usize>,
}

impl SearchReport {
    /// Format a compact human-readable match summary with per-source counts and truncation notice.
    pub fn format_summary(&self) -> Option<String> {
        if self.total_matches == 0 {
            return None;
        }
        let src_count = self.per_source_counts.len();
        let src_word = if src_count == 1 { "source" } else { "sources" };
        if self.hits.len() < self.total_matches {
            let mut hidden_parts = Vec::new();
            for (src_id, &total) in &self.per_source_counts {
                let shown = self.shown_per_source.get(src_id).copied().unwrap_or(0);
                let hidden = total.saturating_sub(shown);
                if hidden == 0 {
                    continue;
                }
                if shown > 0 {
                    hidden_parts.push(format!("+{hidden} more in {src_id}"));
                } else {
                    let mw = if total == 1 { "match" } else { "matches" };
                    hidden_parts.push(format!("{total} {mw} in {src_id} (not shown)"));
                }
            }
            let detail = if hidden_parts.is_empty() {
                String::new()
            } else {
                format!(" ({})", hidden_parts.join("; "))
            };
            Some(format!(
                "Showing {} of {} matches across {} {}{detail}",
                self.hits.len(),
                self.total_matches,
                src_count,
                src_word,
            ))
        } else {
            let parts: Vec<String> = self
                .per_source_counts
                .iter()
                .map(|(src_id, total)| format!("{src_id}: {total}"))
                .collect();
            let mw = if self.total_matches == 1 {
                "match"
            } else {
                "matches"
            };
            Some(format!(
                "{} {mw} across {} {src_word} ({})",
                self.total_matches,
                src_count,
                parts.join(", ")
            ))
        }
    }
}

fn contains_ignore_case(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_lower.is_ascii() {
        let nb = needle_lower.as_bytes();
        haystack
            .as_bytes()
            .windows(nb.len())
            .any(|w| w.eq_ignore_ascii_case(nb))
    } else {
        haystack.to_ascii_lowercase().contains(needle_lower)
    }
}

/// Fast deterministic search across (1) curated excerpts, (2) unpacked arXiv `.tex`,
/// and (3) page-indexed PDF text caches. Zero embeddings, exact matches first.
#[cfg(test)]
pub fn search_library(
    root: &Path,
    query: &str,
    source_filter: Option<&str>,
    max_hits: usize,
) -> Vec<SearchHit> {
    search_library_detailed(root, query, source_filter, max_hits).hits
}

pub fn search_library_detailed(
    root: &Path,
    query: &str,
    source_filter: Option<&str>,
    max_hits: usize,
) -> SearchReport {
    let lib = load_library(root);
    search_library_in_data(root, &lib, query, source_filter, max_hits)
}

pub fn search_library_in_data(
    root: &Path,
    lib: &LibraryData,
    query: &str,
    source_filter: Option<&str>,
    max_hits: usize,
) -> SearchReport {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return SearchReport::default();
    }
    let lib_dir = root.join("library");
    let mut report = SearchReport::default();

    let record_hit = |report: &mut SearchReport, hit_fn: &dyn Fn() -> SearchHit, src_id: &str| {
        report.total_matches += 1;
        *report
            .per_source_counts
            .entry(src_id.to_string())
            .or_insert(0) += 1;
        if report.hits.len() < max_hits {
            report.hits.push(hit_fn());
            *report
                .shown_per_source
                .entry(src_id.to_string())
                .or_insert(0) += 1;
        }
    };

    // Tier 1: Curated excerpts (highest fidelity; match title even when body is empty)
    for (src_id, ex_map) in &lib.excerpts {
        if source_filter.is_some_and(|sf| sf != src_id) {
            continue;
        }
        for (ex_slug, doc) in ex_map {
            let title_match = contains_ignore_case(&doc.frontmatter.title, &q);
            let mut matched = false;
            for (ln, line) in doc.body.lines().enumerate() {
                if title_match || contains_ignore_case(line, &q) {
                    record_hit(
                        &mut report,
                        &|| SearchHit {
                            tier: "excerpt",
                            source_id: src_id.clone(),
                            location: format!(
                                "{} (L{}, {})",
                                doc.frontmatter.title,
                                ln + 1,
                                doc.frontmatter.status.label()
                            ),
                            snippet: line.trim().chars().take(180).collect(),
                            excerpt_slug: Some(ex_slug.clone()),
                        },
                        src_id,
                    );
                    matched = true;
                    break;
                }
            }
            if !matched && title_match {
                record_hit(
                    &mut report,
                    &|| SearchHit {
                        tier: "excerpt",
                        source_id: src_id.clone(),
                        location: format!(
                            "{} (title, {})",
                            doc.frontmatter.title,
                            doc.frontmatter.status.label()
                        ),
                        snippet: doc.frontmatter.title.trim().chars().take(180).collect(),
                        excerpt_slug: Some(ex_slug.clone()),
                    },
                    src_id,
                );
            }
        }
    }

    // Tier 2: Unpacked arXiv `.tex` sources (strictly confined under `library/blobs/` or `library/tex/`)
    for (src_id, src) in &lib.index.sources {
        if source_filter.is_some_and(|sf| sf != src_id) {
            continue;
        }
        if let Some(ref td) = src.tex_dir
            && let Ok((tex_root_name, tex_sub)) = validate_library_tex_dir(td)
            && let Ok(dir_path) = safe_join_strict_child(&lib_dir.join(tex_root_name), &tex_sub)
        {
            search_tex_dir(&dir_path, src_id, &q, max_hits, 0, &mut report);
        }
    }

    // Tier 3: Tracked Markdown/text transcripts under `library/transcripts/`
    let transcripts_dir = lib_dir.join("transcripts");
    let mut searched_files: BTreeSet<PathBuf> = BTreeSet::new();
    for (src_id, src) in &lib.index.sources {
        if source_filter.is_some_and(|sf| sf != src_id) {
            continue;
        }
        let default_tr = format!("transcripts/{src_id}.md");
        let rel = src.transcript.as_deref().unwrap_or(&default_tr);
        let Ok(tr_sub) = validate_library_subpath(rel, "transcripts") else {
            continue;
        };
        let Ok(p) = safe_join_strict_child(&transcripts_dir, &tr_sub) else {
            continue;
        };
        if !p.is_file() {
            continue;
        }
        if fs::metadata(&p).is_ok_and(|m| m.len() as usize > MAX_TRANSCRIPT_BYTES) {
            continue;
        }
        if let Ok(content) = fs::read_to_string(&p) {
            searched_files.insert(p);
            search_anchored_text(&content, "transcript", src_id, &q, max_hits, &mut report);
        }
    }

    // Tier 4: Born-digital PDF page caches (strictly confined under `library/cache/`)
    let cache_dir = lib_dir.join("cache");
    for (src_id, src) in &lib.index.sources {
        if source_filter.is_some_and(|sf| sf != src_id) {
            continue;
        }
        let default_tc = format!("cache/{src_id}.pages.txt");
        let tc = src.text_cache.as_deref().unwrap_or(&default_tc);
        if let Ok(tc_sub) = validate_library_subpath(tc, "cache")
            && let Ok(p) = safe_join_strict_child(&cache_dir, &tc_sub)
            && !searched_files.contains(&p)
            && let Ok(content) = fs::read_to_string(&p)
        {
            search_anchored_text(&content, "pdf-cache", src_id, &q, max_hits, &mut report);
        }
    }

    report
}

fn parse_explicit_anchor(trimmed: &str) -> Option<String> {
    for (prefix, label) in [
        ("=== PAGE ", "page"),
        ("=== SLIDE ", "slide"),
        ("=== TIME ", "time"),
        ("=== SECTION ", "section"),
    ] {
        if let Some(rest) = trimmed.strip_prefix(prefix) {
            let val = rest.trim_end_matches(" ===").trim();
            if !val.is_empty() {
                return Some(format!("{label} {val}"));
            }
        }
    }
    None
}

fn search_anchored_text(
    content: &str,
    tier: &'static str,
    src_id: &str,
    q_lower: &str,
    max_hits: usize,
    report: &mut SearchReport,
) {
    let mut cur_loc = if tier == "pdf-cache" {
        "page 1".to_string()
    } else {
        "start".to_string()
    };
    let mut in_fence = false;
    let mut fence_ch = '`';
    for (idx, line) in content.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let ch = trimmed.chars().next().unwrap_or('`');
            if !in_fence {
                in_fence = true;
                fence_ch = ch;
            } else if ch == fence_ch {
                in_fence = false;
            }
        } else if !in_fence {
            if let Some(anchor) = parse_explicit_anchor(trimmed) {
                cur_loc = anchor;
                continue;
            }
            if tier == "transcript" && trimmed.starts_with('#') {
                let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
                if (1..=3).contains(&hashes)
                    && let Some(rest) = trimmed[hashes..].strip_prefix(' ')
                {
                    let h = rest.trim();
                    if !h.is_empty() {
                        cur_loc = h.chars().take(48).collect();
                    }
                }
            }
        }
        if contains_ignore_case(line, q_lower) {
            report.total_matches += 1;
            *report
                .per_source_counts
                .entry(src_id.to_string())
                .or_insert(0) += 1;
            if report.hits.len() < max_hits {
                let loc = if cur_loc == "start" {
                    format!("L{}", idx + 1)
                } else {
                    cur_loc.clone()
                };
                report.hits.push(SearchHit {
                    tier,
                    source_id: src_id.to_string(),
                    location: loc,
                    snippet: trimmed.chars().take(180).collect(),
                    excerpt_slug: None,
                });
                *report
                    .shown_per_source
                    .entry(src_id.to_string())
                    .or_insert(0) += 1;
            }
        }
    }
}

fn search_tex_dir(
    dir: &Path,
    src_id: &str,
    q_lower: &str,
    max_hits: usize,
    depth: usize,
    report: &mut SearchReport,
) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut kids: Vec<(PathBuf, fs::FileType)> = entries
        .filter_map(|x| {
            let e = x.ok()?;
            let ft = e.file_type().ok()?;
            if ft.is_symlink() {
                return None;
            }
            Some((e.path(), ft))
        })
        .collect();
    kids.sort_by(|a, b| a.0.cmp(&b.0));
    for (p, ft) in kids {
        if ft.is_dir() {
            search_tex_dir(&p, src_id, q_lower, max_hits, depth + 1, report);
        } else if p
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("tex"))
        {
            let fname = p
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_string();
            if let Ok(txt) = fs::read_to_string(&p) {
                for (idx, line) in txt.lines().enumerate() {
                    if contains_ignore_case(line, q_lower) {
                        report.total_matches += 1;
                        *report
                            .per_source_counts
                            .entry(src_id.to_string())
                            .or_insert(0) += 1;
                        if report.hits.len() < max_hits {
                            report.hits.push(SearchHit {
                                tier: "tex",
                                source_id: src_id.to_string(),
                                location: format!("{fname}:L{}", idx + 1),
                                snippet: line.trim().chars().take(180).collect(),
                                excerpt_slug: None,
                            });
                            *report
                                .shown_per_source
                                .entry(src_id.to_string())
                                .or_insert(0) += 1;
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_modern_and_legacy_arxiv_ids() {
        assert_eq!(
            normalize_arxiv_id("https://arxiv.org/abs/2412.04241v2"),
            Some("2412.04241v2".into())
        );
        assert_eq!(
            normalize_arxiv_id("arXiv:math/0502183"),
            Some("math/0502183".into())
        );
        assert_eq!(normalize_arxiv_id("./local_book.pdf"), None);
    }

    #[test]
    fn parses_source_ref_and_searches_excerpts_first() {
        assert_eq!(
            parse_source_ref("wagner#thm-11"),
            ("wagner", Some("thm-11"))
        );
        assert_eq!(parse_source_ref("wagner"), ("wagner", None));

        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("reiner.pdf");
        fs::write(&pdf, b"%PDF-1.4\nfake scanned image").unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let (sid, entry) = rt
            .block_on(add_local_pdf(
                dir.path(),
                &pdf,
                Some("Reiner, Maximal Orders (1975)"),
                Some("reiner"),
                false,
            ))
            .unwrap();
        assert_eq!(sid, "reiner");
        assert_eq!(entry.provenance, SourceProvenance::ScannedPdf);

        let (ex_slug, ex_path) = create_excerpt(
            dir.path(),
            "reiner",
            "Theorem 18.7",
            Some("176-177"),
            Some(176),
            ExcerptStatus::OcrUnverified,
        )
        .unwrap();
        assert_eq!(ex_slug, "theorem-18-7");
        fs::write(
            &ex_path,
            "+++\ntitle = \"Theorem 18.7\"\npages = \"176-177\"\npage_start = 176\nstatus = \"ocr_unverified\"\n+++\n\nEvery maximal order is hereditary.\n",
        )
        .unwrap();

        let hits = search_library(dir.path(), "hereditary", None, 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].tier, "excerpt");
        assert_eq!(hits[0].excerpt_slug.as_deref(), Some("theorem-18-7"));

        set_excerpt_status(
            dir.path(),
            "reiner",
            "theorem-18-7",
            ExcerptStatus::Verified,
        )
        .unwrap();
        let lib = load_library(dir.path());
        assert_eq!(
            lib.excerpts["reiner"]["theorem-18-7"].frontmatter.status,
            ExcerptStatus::Verified
        );
    }

    #[test]
    fn parses_page_ranges_and_rejects_control_bytes_in_excerpts() {
        assert_eq!(parse_page_range("83").unwrap(), (83, 83));
        assert_eq!(parse_page_range("76-84").unwrap(), (76, 84));
        assert!(parse_page_range("0").is_err());
        assert!(parse_page_range("85-80").is_err());

        let dir = tempfile::tempdir().unwrap();
        let pdf = dir.path().join("paper.pdf");
        fs::write(&pdf, b"%PDF-1.4\nfake").unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(add_local_pdf(dir.path(), &pdf, None, Some("paper"), false))
            .unwrap();

        let err = create_excerpt_with_body(
            dir.path(),
            "paper",
            "Lemma 1",
            Some("1"),
            Some(1),
            ExcerptStatus::Draft,
            Some("Let $\x08eta$ be a root."),
        )
        .unwrap_err();
        assert!(err.to_string().contains("0x08"));
    }

    #[test]
    fn hydrates_local_pdfs_by_sha256_and_enforces_hash_on_attach() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = tempfile::tempdir().unwrap();
        let pdf_orig = inbox.path().join("Kottwitz_Draft_v3.pdf");
        let pdf_other = inbox.path().join("unrelated.pdf");
        fs::write(&pdf_orig, b"%PDF-1.4\nkottwitz cocycle preprint\n").unwrap();
        fs::write(&pdf_other, b"%PDF-1.4\ncompletely different paper\n").unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let (slug, entry) = rt
            .block_on(add_local_pdf(
                dir.path(),
                &pdf_orig,
                Some("Kottwitz Draft"),
                Some("kott5-local"),
                false,
            ))
            .unwrap();
        assert_eq!(slug, "kott5-local");
        let recorded_sha = entry.sha256.clone().unwrap();

        // Simulate fresh git clone where library/blobs/ is missing.
        let index_before = fs::read_to_string(dir.path().join("library/index.toml")).unwrap();
        fs::remove_dir_all(dir.path().join("library/blobs")).unwrap();
        assert!(!dir.path().join("library/blobs/kott5-local.pdf").exists());

        // Mismatched PDF is rejected by attach without --force.
        let err = rt
            .block_on(attach_local_pdf(
                dir.path(),
                "kott5-local",
                &pdf_other,
                false,
                false,
                false,
            ))
            .unwrap_err();
        assert!(err.to_string().contains("SHA-256 mismatch"));

        // Hash-matched hydration finds the file even under a different filename inside a subdir,
        // and leaves tracked `library/index.toml` byte-for-byte untouched!
        let renamed_dir = inbox.path().join("downloads");
        fs::create_dir_all(&renamed_dir).unwrap();
        let renamed_pdf = renamed_dir.join("totally_arbitrary_name.pdf");
        fs::copy(&pdf_orig, &renamed_pdf).unwrap();
        let hydrated = rt
            .block_on(hydrate_local_pdfs_from_paths(
                dir.path(),
                &[renamed_dir],
                false,
            ))
            .unwrap();
        assert_eq!(hydrated.len(), 1);
        assert_eq!(hydrated[0].0, "kott5-local");
        assert!(dir.path().join("library/blobs/kott5-local.pdf").is_file());
        assert_eq!(
            fs::read_to_string(dir.path().join("library/index.toml")).unwrap(),
            index_before
        );

        // --force attaches an updated revision and refreshes the recorded SHA-256.
        let (updated, matched) = rt
            .block_on(attach_local_pdf(
                dir.path(),
                "kott5-local",
                &pdf_other,
                false,
                true,
                false,
            ))
            .unwrap();
        assert!(!matched);
        assert_ne!(updated.sha256.as_deref(), Some(recorded_sha.as_str()));
    }

    #[test]
    fn human_excerpt_verify_gate_blocks_non_tty_and_agent_envs() {
        // Non-TTY fails even with clean environment
        let err_tty = check_human_excerpt_verify_gate(false, |_| None).unwrap_err();
        assert!(err_tty.to_string().contains("interactive terminal"));

        // Agent env vars fail even if stdin is a TTY
        for var in [
            "CLAUDECODE",
            "CODEX_SANDBOX",
            "GEMINI_CLI",
            "ANTIGRAVITY_AGENT",
        ] {
            let err_agent = check_human_excerpt_verify_gate(true, |k| {
                if k == var { Some("1".into()) } else { None }
            })
            .unwrap_err();
            assert!(
                err_agent.to_string().contains(var),
                "expected {var} in error: {err_agent}"
            );
        }

        // Explicit "0"/"false" on an agent env does not false-trigger when on a real TTY
        assert!(
            check_human_excerpt_verify_gate(true, |k| {
                if k == "CLAUDECODE" {
                    Some("0".into())
                } else {
                    None
                }
            })
            .is_ok()
        );
        assert!(check_human_excerpt_verify_gate(true, |_| None).is_ok());
    }

    #[test]
    fn verbatim_tex_match_auto_verifies_opened_tex_environments_and_rejects_slices() {
        let dir = tempfile::tempdir().unwrap();
        let tex_dir = dir.path().join("library/blobs/arxiv-test-src");
        fs::create_dir_all(&tex_dir).unwrap();
        fs::write(
            tex_dir.join("main.tex"),
            "\\newtheorem{myprop}[thm]{Proposition}\n\
             % \\begin{theorem}\n\
             % Commented out fake theorem that must never match.\n\
             % \\end{theorem}\n\
             \\begin{theorem}[Zanello, Prop. 2.2]\\label{thm:z22}\n\
             % inline comment inside theorem\n\
             For every integer $a \\ge 2$, the difference polynomial $D_{a,b,c,d}(q)$ has nonnegative coefficients.\n\
             \\end{theorem}\n\
             \\begin{lemma}\\label{lem:short}\n\
             $H^1(G, M) = 0$.\n\
             \\end{lemma}\n\
             \\begin{myprop}\n\
             Suppose $A$ is finite. Then $H^1(G, A) = 0$.\n\
             \\end{myprop}\n\
             \\begin{remark}\n\
             Conjecture 1.1 is false for all $n \\ge 5$ without the regularity hypothesis.\n\
             \\end{remark}\n\
             \\begin{conjecture}\n\
             Every unimodal polynomial of degree $d$ is log-concave.\n\
             \\end{conjecture}\n",
        )
        .unwrap();
        let mut idx = LibraryIndex::default();
        idx.sources.insert(
            "arxiv-test".into(),
            LibrarySource {
                citation: "Test arXiv Paper".into(),
                provenance: SourceProvenance::OpenedTex,
                kind: Some(SourceKind::Arxiv),
                arxiv_id: Some("1709.06187".into()),
                doi: None,
                url: None,
                pdf_url: None,
                identifier: None,
                bibtex: None,
                ref_note: String::new(),
                pdf_blob: None,
                tex_dir: Some("blobs/arxiv-test-src".into()),
                text_cache: None,
                transcript: None,
                sha256: None,
            },
        );
        save_library_index(dir.path(), &idx).unwrap();

        // 1. Exact verbatim full theorem (with inline comment & \label stripped + ## Notes appended) -> auto-verified + receipt!
        let (s_ok, ok_path) = create_excerpt_with_body(
            dir.path(),
            "arxiv-test",
            "Theorem 1 verbatim",
            Some("2"),
            Some(2),
            ExcerptStatus::Draft,
            Some("For every integer $a \\ge 2$, the difference polynomial $D_{a,b,c,d}(q)$\nhas nonnegative coefficients.\n\n## Notes\n\nIn our thread notation, $D$ is `q_diff`."),
        )
        .unwrap();
        // 2. Short verbatim lemma (< 20 chars) -> auto-verified!
        let (s_short_lemma, _) = create_excerpt_with_body(
            dir.path(),
            "arxiv-test",
            "Short lemma",
            Some("3"),
            Some(3),
            ExcerptStatus::Draft,
            Some("$H^1(G, M) = 0$."),
        )
        .unwrap();
        // 3. Custom \newtheorem{myprop}{Proposition} full body -> auto-verified!
        let (s_custom_prop, _) = create_excerpt_with_body(
            dir.path(),
            "arxiv-test",
            "Custom prop",
            Some("4"),
            Some(4),
            ExcerptStatus::Draft,
            Some("Suppose $A$ is finite. Then $H^1(G, A) = 0$."),
        )
        .unwrap();
        // 4. Hypothesis-dropped interior slice of myprop -> stays Draft!
        let (s_dropped_hyp, _) = create_excerpt_with_body(
            dir.path(),
            "arxiv-test",
            "Dropped hypothesis",
            Some("4"),
            Some(4),
            ExcerptStatus::Draft,
            Some("Then $H^1(G, A) = 0$."),
        )
        .unwrap();
        // 5. 1-word alteration -> stays Draft!
        let (s_edit, _) = create_excerpt_with_body(
            dir.path(),
            "arxiv-test",
            "Theorem 1 edited",
            Some("2"),
            Some(2),
            ExcerptStatus::Draft,
            Some("For every integer $a \\ge 3$, the difference polynomial $D_{a,b,c,d}(q)$ has nonnegative coefficients."),
        )
        .unwrap();
        // 6. Remark prose -> stays Draft!
        let (s_remark, _) = create_excerpt_with_body(
            dir.path(),
            "arxiv-test",
            "Remark text",
            Some("5"),
            Some(5),
            ExcerptStatus::Draft,
            Some("Conjecture 1.1 is false for all $n \\ge 5$ without the regularity hypothesis."),
        )
        .unwrap();
        // 7. Bare conjecture body without \begin{conjecture} wrapper -> stays Draft!
        let (s_bare_conj, _) = create_excerpt_with_body(
            dir.path(),
            "arxiv-test",
            "Disguised conjecture",
            Some("6"),
            Some(6),
            ExcerptStatus::Draft,
            Some("Every unimodal polynomial of degree $d$ is log-concave."),
        )
        .unwrap();
        // 8. Explicitly framed conjecture -> auto-verified!
        let (s_framed_conj, _) = create_excerpt_with_body(
            dir.path(),
            "arxiv-test",
            "Framed conjecture",
            Some("6"),
            Some(6),
            ExcerptStatus::Draft,
            Some("\\begin{conjecture}\nEvery unimodal polynomial of degree $d$ is log-concave.\n\\end{conjecture}"),
        )
        .unwrap();

        let lib = load_library(dir.path());
        assert!(lib.is_excerpt_verified("arxiv-test", &s_ok));
        assert_eq!(
            lib.excerpt_receipts["arxiv-test"][&s_ok].method,
            ExcerptVerifyMethod::OpenedTexExact
        );
        assert!(
            lib.excerpts["arxiv-test"][&s_ok]
                .notes_section
                .contains("q_diff")
        );
        assert!(
            !lib.excerpts["arxiv-test"][&s_ok]
                .verbatim_body
                .contains("q_diff")
        );
        assert!(lib.is_excerpt_verified("arxiv-test", &s_short_lemma));
        assert!(lib.is_excerpt_verified("arxiv-test", &s_custom_prop));
        assert!(lib.is_excerpt_verified("arxiv-test", &s_framed_conj));

        assert!(!lib.is_excerpt_verified("arxiv-test", &s_dropped_hyp));
        assert!(!lib.is_excerpt_verified("arxiv-test", &s_edit));
        assert!(!lib.is_excerpt_verified("arxiv-test", &s_remark));
        assert!(!lib.is_excerpt_verified("arxiv-test", &s_bare_conj));

        // 9. Post-verification tamper of verbatim_body immediately invalidates verification!
        let tampered = fs::read_to_string(&ok_path)
            .unwrap()
            .replace("$a \\ge 2$", "$a \\ge 1$");
        fs::write(&ok_path, tampered).unwrap();
        let lib_after = load_library(dir.path());
        assert_eq!(
            lib_after.excerpts["arxiv-test"][&s_ok].frontmatter.status,
            ExcerptStatus::Verified
        );
        assert!(
            !lib_after.is_excerpt_verified("arxiv-test", &s_ok),
            "tampered verbatim body must invalidate verification receipt"
        );
        assert!(lib_after.is_excerpt_receipt_stale("arxiv-test", &s_ok));

        // 10. Forward-compatible extra fields preserve on round-trip, while corrupt receipts fail
        // closed (not verified, card-tainted, and never overwritten by backfill_excerpt_receipts).
        let rec_path = dir.path().join(format!(
            ".evidence/_excerpts/arxiv-test/{s_short_lemma}.json"
        ));
        let mut rec_val: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&rec_path).unwrap()).unwrap();
        rec_val["future_signed_by"] = serde_json::json!("Alice");
        fs::write(&rec_path, serde_json::to_string_pretty(&rec_val).unwrap()).unwrap();
        let lib_fwd = load_library(dir.path());
        assert!(lib_fwd.is_excerpt_verified("arxiv-test", &s_short_lemma));
        assert_eq!(
            lib_fwd.excerpt_receipts["arxiv-test"][&s_short_lemma]
                .extra
                .get("future_signed_by"),
            Some(&serde_json::json!("Alice"))
        );

        let corrupt_content = "{ not valid json";
        fs::write(&rec_path, corrupt_content).unwrap();
        let lib_bad = load_library(dir.path());
        assert!(lib_bad.has_invalid_excerpt_receipt("arxiv-test", &s_short_lemma));
        assert!(!lib_bad.is_excerpt_verified("arxiv-test", &s_short_lemma));
        assert_eq!(backfill_excerpt_receipts(dir.path()).unwrap(), 0);
        assert_eq!(
            fs::read_to_string(&rec_path).unwrap(),
            corrupt_content,
            "backfill must never overwrite an unreadable receipt file"
        );
    }

    #[test]
    fn search_library_detailed_reports_per_source_counts_truncation_and_limit_zero() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("library/excerpts/src-a")).unwrap();
        fs::create_dir_all(root.join("library/cache")).unwrap();
        fs::create_dir_all(root.join("library/tex/src-b")).unwrap();
        fs::write(
            root.join("library/index.toml"),
            concat!(
                "[sources.src-a]\ncitation = \"Alpha\"\nprovenance = \"local_pdf\"\ntext_cache = \"cache/src-a.pages.txt\"\n",
                "[sources.src-b]\ncitation = \"Beta\"\nprovenance = \"opened_tex\"\ntex_dir = \"tex/src-b\"\n",
            ),
        )
        .unwrap();
        // Empty-body excerpt whose title matches (verifying empty-body Tier 1 fix)
        fs::write(
            root.join("library/excerpts/src-a/ex1.md"),
            "+++\ntitle = \"Spectral Theorem\"\nstatus = \"draft\"\n+++\n",
        )
        .unwrap();
        // Tier 2 tex hits in src-b (2 hits)
        fs::write(
            root.join("library/tex/src-b/main.tex"),
            "Spectral gap line one.\nSpectral gap line two.\n",
        )
        .unwrap();
        // Tier 3 pdf-cache hits in src-a (2 hits)
        fs::write(
            root.join("library/cache/src-a.pages.txt"),
            "=== PAGE 1 ===\nSpectral radius alpha.\nSpectral radius beta.\n",
        )
        .unwrap();

        // Full search preserves tier order (excerpt -> .tex -> pdf-cache)
        let full = search_library_detailed(root, "spectral", None, 20);
        assert_eq!(full.total_matches, 5);
        assert_eq!(full.hits.len(), 5);
        assert_eq!(full.hits[0].tier, "excerpt");
        assert_eq!(full.hits[1].tier, "tex");
        assert_eq!(full.hits[2].tier, "tex");
        assert_eq!(full.hits[3].tier, "pdf-cache");
        assert_eq!(full.per_source_counts.get("src-a"), Some(&3));
        assert_eq!(full.per_source_counts.get("src-b"), Some(&2));
        let full_sum = full.format_summary().unwrap();
        assert!(full_sum.contains("5 matches across 2 sources"));
        assert!(full_sum.contains("src-a: 3"));
        assert!(full_sum.contains("src-b: 2"));

        // Truncated search (`limit = 1`) still reports exact hidden counts across BOTH sources
        let trunc = search_library_detailed(root, "spectral", None, 1);
        assert_eq!(trunc.hits.len(), 1);
        assert_eq!(trunc.total_matches, 5);
        let trunc_sum = trunc.format_summary().unwrap();
        assert!(trunc_sum.contains("Showing 1 of 5 matches"));
        assert!(trunc_sum.contains("+2 more in src-a"));
        assert!(trunc_sum.contains("2 matches in src-b (not shown)"));

        // `--limit 0` must never report zero matches or panic
        let zero = search_library_detailed(root, "spectral", None, 0);
        assert!(zero.hits.is_empty());
        assert_eq!(zero.total_matches, 5);
        let zero_sum = zero.format_summary().unwrap();
        assert!(zero_sum.contains("Showing 0 of 5 matches"));
        assert!(zero_sum.contains("3 matches in src-a (not shown)"));
    }

    #[test]
    fn non_arxiv_parsers_locators_and_ssrf_guard() {
        // Strict arXiv normalization (accepts HTTP/HTML/PDF/query/arXiv-DOI; rejects filenames & traversal)
        assert_eq!(
            normalize_arxiv_id("http://arxiv.org/pdf/2412.04241v2?context=math").as_deref(),
            Some("2412.04241v2")
        );
        assert_eq!(
            normalize_arxiv_id("https://arxiv.org/html/2412.04241v1#S2").as_deref(),
            Some("2412.04241v1")
        );
        assert_eq!(
            normalize_arxiv_id("10.48550/arXiv.2412.04241").as_deref(),
            Some("2412.04241")
        );
        assert_eq!(
            normalize_arxiv_id("math/0601001").as_deref(),
            Some("math/0601001")
        );
        assert_eq!(normalize_arxiv_id("2025.0314_lecture_notes.pdf"), None);
        assert_eq!(normalize_arxiv_id("notes/2025031_algebra.pdf"), None);
        assert_eq!(normalize_arxiv_id("2412.04241/../../evil"), None);
        assert_eq!(
            normalize_arxiv_id("https://evil.com/arxiv/2412.04241"),
            None
        );

        // DOI normalization
        assert_eq!(
            normalize_doi("doi:10.1007/978-1-4757-3849-0").as_deref(),
            Some("10.1007/978-1-4757-3849-0")
        );
        assert_eq!(
            normalize_doi("https://doi.org/10.2307/1970703").as_deref(),
            Some("10.2307/1970703")
        );
        assert_eq!(normalize_doi("not-a-doi"), None);

        // Stacks / Kerodon / Mathlib parsers
        assert_eq!(parse_stacks_tag("stacks:004z").as_deref(), Some("004Z"));
        assert_eq!(
            parse_stacks_tag("https://stacks.math.columbia.edu/tag/004Z").as_deref(),
            Some("004Z")
        );
        assert_eq!(
            parse_stacks_tag("https://stacks.math.columbia.edu/download/book.pdf"),
            None
        );
        assert_eq!(parse_kerodon_tag("kerodon:0003").as_deref(), Some("0003"));
        assert_eq!(
            parse_kerodon_tag("https://kerodon.net/tag/0003").as_deref(),
            Some("0003")
        );
        assert_eq!(
            parse_mathlib_ref("mathlib:Mathlib.Data.Nat.Prime#Nat.prime_def_lt"),
            Some((
                Some("Mathlib.Data.Nat.Prime".into()),
                "Nat.prime_def_lt".into()
            ))
        );
        assert_eq!(
            parse_mathlib_ref("mathlib:Nat.prime_def_lt"),
            Some((None, "Nat.prime_def_lt".into()))
        );
        assert_eq!(
            parse_mathlib_ref(
                "https://leanprover-community.github.io/mathlib4_docs/Mathlib/Data/Nat/Prime/Defs.html#Nat.prime_def_lt"
            ),
            Some((
                Some("Mathlib.Data.Nat.Prime.Defs".into()),
                "Nat.prime_def_lt".into()
            ))
        );

        // Generalized locator parsing
        let mk_src = |url: &str| LibrarySource {
            citation: "Ref".into(),
            kind: None,
            provenance: SourceProvenance::ExternalRef,
            arxiv_id: None,
            doi: None,
            url: Some(url.into()),
            pdf_url: None,
            identifier: None,
            bibtex: None,
            transcript: None,
            pdf_blob: None,
            sha256: None,
            tex_dir: None,
            text_cache: None,
            ref_note: String::new(),
        };
        let stacks_src = mk_src("https://stacks.math.columbia.edu");
        let kerodon_src = mk_src("https://kerodon.net");
        let mathlib_src = mk_src("https://leanprover-community.github.io/mathlib4_docs");

        assert_eq!(
            parse_locator_input("0003", Some(&kerodon_src)),
            (None, None, Some("Tag 0003".into()))
        );
        assert_eq!(
            parse_locator_input("0003", None),
            (None, None, Some("0003".into()))
        );
        assert_eq!(
            parse_locator_input("p. 13", None),
            (Some("13".into()), Some(13), None)
        );
        assert_eq!(
            parse_locator_input("pp. 13–15", None),
            (Some("13-15".into()), Some(13), None)
        );
        assert_eq!(
            parse_locator_input("§II.5, p. 112", None),
            (None, Some(112), Some("§II.5, p. 112".into()))
        );
        assert_eq!(
            parse_locator_input("Prop. 4.1.2", None),
            (None, None, Some("Prop. 4.1.2".into()))
        );
        assert_eq!(
            parse_locator_input("App. A, pp. 42–45", None),
            (None, Some(42), Some("App. A, pp. 42–45".into()))
        );

        // Canonical excerpt URLs for grouped sources
        let mk_ex = |loc: &str| ExcerptFrontmatter {
            title: "T".into(),
            pages: None,
            page_start: None,
            locator: Some(loc.into()),
            status: ExcerptStatus::Draft,
            context: vec![],
            conventions: vec![],
            suspect: false,
        };
        assert_eq!(
            excerpt_canonical_url(&stacks_src, &mk_ex("Tag 004Z")).as_deref(),
            Some("https://stacks.math.columbia.edu/tag/004Z")
        );
        assert_eq!(
            excerpt_canonical_url(&kerodon_src, &mk_ex("Tag 0003")).as_deref(),
            Some("https://kerodon.net/tag/0003")
        );
        assert_eq!(
            excerpt_canonical_url(
                &mathlib_src,
                &mk_ex("Mathlib.Data.Nat.Prime#Nat.prime_def_lt")
            )
            .as_deref(),
            Some(
                "https://leanprover-community.github.io/mathlib4_docs/Mathlib/Data/Nat/Prime.html#Nat.prime_def_lt"
            )
        );

        // SSRF redirect guard: public HTTPS allowed; HTTP / loopback / private / link-local / IPv4-mapped blocked
        assert!(is_safe_public_https_url(
            &url::Url::parse("https://doi.org/10.1007/foo").unwrap()
        ));
        for blocked in [
            "http://doi.org/10.1007/foo",
            "https://localhost/foo",
            "https://127.0.0.1/foo",
            "https://169.254.169.254/latest/meta-data",
            "https://10.0.0.1/internal",
            "https://100.64.0.1/cgnat",
            "https://[::1]/foo",
            "https://[::ffff:127.0.0.1]/foo",
            "https://[fc00::1]/foo",
        ] {
            let u = url::Url::parse(blocked).unwrap();
            assert!(
                !is_safe_public_https_url(&u),
                "expected SSRF guard to block {blocked}"
            );
        }
    }

    #[test]
    fn non_arxiv_ingestion_scanned_grouped_and_transcript_search() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let rt = tokio::runtime::Runtime::new().unwrap();

        // 1. Non-%PDF- file (.pptx) is rejected with conversion + transcript guidance
        let pptx = root.join("slides.pptx");
        fs::write(&pptx, b"PK\x03\x04not a pdf file").unwrap();
        let err = rt
            .block_on(add_local_pdf_with_options(
                root,
                &pptx,
                &PdfAddOptions::default(),
            ))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(".pptx") && err.contains("soffice") && err.contains("attach-transcript"),
            "unexpected non-PDF error: {err}"
        );

        // 2. Manual book reference creates ExternalRef with expects_pdf_blob() == false
        let (book_id, book_src) = add_reference_source(
            root,
            &ManualSourceOpts {
                id: Some("hartshorne"),
                kind: SourceKind::Book,
                citation: "R. Hartshorne, Algebraic Geometry, Springer (1977)",
                doi: Some("10.1007/978-1-4757-3849-0"),
                url: None,
                identifier: Some("ISBN 0-387-90244-9"),
                ref_note: Some("Chapter II–III standard reference."),
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap();
        assert_eq!(book_id, "hartshorne");
        assert_eq!(book_src.provenance, SourceProvenance::ExternalRef);
        assert!(!book_src.expects_pdf_blob());
        assert_eq!(
            book_src.canonical_doi_url().as_deref(),
            Some("https://doi.org/10.1007/978-1-4757-3849-0")
        );

        // 3. Traversal source_id and non-%PDF- rejected by attach_local_pdf
        let minimal_pdf = root.join("minimal.pdf");
        fs::write(&minimal_pdf, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n").unwrap();
        assert!(
            rt.block_on(attach_local_pdf(
                root,
                "../evil",
                &minimal_pdf,
                false,
                false,
                false
            ))
            .is_err()
        );
        assert!(
            rt.block_on(attach_local_pdf(
                root,
                "hartshorne",
                &pptx,
                false,
                false,
                false
            ))
            .is_err()
        );

        // 4. --scanned strips stale text cache and upgrades ExternalRef -> ScannedPdf
        fs::create_dir_all(root.join("library/cache")).unwrap();
        let stale_cache = root.join("library/cache/hartshorne.pages.txt");
        fs::write(&stale_cache, "=== PAGE 1 ===\ngarbled ocr\n").unwrap();
        let (attached_src, _) = rt
            .block_on(attach_local_pdf(
                root,
                "hartshorne",
                &minimal_pdf,
                false,
                true,
                true,
            ))
            .unwrap();
        assert_eq!(attached_src.provenance, SourceProvenance::ScannedPdf);
        assert!(attached_src.text_cache.is_none());
        assert!(!stale_cache.exists());

        // 5. Attaching a PDF to an UnrefereedPreprint MUST preserve UnrefereedPreprint
        let (unref_id, _) = add_reference_source(
            root,
            &ManualSourceOpts {
                id: Some("draft-preprint"),
                kind: SourceKind::Paper,
                citation: "Author, Draft Preprint (2025)",
                doi: None,
                url: None,
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: true,
                transcript: None,
            },
        )
        .unwrap();
        let (unref_after, _) = rt
            .block_on(attach_local_pdf(
                root,
                &unref_id,
                &minimal_pdf,
                false,
                true,
                false,
            ))
            .unwrap();
        assert_eq!(unref_after.provenance, SourceProvenance::UnrefereedPreprint);

        // 6. BibTeX import deduplicates by DOI/slug without clobbering
        let bib = r#"
@book{HartshorneDup,
  author = {Hartshorne, Robin},
  title = {Algebraic Geometry},
  year = {1977},
  doi = {10.1007/978-1-4757-3849-0}
}
@article{SerreFAC,
  author = {Serre, Jean-Pierre},
  title = {Faisceaux alg{\'e}briques coh{\'e}rents},
  journal = {Ann. of Math.},
  year = {1955},
  doi = {10.2307/1969915}
}
"#;
        let rep = import_bibtex_str(root, bib, None, None, None, false).unwrap();
        assert_eq!(rep.added.len(), 1);
        assert_eq!(rep.added[0].0, "serrefac");
        assert_eq!(rep.skipped.len(), 1);
        assert!(rep.skipped[0].1.contains("hartshorne"));

        // 7. Grouped Stacks / Mathlib excerpts share one source and avoid 48-char slug collision
        let st1 = add_grouped_reference_excerpt(
            root,
            &GroupedRefTarget::Stacks { tag: "004Z".into() },
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(st1.source_id, "stacks-project");
        assert_eq!(st1.excerpt_slug.as_deref(), Some("tag-004z"));
        assert!(!st1.reused_excerpt);
        let st2 = add_grouped_reference_excerpt(
            root,
            &GroupedRefTarget::Stacks { tag: "004Z".into() },
            None,
            None,
            None,
        )
        .unwrap();
        assert!(st2.reused_excerpt);
        assert_eq!(st2.excerpt_slug.as_deref(), Some("tag-004z"));

        let ml1 = add_grouped_reference_excerpt(
            root,
            &GroupedRefTarget::Mathlib {
                module: Some("Mathlib.Algebra.Category.ModuleCat.Sheaf.Abelian".into()),
                decl: "ModuleCat.Sheaf.first_long_theorem_name".into(),
            },
            None,
            None,
            None,
        )
        .unwrap();
        let ml2 = add_grouped_reference_excerpt(
            root,
            &GroupedRefTarget::Mathlib {
                module: Some("Mathlib.Algebra.Category.ModuleCat.Sheaf.Abelian".into()),
                decl: "ModuleCat.Sheaf.second_long_theorem_name".into(),
            },
            None,
            None,
            None,
        )
        .unwrap();
        assert_eq!(ml1.source_id, "mathlib4");
        assert_eq!(ml2.source_id, "mathlib4");
        assert!(!ml2.reused_excerpt);
        assert_ne!(
            ml1.excerpt_slug, ml2.excerpt_slug,
            "two distinct declarations in the same long Mathlib module must not collide"
        );

        // 8. Tracked transcript: rejects >5MB, supports self-attach, and searches anchored sections + fence-aware headings
        let big_tr = root.join("huge.md");
        fs::write(&big_tr, vec![b'a'; 5 * 1024 * 1024 + 1]).unwrap();
        assert!(attach_transcript(root, "serrefac", &big_tr).is_err());

        let tr_src = root.join("fac_notes.md");
        fs::write(
            &tr_src,
            concat!(
                "# Cohomology Overview\n\n",
                "```python\n# fake_heading_inside_code\nprint('ok')\n```\n\n",
                "=== SLIDE 4 ===\nSerre vanishing holds for coherent sheaves.\n\n",
                "=== TIME 14:22 ===\nQuasicoherent sheaves extend cleanly.\n\n",
                "=== SECTION 2.1 ===\nDirect image preserves coherence.\n",
            ),
        )
        .unwrap();
        let dest_tr = attach_transcript(root, "serrefac", &tr_src).unwrap();
        assert!(dest_tr.is_file());
        // Self-attach must succeed without truncating the transcript
        let dest_self = attach_transcript(root, "serrefac", &dest_tr).unwrap();
        assert_eq!(dest_self, dest_tr);
        assert!(fs::read_to_string(&dest_tr).unwrap().contains("SLIDE 4"));

        // Heading text itself is searchable, while code fence `#` is not treated as a heading
        let hit_heading =
            search_library_detailed(root, "Cohomology Overview", Some("serrefac"), 10);
        assert_eq!(hit_heading.hits.len(), 1);
        assert_eq!(hit_heading.hits[0].tier, "transcript");
        assert_eq!(hit_heading.hits[0].location, "Cohomology Overview");

        let hit_slide = search_library_detailed(root, "Serre vanishing", Some("serrefac"), 10);
        assert_eq!(hit_slide.hits.len(), 1);
        assert_eq!(hit_slide.hits[0].location, "slide 4");

        let hit_time = search_library_detailed(root, "Quasicoherent", Some("serrefac"), 10);
        assert_eq!(hit_time.hits.len(), 1);
        assert_eq!(hit_time.hits[0].location, "time 14:22");

        let hit_sec = search_library_detailed(root, "Direct image", Some("serrefac"), 10);
        assert_eq!(hit_sec.hits.len(), 1);
        assert_eq!(hit_sec.hits[0].location, "section 2.1");

        let hit_code = search_library_detailed(root, "print('ok')", Some("serrefac"), 10);
        assert_eq!(hit_code.hits.len(), 1);
        assert_eq!(
            hit_code.hits[0].location, "Cohomology Overview",
            "comment inside fenced code block must not override current Markdown heading"
        );
    }

    #[test]
    fn edit_library_source_migrates_legacy_pdf_url_guards_hosts_and_parse_errors() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "lib-edit", "t1", VerificationMode::Informal)
            .unwrap();

        // 1. Seed a legacy URL-downloaded PDF source (`kind = None`, `doi = None`, `pdf_url = None`)
        //    where `url` holds the PDF link; editing `kind`, `doi`, and `url` must migrate `pdf_url` first.
        let mut idx = LibraryIndex::default();
        idx.sources.insert(
            "legacy-pdf".to_string(),
            LibrarySource {
                provenance: SourceProvenance::LocalPdf,
                kind: None,
                citation: "Old Citation (2020)".to_string(),
                arxiv_id: None,
                doi: None,
                url: Some("https://example.org/paper.pdf".to_string()),
                pdf_url: None,
                identifier: Some("ISBN-OLD".to_string()),
                pdf_blob: Some("blobs/legacy-pdf.pdf".to_string()),
                sha256: Some("deadbeef".to_string()),
                tex_dir: None,
                text_cache: None,
                transcript: Some("transcripts/legacy-pdf.md".to_string()),
                bibtex: None,
                ref_note: "old note".to_string(),
            },
        );
        save_library_index(root, &idx).unwrap();

        let (updated, cit_changed) = edit_library_source(
            root,
            "legacy-pdf",
            &EditSourceOpts {
                citation: Some("Updated Citation (2025)"),
                kind: Some(SourceKind::Book),
                doi: Some("10.1007/978-1-4757-3849-0"),
                url: Some("https://example.org/landing"),
                identifier: Some(""),
                ref_note: Some("revised edition"),
            },
        )
        .unwrap();
        assert!(cit_changed);
        assert_eq!(updated.citation, "Updated Citation (2025)");
        assert_eq!(updated.kind, Some(SourceKind::Book));
        assert_eq!(updated.doi.as_deref(), Some("10.1007/978-1-4757-3849-0"));
        assert_eq!(
            updated.identifier, None,
            "blank identifier should clear to None"
        );
        assert_eq!(updated.url.as_deref(), Some("https://example.org/landing"));
        assert_eq!(
            updated.pdf_url.as_deref(),
            Some("https://example.org/paper.pdf"),
            "legacy PDF download URL must migrate to pdf_url before url/kind/doi change"
        );
        // Blank DOI clears back to None without losing migrated `pdf_url`
        let (cleared, cit_changed_2) = edit_library_source(
            root,
            "legacy-pdf",
            &EditSourceOpts {
                doi: Some("  "),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!cit_changed_2);
        assert_eq!(cleared.doi, None, "blank DOI should clear to None");
        assert_eq!(
            cleared.pdf_url.as_deref(),
            Some("https://example.org/paper.pdf")
        );
        assert_eq!(updated.provenance, SourceProvenance::LocalPdf);
        assert_eq!(updated.sha256.as_deref(), Some("deadbeef"));
        assert_eq!(updated.pdf_blob.as_deref(), Some("blobs/legacy-pdf.pdf"));
        assert_eq!(
            updated.transcript.as_deref(),
            Some("transcripts/legacy-pdf.md")
        );

        // Reject unsafe URL schemes
        let xss_err = edit_library_source(
            root,
            "legacy-pdf",
            &EditSourceOpts {
                url: Some("javascript:alert(1)"),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(xss_err.to_string().contains("http"));

        // 2. Canonical host guard on Stacks Project grouped source
        add_grouped_reference_excerpt(
            root,
            &GroupedRefTarget::Stacks {
                tag: "004Z".to_string(),
            },
            None,
            None,
            None,
        )
        .unwrap();
        let host_err = edit_library_source(
            root,
            "stacks-project",
            &EditSourceOpts {
                url: Some("https://example.org/not-stacks"),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(host_err.to_string().contains("stacks.math.columbia.edu"));
        let (st_ok, cit_ch2) = edit_library_source(
            root,
            "stacks-project",
            &EditSourceOpts {
                ref_note: Some("Standard reference"),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(!cit_ch2);
        assert_eq!(st_ok.ref_note, "Standard reference");

        // 3. Refuse editing when `library/index.toml` has parse errors
        fs::write(root.join("library/index.toml"), "not valid = [ toml").unwrap();
        let parse_err = edit_library_source(
            root,
            "legacy-pdf",
            &EditSourceOpts {
                ref_note: Some("should fail"),
                ..Default::default()
            },
        )
        .unwrap_err();
        assert!(parse_err.to_string().contains("parse errors"));
    }

    #[test]
    fn duplicate_id_rejection_strict_host_guards_and_suspect_skip_in_next_unverified() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "lib-hardening", "t1", VerificationMode::Informal)
            .unwrap();

        // 1. Adding a manual reference with an existing `--id` must fail instead of overwriting a scanned PDF
        let pdf = root.join("scan.pdf");
        fs::write(&pdf, b"%PDF-1.4\nscan").unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(add_local_pdf_with_options(
            root,
            &pdf,
            &PdfAddOptions {
                citation: Some("Scanned Notes (2024)"),
                explicit_id: Some("scan1"),
                scanned: true,
                ..Default::default()
            },
        ))
        .unwrap();
        let dup_err = add_reference_source(
            root,
            &ManualSourceOpts {
                id: Some("scan1"),
                kind: SourceKind::Book,
                citation: "Attempted Overwrite",
                doi: None,
                url: None,
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap_err();
        assert!(dup_err.to_string().contains("already exists"));
        let lib_after = load_library(root);
        assert_eq!(
            lib_after.index.sources["scan1"].provenance,
            SourceProvenance::ScannedPdf
        );
        assert!(lib_after.index.sources["scan1"].pdf_blob.is_some());

        // 2. Host parsing blocks substring spoofing and prevents hijacking unrelated source URLs
        add_grouped_reference_excerpt(
            root,
            &GroupedRefTarget::Stacks {
                tag: "004Z".to_string(),
            },
            None,
            None,
            None,
        )
        .unwrap();
        assert!(
            edit_library_source(
                root,
                "stacks-project",
                &EditSourceOpts {
                    url: Some("https://evil.test/stacks.math.columbia.edu"),
                    ..Default::default()
                },
            )
            .is_err()
        );
        let (_, unrelated) = add_reference_source(
            root,
            &ManualSourceOpts {
                id: Some("notes-about-kerodon"),
                kind: SourceKind::Notes,
                citation: "Personal Notes",
                doi: None,
                url: Some("https://example.org/notes/kerodon.net-summary"),
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap();
        let fm = ExcerptFrontmatter {
            title: "Section 004Z".into(),
            pages: None,
            page_start: None,
            locator: Some("004Z".into()),
            status: ExcerptStatus::Draft,
            suspect: false,
            context: Vec::new(),
            conventions: Vec::new(),
        };
        assert_eq!(
            excerpt_canonical_url(&unrelated, &fm).as_deref(),
            Some("https://example.org/notes/kerodon.net-summary"),
            "unrelated source URL must not be hijacked to kerodon.net"
        );

        // 3. `next_unverified_excerpt` skips `suspect = true` drafts to stay aligned with `Todo`
        create_excerpt_with_meta(
            root,
            "scan1",
            "Alpha",
            None,
            None,
            Some("p. 1"),
            ExcerptStatus::Draft,
            Some("A"),
            &[],
            &[],
        )
        .unwrap();
        create_excerpt_with_meta(
            root,
            "scan1",
            "Beta Suspect",
            None,
            None,
            Some("p. 2"),
            ExcerptStatus::Draft,
            Some("B"),
            &[],
            &[],
        )
        .unwrap();
        set_excerpt_suspect(root, "scan1", "beta-suspect", true).unwrap();
        create_excerpt_with_meta(
            root,
            "scan1",
            "Gamma",
            None,
            None,
            Some("p. 3"),
            ExcerptStatus::Draft,
            Some("G"),
            &[],
            &[],
        )
        .unwrap();
        let lib = load_library(root);
        let next = lib.next_unverified_excerpt("scan1", "alpha");
        assert_eq!(
            next,
            Some(("scan1".to_string(), "gamma".to_string())),
            "next_unverified_excerpt must skip suspect excerpts"
        );
    }

    #[test]
    fn set_excerpt_suspect_with_reason_preserves_verbatim_hash_across_headings() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "sus-reason", "t1", VerificationMode::Informal)
            .unwrap();
        add_reference_source(
            root,
            &ManualSourceOpts {
                id: Some("paper"),
                kind: SourceKind::Paper,
                citation: "Paper (2025)",
                doi: None,
                url: None,
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap();
        let raw_body = "For all $n \\ge 1$, $f(n) > 0$.\n\n## Notes (unhashed)\n\nInitial remark.\n\n## Appendix\n\nAssuming $f$ is continuous.\n";
        let (slug, _) = create_excerpt_with_meta(
            root,
            "paper",
            "Positivity Lemma",
            None,
            None,
            Some("p. 4"),
            ExcerptStatus::Verified,
            Some(raw_body),
            &[],
            &[],
        )
        .unwrap();
        let before = load_library(root);
        let before_ex = &before.excerpts["paper"][&slug];
        let before_hash = excerpt_body_hash(&before_ex.verbatim_body);
        assert!(before.is_excerpt_verified("paper", &slug));

        // Multiline reason attempting heading injection collapses into single line inside `## Notes`
        set_excerpt_suspect_with_reason(
            root,
            "paper",
            &slug,
            true,
            Some("fails at p = 2\n## Injected\nspoofed text"),
        )
        .unwrap();
        let after = load_library(root);
        let after_ex = &after.excerpts["paper"][&slug];
        assert!(after_ex.frontmatter.suspect);
        assert_eq!(excerpt_body_hash(&after_ex.verbatim_body), before_hash);
        assert!(after.is_excerpt_verified("paper", &slug));
        assert!(!after.is_excerpt_receipt_stale("paper", &slug));
        assert!(
            after_ex
                .notes_section
                .contains("fails at p = 2 ## Injected spoofed text")
        );
        assert!(!after_ex.verbatim_body.contains("spoofed text"));
        assert!(
            after_ex
                .verbatim_body
                .contains("Assuming $f$ is continuous.")
        );

        // Clearing with optional reason also appends cleanly without breaking receipt
        set_excerpt_suspect_with_reason(
            root,
            "paper",
            &slug,
            false,
            Some("confirmed char 0 standing assumption on p. 1"),
        )
        .unwrap();
        let cleared = load_library(root);
        let cleared_ex = &cleared.excerpts["paper"][&slug];
        assert!(!cleared_ex.frontmatter.suspect);
        assert_eq!(excerpt_body_hash(&cleared_ex.verbatim_body), before_hash);
        assert!(
            cleared_ex.notes_section.contains("Suspect cleared")
                && cleared_ex
                    .notes_section
                    .contains("confirmed char 0 standing assumption")
        );
    }

    #[test]
    fn parse_http_host_and_path_handles_idn_utf8_without_panicking() {
        let parsed = parse_http_host_and_path("http://ümlaut.de/paper.pdf").unwrap();
        assert_eq!(parsed.0, "xn--mlaut-jva.de");
        assert_eq!(parsed.1, "/paper.pdf");
        let parsed_https = parse_http_host_and_path("HTTPS://Ä.example/path").unwrap();
        assert_eq!(parsed_https.0, "xn--4ca.example");
        assert_eq!(parsed_https.1, "/path");
        assert!(parse_http_host_and_path("ftp://ümlaut.de").is_none());

        // Backslash-authority trick must resolve to `evil.com`, never `stacks.math.columbia.edu`.
        let spoof = "https://evil.com\\@stacks.math.columbia.edu/tag/004Z";
        let spoof_parsed = parse_http_host_and_path(spoof).unwrap();
        assert_eq!(spoof_parsed.0, "evil.com");
        assert!(
            parse_stacks_tag(spoof).is_none(),
            "backslash-authority spoof must not parse as Stacks tag"
        );
    }

    #[tokio::test]
    async fn resolve_local_pdf_blob_supports_symlinks_force_reattach_and_confines_paths() {
        let dir = tempfile::tempdir().unwrap();
        let ext_dir = tempfile::tempdir().unwrap();
        crate::workspace::init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid)
            .unwrap();
        let ext_pdf = ext_dir.path().join("external-book.pdf");
        fs::write(&ext_pdf, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n").unwrap();

        let (slug, src) = add_local_pdf(
            dir.path(),
            &ext_pdf,
            None,
            Some("ext-book"),
            true, // --symlink
        )
        .await
        .unwrap();
        assert_eq!(slug, "ext-book");

        // Read-only blob resolver succeeds for legitimate --symlink external PDFs.
        let resolved = resolve_local_pdf_blob(dir.path(), &slug, &src).unwrap();
        assert_eq!(resolved, ext_pdf.canonicalize().unwrap());

        // Hostile index entries pointing outside library/blobs/ MUST fail closed.
        let mut hostile_index = src.clone();
        hostile_index.pdf_blob = Some("index.toml".into());
        assert!(resolve_local_pdf_blob(dir.path(), &slug, &hostile_index).is_err());
        let mut hostile_trav = src.clone();
        hostile_trav.pdf_blob = Some("blobs/../index.toml".into());
        assert!(resolve_local_pdf_blob(dir.path(), &slug, &hostile_trav).is_err());

        // Deleting external target turns the blob into a broken symlink; attach_local_pdf --force
        // MUST unlink the broken symlink cleanly and attach a replacement PDF!
        fs::remove_file(&ext_pdf).unwrap();
        assert!(resolve_local_pdf_blob(dir.path(), &slug, &src).is_err());
        let ext_pdf2 = ext_dir.path().join("replacement.pdf");
        fs::write(&ext_pdf2, b"%PDF-1.5\n2 0 obj\n<<>>\nendobj\n%%EOF\n").unwrap();
        let (reattached, matched) =
            attach_local_pdf(dir.path(), &slug, &ext_pdf2, true, true, false)
                .await
                .unwrap();
        assert!(!matched);
        let resolved2 = resolve_local_pdf_blob(dir.path(), &slug, &reattached).unwrap();
        assert_eq!(resolved2, ext_pdf2.canonicalize().unwrap());
    }

    #[tokio::test]
    async fn library_ssrf_guard_rejects_private_and_non_https_urls() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();

        for bad in [
            "https://[::ffff:100.64.0.1]/paper.pdf",
            "https://[::ffff:127.0.0.1]/paper.pdf",
            "https://100.64.0.1/paper.pdf",
            "https://169.254.169.254/latest/meta-data",
            "http://example.com/paper.pdf",
        ] {
            assert!(!is_safe_public_https_url(&url::Url::parse(bad).unwrap()));
            let add_err = add_url_pdf(root, bad, None, None)
                .await
                .unwrap_err()
                .to_string();
            assert!(
                add_err.contains("refusing to fetch non-HTTPS or private/loopback PDF URL"),
                "add_url_pdf must reject {bad} at SSRF guard, got: {add_err}"
            );
            let src = LibrarySource {
                citation: "Bad".into(),
                provenance: SourceProvenance::LocalPdf,
                kind: Some(SourceKind::Pdf),
                arxiv_id: None,
                doi: None,
                url: None,
                pdf_url: Some(bad.into()),
                identifier: None,
                bibtex: None,
                ref_note: String::new(),
                pdf_blob: Some("blobs/bad.pdf".into()),
                tex_dir: None,
                text_cache: None,
                transcript: None,
                sha256: None,
            };
            let hyd_err = hydrate_url_pdf(root, "bad-src", &src)
                .await
                .unwrap_err()
                .to_string();
            assert!(
                hyd_err.contains("refusing to hydrate non-HTTPS or private/loopback PDF URL"),
                "hydrate_url_pdf must reject {bad} at SSRF guard, got: {hyd_err}"
            );
        }
    }

    #[tokio::test]
    async fn library_index_confinement_strict_writers_ssrf_and_safe_arxiv_unpack() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();

        // 2. Hostile tex_dir / pdf_blob / text_cache / invalid slug fail closed and never wipe excerpts.
        fs::create_dir_all(root.join("library/excerpts/keep")).unwrap();
        fs::write(
            root.join("library/excerpts/keep/important.md"),
            "+++\ntitle = \"Important\"\nstatus = \"draft\"\n+++\n\nKeep me.\n",
        )
        .unwrap();
        let hostile_arxiv = LibrarySource {
            citation: "Hostile".into(),
            provenance: SourceProvenance::OpenedTex,
            kind: Some(SourceKind::Arxiv),
            arxiv_id: Some("2401.00001".into()),
            doi: None,
            url: None,
            pdf_url: None,
            identifier: None,
            bibtex: None,
            ref_note: String::new(),
            pdf_blob: Some("index.toml".into()),
            tex_dir: Some("excerpts".into()),
            text_cache: Some("index.toml".into()),
            transcript: None,
            sha256: None,
        };
        assert!(
            hydrate_arxiv_source(root, "hostile", &hostile_arxiv)
                .await
                .is_err()
        );
        assert!(
            root.join("library/excerpts/keep/important.md").is_file(),
            "hostile tex_dir must never delete library/excerpts"
        );
        fs::write(
            root.join("library/index.toml"),
            "[sources.\"../evil\"]\ncitation = \"Bad\"\nprovenance = \"external_ref\"\n\n[sources.hostile]\ncitation = \"Hostile\"\nprovenance = \"opened_tex\"\npdf_blob = \"index.toml\"\ntex_dir = \"excerpts\"\ntext_cache = \"index.toml\"\n",
        )
        .unwrap();
        let lib_hostile = load_library(root);
        assert!(!lib_hostile.index.sources.contains_key("../evil"));
        assert!(
            lib_hostile
                .parse_errors
                .iter()
                .any(|e| e.contains("../evil"))
        );
        assert!(
            lib_hostile
                .parse_errors
                .iter()
                .any(|e| e.contains("pdf_blob"))
        );
        assert!(
            lib_hostile
                .parse_errors
                .iter()
                .any(|e| e.contains("tex_dir"))
        );
        assert!(
            lib_hostile
                .parse_errors
                .iter()
                .any(|e| e.contains("text_cache"))
        );
        let search_rep = search_library(root, "citation", None, 20);
        assert!(
            search_rep.is_empty(),
            "hostile text_cache = index.toml must not be searched"
        );

        // 3. Malformed library/index.toml fails closed across writers without overwriting the file.
        let corrupt = "[[[broken toml\n";
        fs::write(root.join("library/index.toml"), corrupt).unwrap();
        let sample_pdf = root.join("hartshorne.pdf");
        fs::write(&sample_pdf, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n").unwrap();
        let sample_tr = root.join("notes.md");
        fs::write(&sample_tr, "# Transcript\nHello\n").unwrap();
        assert!(
            add_local_pdf(root, &sample_pdf, None, None, false)
                .await
                .is_err()
        );
        assert!(
            import_bibtex_str(
                root,
                "@book{hartshorne, author={R. Hartshorne}, title={AG}, year={1977}}",
                None,
                None,
                None,
                false
            )
            .is_err()
        );
        assert!(
            add_grouped_reference_excerpt(
                root,
                &GroupedRefTarget::Stacks { tag: "004Z".into() },
                None,
                None,
                None
            )
            .is_err()
        );
        assert!(
            add_reference_source(
                root,
                &ManualSourceOpts {
                    id: Some("x"),
                    kind: SourceKind::Book,
                    citation: "Test Book",
                    doi: None,
                    url: None,
                    identifier: None,
                    ref_note: None,
                    bibtex: None,
                    unrefereed: false,
                    transcript: None,
                }
            )
            .is_err()
        );
        assert!(
            edit_library_source(
                root,
                "x",
                &EditSourceOpts {
                    citation: Some("New"),
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert!(
            attach_local_pdf(root, "x", &sample_pdf, false, false, false)
                .await
                .is_err()
        );
        assert!(attach_transcript(root, "x", &sample_tr).is_err());
        assert_eq!(
            fs::read_to_string(root.join("library/index.toml")).unwrap(),
            corrupt,
            "malformed library/index.toml must never be wiped by writers"
        );

        // 4. Clean index: unrelated broken excerpt does NOT block index edits; duplicate --id rejected;
        //    PDF without --id allocates `hartshorne-2` instead of clobbering ExternalRef `hartshorne`.
        fs::remove_file(root.join("library/index.toml")).unwrap();
        fs::create_dir_all(root.join("library/excerpts/broken")).unwrap();
        fs::write(
            root.join("library/excerpts/broken/bad.md"),
            "not frontmatter",
        )
        .unwrap();
        let (ref_slug, _) = add_reference_source(
            root,
            &ManualSourceOpts {
                id: Some("hartshorne"),
                kind: SourceKind::Book,
                citation: "R. Hartshorne, Algebraic Geometry",
                doi: None,
                url: None,
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap();
        assert_eq!(ref_slug, "hartshorne");
        assert!(
            add_local_pdf(root, &sample_pdf, None, Some("hartshorne"), false)
                .await
                .is_err(),
            "explicit --id collision must fail closed"
        );
        let (auto_slug, _) = add_local_pdf(root, &sample_pdf, None, None, false)
            .await
            .unwrap();
        assert_eq!(
            auto_slug, "hartshorne-2",
            "auto slug must avoid colliding with existing ExternalRef entry"
        );
        let idx_now = load_library_index_strict(root).unwrap();
        assert_eq!(
            idx_now.sources["hartshorne"].provenance,
            SourceProvenance::ExternalRef
        );

        // 5. Safe tar extraction: drops symlinks, rejects `../` traversal, extracts valid `.tex`,
        //    and TeX walkers ignore symlinks.
        fn make_tar_entry(name: &str, typeflag: u8, linkname: &str, data: &[u8]) -> Vec<u8> {
            let mut hdr = [0u8; 512];
            hdr[..name.len()].copy_from_slice(name.as_bytes());
            hdr[100..107].copy_from_slice(b"0000644");
            hdr[108..115].copy_from_slice(b"0000000");
            hdr[116..123].copy_from_slice(b"0000000");
            let sz = format!("{:011o}", data.len());
            hdr[124..135].copy_from_slice(sz.as_bytes());
            hdr[136..147].copy_from_slice(b"00000000000");
            hdr[148..156].copy_from_slice(b"        ");
            hdr[156] = typeflag;
            hdr[157..157 + linkname.len()].copy_from_slice(linkname.as_bytes());
            hdr[257..263].copy_from_slice(b"ustar\0");
            hdr[263..265].copy_from_slice(b"00");
            let cksum: u64 = hdr.iter().map(|&b| u64::from(b)).sum();
            let ck = format!("{cksum:06o}\0 ");
            hdr[148..156].copy_from_slice(ck.as_bytes());
            let mut out = hdr.to_vec();
            out.extend_from_slice(data);
            let rem = data.len() % 512;
            if rem != 0 {
                out.extend(std::iter::repeat_n(0u8, 512 - rem));
            }
            out
        }

        let mut tar_with_symlink = Vec::new();
        tar_with_symlink.extend_from_slice(&make_tar_entry(
            "main.tex",
            b'0',
            "",
            b"\\documentclass{article}\\begin{document}Hello\\end{document}",
        ));
        tar_with_symlink.extend_from_slice(&make_tar_entry(
            "leak.tex",
            b'2',
            "../../../../.env",
            b"",
        ));
        tar_with_symlink.extend_from_slice(&[0u8; 1024]);

        let unpack_dir = root.join("library/blobs/tar-test-src");
        let ok = unpack_arxiv_eprint_safe(&tar_with_symlink, &unpack_dir)
            .await
            .unwrap();
        assert!(ok);
        assert!(unpack_dir.join("main.tex").is_file());
        assert!(
            unpack_dir.join("leak.tex").symlink_metadata().is_err(),
            "symlink tar entry must never be extracted"
        );

        let mut tar_with_traversal = Vec::new();
        tar_with_traversal.extend_from_slice(&make_tar_entry("../escaped.tex", b'0', "", b"evil"));
        tar_with_traversal.extend_from_slice(&[0u8; 1024]);
        let unpack_trav = root.join("library/blobs/tar-trav-src");
        assert!(
            unpack_arxiv_eprint_safe(&tar_with_traversal, &unpack_trav)
                .await
                .is_err(),
            "path traversal tar entry must fail closed"
        );
        assert!(!root.join("library/blobs/escaped.tex").exists());

        #[cfg(unix)]
        {
            let secret = root.join("secret_outside.tex");
            fs::write(&secret, "TOP_SECRET_MARKER").unwrap();
            let sym_dir = root.join("library/blobs/symwalk-src");
            fs::create_dir_all(&sym_dir).unwrap();
            std::os::unix::fs::symlink(&secret, sym_dir.join("leak.tex")).unwrap();
            assert!(!dir_has_tex_files(&sym_dir));
            let mut collected = Vec::new();
            collect_tex_files(&sym_dir, 0, &mut collected);
            assert!(collected.is_empty());
            let mut rep = SearchReport::default();
            search_tex_dir(&sym_dir, "symwalk", "top_secret_marker", 10, 0, &mut rep);
            assert!(rep.hits.is_empty());
        }
    }

    #[test]
    fn split_and_append_excerpt_notes_respect_fences_indentation_and_word_boundaries() {
        let body = "\
Main verbatim theorem.

```md
## Notes
This fenced heading is part of the verbatim quote.
```

    ## Notes
Indented 4 spaces is a code block, not a heading.

## Notes2
Not a word-boundary match for Notes.

## Notes (errata)
First note line.

```md
## Statement
Fenced heading inside notes must stay inside notes.
```

Trailing note after fence.
";
        let (verbatim, notes) = split_excerpt_body(body);
        assert!(verbatim.contains("Main verbatim theorem."));
        assert!(verbatim.contains("This fenced heading is part of the verbatim quote."));
        assert!(verbatim.contains("Indented 4 spaces is a code block"));
        assert!(verbatim.contains("## Notes2"));
        assert!(!verbatim.contains("First note line."));
        assert!(!verbatim.contains("Fenced heading inside notes"));
        assert!(!verbatim.contains("Trailing note after fence."));
        assert!(notes.contains("First note line."));
        assert!(notes.contains("Fenced heading inside notes"));
        assert!(notes.contains("Trailing note after fence."));

        // Real workspace round-trip: verified excerpt with fenced `## Statement` inside `## Notes`
        // keeps its verbatim SHA-256 and verified receipt intact across suspect-note appends.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(
            root,
            "ExcerptFenceTest",
            "t1",
            crate::model::VerificationMode::Informal,
        )
        .unwrap();
        fs::write(
            root.join("library/index.toml"),
            "[sources.p1]\ncitation = \"Paper 1\"\nprovenance = \"local_pdf\"\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("library/excerpts/p1")).unwrap();
        let ex_raw = format!("+++\ntitle = \"Theorem 1\"\nstatus = \"draft\"\n+++\n\n{body}");
        fs::write(root.join("library/excerpts/p1/thm1.md"), ex_raw).unwrap();
        set_excerpt_status(root, "p1", "thm1", ExcerptStatus::Verified).unwrap();

        let lib0 = crate::workspace::Workspace::load(root).unwrap().library;
        let doc0 = &lib0.excerpts["p1"]["thm1"];
        let hash0 = excerpt_body_hash(&doc0.verbatim_body);
        assert!(
            !lib0.is_excerpt_receipt_stale("p1", "thm1"),
            "freshly verified excerpt must not be stale"
        );

        set_excerpt_suspect_with_reason(root, "p1", "thm1", true, Some("check hypothesis"))
            .unwrap();
        let lib1 = crate::workspace::Workspace::load(root).unwrap().library;
        let doc1 = &lib1.excerpts["p1"]["thm1"];
        assert_eq!(
            excerpt_body_hash(&doc1.verbatim_body),
            hash0,
            "appending suspect reason must not alter verbatim_body hash"
        );
        assert!(
            !lib1.is_excerpt_receipt_stale("p1", "thm1"),
            "appending suspect reason must not stale verified receipt"
        );
        assert!(
            doc1.notes_section.contains("Trailing note after fence."),
            "existing notes preserved"
        );
        assert!(
            doc1.notes_section.contains("check hypothesis"),
            "suspect reason appended to notes_section"
        );
        let fence_end = doc1.notes_section.rfind("```").unwrap();
        let reason_pos = doc1.notes_section.find("check hypothesis").unwrap();
        assert!(
            reason_pos > fence_end,
            "appended suspect bullet must land outside fenced block: {}",
            doc1.notes_section
        );

        // Fenced `## Notes` in verbatim with no real `## Notes` must append a fresh `## Notes` section.
        let verbatim_only = "Theorem text.\n```md\n## Notes\nfenced\n```\n";
        let appended = append_note_to_excerpt_body(verbatim_only, "- New note");
        let (v2, n2) = split_excerpt_body(&appended);
        assert_eq!(v2, verbatim_only.trim());
        assert_eq!(n2, "- New note");
    }

    #[test]
    fn opened_tex_exact_filters_conjecture_overrides_remark_names_and_comment_blocks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let tex_dir = root.join("library/blobs/p-filter-src");
        fs::create_dir_all(&tex_dir).unwrap();
        fs::write(
            tex_dir.join("main.tex"),
            "\\newtheorem{claim}{Conjecture}\n\
             \\newtheorem{remthm}{Remark on Theorem}\n\
             \\newtheorem{ctex}{Counterexample to Theorem}\n\
             \\newtheorem{fact}{Remark}\n\
             \\newtheorem{qenv}{Open Problem}\n\
             \\begin{claim}\n\
             Every even integer above 2 is a sum of two primes.\n\
             \\end{claim}\n\
             \\begin{remthm}\n\
             Remark text about theorem hypotheses.\n\
             \\end{remthm}\n\
             \\begin{ctex}\n\
             Counterexample graph on five vertices.\n\
             \\end{ctex}\n\
             \\begin{fact}\n\
             Repurposed fact environment holding a remark.\n\
             \\end{fact}\n\
             \\begin{qenv}\n\
             Does every expander admit a short basis?\n\
             \\end{qenv}\n\
             \\begin{comment}\n\
             \\begin{theorem}\n\
             Scrapped theorem inside comment environment.\n\
             \\end{theorem}\n\
             \\end{comment}\n\
             \\iffalse\n\
             \\iftrue\n\
             nested conditional\n\
             \\fi\n\
             \\begin{theorem}\n\
             Scrapped theorem inside nested iffalse block.\n\
             \\end{theorem}\n\
             \\fi\n\
             \\iffalse\n\
             Note: $A \\iff B$ uses math iff, not a TeX conditional.\n\
             \\fi\n\
             \\begin{theorem}\n\
             Live theorem after math iff inside iffalse: $P \\iff Q$.\n\
             \\end{theorem}\n",
        )
        .unwrap();
        let mut idx = LibraryIndex::default();
        idx.sources.insert(
            "p-filter".into(),
            LibrarySource {
                citation: "Filter Test Paper".into(),
                provenance: SourceProvenance::OpenedTex,
                kind: Some(SourceKind::Arxiv),
                arxiv_id: Some("2501.00001".into()),
                doi: None,
                url: None,
                pdf_url: None,
                identifier: None,
                bibtex: None,
                ref_note: String::new(),
                pdf_blob: None,
                tex_dir: Some("blobs/p-filter-src".into()),
                text_cache: None,
                transcript: None,
                sha256: None,
            },
        );
        save_library_index(root, &idx).unwrap();

        // `\newtheorem{claim}{Conjecture}` removes `claim` from `trusted`, so bare body fails...
        assert!(!excerpt_matches_source_tex(
            root,
            "p-filter",
            "Every even integer above 2 is a sum of two primes."
        ));
        // ...while explicit `\begin{claim}...\end{claim}` still matches as a conjecture env.
        assert!(excerpt_matches_source_tex(
            root,
            "p-filter",
            "\\begin{claim}\nEvery even integer above 2 is a sum of two primes.\n\\end{claim}"
        ));
        // `\newtheorem{qenv}{Open Problem}` requires explicit conjecture framing too.
        assert!(!excerpt_matches_source_tex(
            root,
            "p-filter",
            "Does every expander admit a short basis?"
        ));
        assert!(excerpt_matches_source_tex(
            root,
            "p-filter",
            "\\begin{qenv}\nDoes every expander admit a short basis?\n\\end{qenv}"
        ));
        // Remark/Counterexample display names and repurposed default `fact` must never match.
        assert!(!excerpt_matches_source_tex(
            root,
            "p-filter",
            "Remark text about theorem hypotheses."
        ));
        assert!(!excerpt_matches_source_tex(
            root,
            "p-filter",
            "\\begin{remthm}\nRemark text about theorem hypotheses.\n\\end{remthm}"
        ));
        assert!(!excerpt_matches_source_tex(
            root,
            "p-filter",
            "Counterexample graph on five vertices."
        ));
        assert!(!excerpt_matches_source_tex(
            root,
            "p-filter",
            "Repurposed fact environment holding a remark."
        ));
        // Commented-out theorems in `\begin{comment}` or `\iffalse...\fi` must never match.
        assert!(!excerpt_matches_source_tex(
            root,
            "p-filter",
            "Scrapped theorem inside comment environment."
        ));
        assert!(!excerpt_matches_source_tex(
            root,
            "p-filter",
            "Scrapped theorem inside nested iffalse block."
        ));
        // Live theorem after `\iffalse ... \iff ... \fi` still matches cleanly.
        assert!(excerpt_matches_source_tex(
            root,
            "p-filter",
            "Live theorem after math iff inside iffalse: $P \\iff Q$."
        ));
    }

    #[test]
    fn library_offline_edge_cases_render_cap_locators_xml_backfill_transcript_and_doi() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // 1. `render_pdf_pages` rejects 41 pages (`1-41`) and allows 40 (`1-40`, reaching missing source).
        let rt = tokio::runtime::Runtime::new().unwrap();
        let err_41 = rt
            .block_on(render_pdf_pages(root, "p1", "1-41", None, 150))
            .unwrap_err()
            .to_string();
        assert!(
            err_41.contains("41 pages") && err_41.contains("max 40"),
            "41-page request must be rejected by cap: {err_41}"
        );
        let err_40 = rt
            .block_on(render_pdf_pages(root, "p1", "1-40", None, 150))
            .unwrap_err()
            .to_string();
        assert!(
            err_40.contains("unknown library source"),
            "40-page request must pass the cap check: {err_40}"
        );

        // 2. `parse_locator_input` rejects reversed ranges and does not skip arbitrary words after `p.`.
        assert_eq!(
            parse_locator_input("10-5", None),
            (None, None, Some("10-5".to_string()))
        );
        assert_eq!(
            parse_locator_input("5-10", None),
            (Some("5-10".to_string()), Some(5), None)
        );
        assert_eq!(
            parse_locator_input("p. iv, Theorem 3", None),
            (None, None, Some("p. iv, Theorem 3".to_string()))
        );
        assert_eq!(
            parse_locator_input("§II.5, p. 112", None),
            (None, Some(112), Some("§II.5, p. 112".to_string()))
        );
        assert_eq!(
            parse_locator_input("p. iv, p. 12", None),
            (None, Some(12), Some("p. iv, p. 12".to_string()))
        );

        // 3. `extract_xml_tag` & `extract_arxiv_citation`: tag boundaries, self-closing tags, attributes, single-pass entities.
        let atom = r#"<?xml version="1.0"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Feed Title Should Not Match Entry</title>
  <entry xml:lang="en">
    <title_alt>Wrong Prefix Tag</title_alt>
    <title/>
    <title type="text">A &amp;lt; B &amp; &quot;Quotes&quot; &apos;Ok&apos; &#39;Num&#39;</title>
    <published>2024-03-01T00:00:00Z</published>
    <author xml:lang="en"><name>Ada Lovelace</name></author>
    <author><name>Emmy Noether</name></author>
  </entry>
</feed>"#;
        let cite = extract_arxiv_citation(atom, "2403.00001");
        assert_eq!(
            cite,
            "Ada Lovelace & Emmy Noether, A &lt; B & \"Quotes\" 'Ok' 'Num' (2024, arXiv:2403.00001)"
        );

        // 4. `backfill_excerpt_receipts` positive backfill + idempotence, and `attach_transcript` non-UTF-8 rejection.
        crate::workspace::init_workspace(
            root,
            "BackfillTest",
            "t1",
            crate::model::VerificationMode::Informal,
        )
        .unwrap();
        let mut idx = LibraryIndex::default();
        idx.sources.insert(
            "p1".into(),
            LibrarySource {
                citation: "Paper 1".into(),
                provenance: SourceProvenance::LocalPdf,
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
                transcript: None,
                sha256: None,
            },
        );
        save_library_index(root, &idx).unwrap();
        fs::create_dir_all(root.join("library/excerpts/p1")).unwrap();
        fs::write(
            root.join("library/excerpts/p1/thm1.md"),
            "+++\ntitle = \"Theorem 1\"\nstatus = \"verified\"\n+++\n\nVerbatim theorem text.\n",
        )
        .unwrap();
        assert_eq!(backfill_excerpt_receipts(root).unwrap(), 1);
        assert!(root.join(".evidence/_excerpts/p1/thm1.json").is_file());
        assert_eq!(
            backfill_excerpt_receipts(root).unwrap(),
            0,
            "backfill must be idempotent"
        );

        let bad_utf8 = root.join("bad_transcript.md");
        fs::write(&bad_utf8, [0xff_u8, 0xfe, 0x00, 0x80]).unwrap();
        let tr_err = attach_transcript(root, "p1", &bad_utf8)
            .unwrap_err()
            .to_string();
        assert!(
            tr_err.contains("UTF-8") || tr_err.contains("utf-8"),
            "non-UTF-8 transcript must be rejected: {tr_err}"
        );

        // 5. `normalize_doi` edge cases (SICI punctuation, traversal, backslash, bounds).
        assert_eq!(
            normalize_doi("10.1002/(SICI)1097-0142(19991115)86:10<2000::AID-CNCR18>3.0.CO;2-M")
                .as_deref(),
            Some("10.1002/(SICI)1097-0142(19991115)86:10<2000::AID-CNCR18>3.0.CO;2-M")
        );
        assert_eq!(normalize_doi("10.1000/abc/../def"), None);
        assert_eq!(normalize_doi("10.1000/abc\\def"), None);
        assert_eq!(normalize_doi("10.123/short-prefix"), None);
        assert_eq!(normalize_doi("10.1234567890/too-long-prefix"), None);
    }
}
