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

impl LibraryData {
    /// True iff `.evidence/_excerpts/<source_id>/<excerpt_slug>.json` exists on disk but failed to parse.
    pub fn has_invalid_excerpt_receipt(&self, source_id: &str, excerpt_slug: &str) -> bool {
        self.invalid_excerpt_receipts
            .contains(&(source_id.to_string(), excerpt_slug.to_string()))
    }

    /// True iff `source_id#excerpt_slug` is effectively verified:
    /// `frontmatter.status == Verified`, its `.evidence/_excerpts/` receipt is not corrupt, AND
    /// (if a receipt exists) its `body_hash` still matches `sha256(canonicalize_text(&doc.verbatim_body))`.
    pub fn is_excerpt_verified(&self, source_id: &str, excerpt_slug: &str) -> bool {
        let Some(ex) = self
            .excerpts
            .get(source_id)
            .and_then(|m| m.get(excerpt_slug))
        else {
            return false;
        };
        if ex.frontmatter.status != ExcerptStatus::Verified {
            return false;
        }
        if self.has_invalid_excerpt_receipt(source_id, excerpt_slug) {
            return false;
        }
        if let Some(rec) = self
            .excerpt_receipts
            .get(source_id)
            .and_then(|m| m.get(excerpt_slug))
        {
            return rec.body_hash == excerpt_body_hash(&ex.verbatim_body);
        }
        true
    }

    /// True iff frontmatter says `status = "verified"` but the `.evidence/_excerpts/` receipt
    /// hash does not match the current `verbatim_body` (post-verification edit / tamper).
    pub fn is_excerpt_receipt_stale(&self, source_id: &str, excerpt_slug: &str) -> bool {
        let Some(ex) = self
            .excerpts
            .get(source_id)
            .and_then(|m| m.get(excerpt_slug))
        else {
            return false;
        };
        if ex.frontmatter.status != ExcerptStatus::Verified {
            return false;
        }
        self.excerpt_receipts
            .get(source_id)
            .and_then(|m| m.get(excerpt_slug))
            .is_some_and(|rec| rec.body_hash != excerpt_body_hash(&ex.verbatim_body))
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
/// Everything under a top-level `## Notes` heading is excluded from hashing, receipt binding,
/// `.tex` matching, and blind referee prompts; any subsequent non-Notes `## ` heading resumes verbatim.
pub fn split_excerpt_body(body: &str) -> (String, String) {
    let mut verbatim = Vec::new();
    let mut notes = Vec::new();
    let mut in_notes = false;
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(h) = trimmed.strip_prefix("## ") {
            let low = h.trim().to_ascii_lowercase();
            if low.starts_with("notes") {
                in_notes = true;
                continue;
            } else if in_notes {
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

pub fn load_library(root: &Path) -> LibraryData {
    let mut data = LibraryData::default();
    let lib_dir = root.join("library");
    let idx_path = lib_dir.join("index.toml");
    if idx_path.is_file() {
        match fs::read_to_string(&idx_path)
            .map_err(anyhow::Error::from)
            .and_then(|s| Ok(toml::from_str::<LibraryIndex>(&s)?))
        {
            Ok(idx) => data.index = idx,
            Err(e) => data.parse_errors.push(format!("library/index.toml: {e}")),
        }
    }

    let ex_root = lib_dir.join("excerpts");
    if ex_root.is_dir()
        && let Ok(src_dirs) = fs::read_dir(&ex_root)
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
                    if !p.is_file() || p.extension().and_then(|e| e.to_str()) != Some("md") {
                        continue;
                    }
                    let slug = p
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                        .to_string();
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
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, serde_json::to_string_pretty(&rec)? + "\n")?;
    fs::rename(&tmp, &path)?;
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
    let lib_dir = root.join("library");
    fs::create_dir_all(&lib_dir)?;
    let p = lib_dir.join("index.toml");
    let tmp = p.with_extension("toml.tmp");
    fs::write(&tmp, toml::to_string_pretty(index)?)?;
    fs::rename(&tmp, &p)?;
    Ok(())
}

/// Detect whether `input` looks like an arXiv identifier or arXiv URL and return canonical ID.
pub fn normalize_arxiv_id(input: &str) -> Option<String> {
    let s = input.trim();
    let stripped = s
        .strip_prefix("https://arxiv.org/abs/")
        .or_else(|| s.strip_prefix("http://arxiv.org/abs/"))
        .or_else(|| s.strip_prefix("https://arxiv.org/pdf/"))
        .or_else(|| s.strip_prefix("arxiv:"))
        .or_else(|| s.strip_prefix("arXiv:"))
        .unwrap_or(s);
    let clean = stripped.trim_end_matches(".pdf").trim();
    // Modern form: YYMM.NNNNN[vN]
    let bytes = clean.as_bytes();
    if bytes.len() >= 9
        && bytes[0..4].iter().all(|b| b.is_ascii_digit())
        && bytes[4] == b'.'
        && bytes[5..9].iter().all(|b| b.is_ascii_digit())
    {
        return Some(clean.to_string());
    }
    // Legacy form: math/0502183 or alg-geom/9604005
    if let Some((cat, num)) = clean.split_once('/') {
        let num_digits: String = num.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !cat.is_empty()
            && cat
                .chars()
                .all(|c| c.is_ascii_alphabetic() || c == '-' || c == '.')
            && num_digits.len() == 7
        {
            return Some(clean.to_string());
        }
    }
    None
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}");
    let start = xml.find(&open)?;
    let after_gt = xml[start..].find('>')? + start + 1;
    let close = format!("</{tag}>");
    let end = xml[after_gt..].find(&close)? + after_gt;
    Some(
        xml[after_gt..end]
            .replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" "),
    )
}

fn extract_arxiv_citation(atom_xml: &str, arxiv_id: &str) -> String {
    let entry = atom_xml
        .find("<entry>")
        .map_or(atom_xml, |i| &atom_xml[i..]);
    let title = extract_xml_tag(entry, "title").unwrap_or_else(|| format!("arXiv:{arxiv_id}"));
    let year = extract_xml_tag(entry, "published")
        .map(|d| d.chars().take(4).collect::<String>())
        .unwrap_or_default();
    let mut authors = Vec::new();
    let mut cursor = entry;
    while let Some(a_idx) = cursor.find("<author>") {
        let rest = &cursor[a_idx + 8..];
        if let Some(a_end) = rest.find("</author>") {
            if let Some(name) = extract_xml_tag(&rest[..a_end], "name") {
                authors.push(name);
            }
            cursor = &rest[a_end + 9..];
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

    let mut data = load_library(root);
    let slug = match explicit_id {
        Some(s) if is_valid_slug(s) => s.to_string(),
        Some(s) => slugify(s),
        None => slugify(&format!("arxiv-{arxiv_id}")),
    };

    let client = reqwest::Client::builder()
        .user_agent("autocrank/0.1 (math research workbench)")
        .build()?;

    // 1. Metadata
    let api_url = format!("https://export.arxiv.org/api/query?id_list={arxiv_id}");
    let (citation, metadata_ok) = match client.get(&api_url).send().await {
        Ok(resp) if resp.status().is_success() => {
            let xml = resp.text().await.unwrap_or_default();
            (extract_arxiv_citation(&xml, arxiv_id), true)
        }
        _ => (format!("arXiv:{arxiv_id}"), false),
    };

    // 2. PDF download
    let pdf_rel = format!("blobs/{slug}.pdf");
    let pdf_path = lib_dir.join(&pdf_rel);
    let pdf_url = format!("https://arxiv.org/pdf/{arxiv_id}.pdf");
    let mut sha256 = None;
    let mut has_pdf = false;
    if let Ok(resp) = client.get(&pdf_url).send().await
        && resp.status().is_success()
    {
        let bytes = resp.bytes().await?;
        if bytes.starts_with(b"%PDF") {
            sha256 = Some(sha256_bytes(&bytes));
            fs::write(&pdf_path, &bytes)?;
            has_pdf = true;
        }
    }

    // 3. Raw TeX e-print download & unpack
    let tex_rel = format!("blobs/{slug}-src");
    let tex_dir = lib_dir.join(&tex_rel);
    let eprint_url = format!("https://arxiv.org/e-print/{arxiv_id}");
    let mut has_tex = false;
    if let Ok(resp) = client.get(&eprint_url).send().await
        && resp.status().is_success()
    {
        let bytes = resp.bytes().await?;
        if !bytes.starts_with(b"%PDF") && !bytes.is_empty() {
            let _ = fs::remove_dir_all(&tex_dir);
            fs::create_dir_all(&tex_dir)?;
            let archive = blobs_dir.join(format!("{slug}.eprint"));
            fs::write(&archive, &bytes)?;
            // Try tar -xzf first (multi-file arXiv tarball), then gunzip (single .tex.gz), else plain .tex
            let tar_ok = Command::new("tar")
                .arg("-xzf")
                .arg(&archive)
                .arg("-C")
                .arg(&tex_dir)
                .output()
                .await
                .is_ok_and(|o| o.status.success());
            if !tar_ok {
                // Try single gzipped .tex
                let gz_out = Command::new("gunzip")
                    .arg("-c")
                    .arg(&archive)
                    .output()
                    .await;
                match gz_out {
                    Ok(o) if o.status.success() && !o.stdout.is_empty() => {
                        fs::write(tex_dir.join("main.tex"), &o.stdout)?;
                    }
                    _ => {
                        if bytes.windows(14).any(|w| w == b"\\documentclass")
                            || bytes.windows(6).any(|w| w == b"\\begin")
                        {
                            fs::write(tex_dir.join("main.tex"), &bytes)?;
                        }
                    }
                }
            }
            let _ = fs::remove_file(&archive);
            has_tex = dir_has_tex_files(&tex_dir);
            if !has_tex {
                let _ = fs::remove_dir_all(&tex_dir);
            }
        }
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
        arxiv_id: Some(arxiv_id.to_string()),
        doi: None,
        url: None,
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
        sha256,
    };

    data.index.sources.insert(slug.clone(), entry.clone());
    save_library_index(root, &data.index)?;
    Ok((slug, entry))
}

fn dir_has_tex_files(dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    for e in entries.filter_map(|x| x.ok()) {
        let p = e.path();
        if p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("tex") {
            return true;
        }
        if p.is_dir() && dir_has_tex_files(&p) {
            return true;
        }
    }
    false
}

/// Extract page-indexed text using `pdftotext` if installed. Returns relative cache path only if
/// the PDF actually has a usable text layer (not an image-only scan).
async fn try_extract_pdf_pages(lib_dir: &Path, slug: &str, pdf_path: &Path) -> Option<String> {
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
    let mut formatted = String::new();
    for (idx, page) in text.split('\x0c').enumerate() {
        if page.trim().is_empty() {
            continue;
        }
        formatted.push_str(&format!("=== PAGE {} ===\n{}\n", idx + 1, page.trim()));
    }
    fs::write(lib_dir.join(&rel), formatted).ok()?;
    Some(rel)
}

/// Register a local PDF file (copying or symlinking into `library/blobs/`).
/// Detects automatically via `pdftotext` whether it's born-digital (`local_pdf`) or a scan (`scanned_pdf`).
pub async fn add_local_pdf(
    root: &Path,
    pdf_src: &Path,
    citation: Option<&str>,
    explicit_id: Option<&str>,
    use_symlink: bool,
) -> Result<(String, LibrarySource)> {
    if !pdf_src.is_file() {
        bail!("PDF file not found: {}", pdf_src.display());
    }
    let lib_dir = root.join("library");
    let blobs_dir = lib_dir.join("blobs");
    fs::create_dir_all(&blobs_dir)?;
    fs::create_dir_all(lib_dir.join("excerpts"))?;

    let stem = pdf_src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("source");
    let mut data = load_library(root);
    let slug = match explicit_id {
        Some(s) if is_valid_slug(s) => s.to_string(),
        Some(s) => slugify(s),
        None => {
            let base = slugify(stem);
            if data.index.sources.contains_key(&base) {
                unique_slug_in(&blobs_dir, &base, ".pdf")
            } else {
                base
            }
        }
    };

    let bytes = fs::read(pdf_src)?;
    let sha = sha256_bytes(&bytes);
    let pdf_rel = format!("blobs/{slug}.pdf");
    let dest = lib_dir.join(&pdf_rel);
    if dest.exists() || dest.symlink_metadata().is_ok() {
        let _ = fs::remove_file(&dest);
    }
    if use_symlink {
        #[cfg(unix)]
        std::os::unix::fs::symlink(pdf_src.canonicalize()?, &dest)?;
        #[cfg(not(unix))]
        fs::write(&dest, &bytes)?;
    } else {
        fs::write(&dest, &bytes)?;
    }

    let text_cache = try_extract_pdf_pages(&lib_dir, &slug, &dest).await;
    let provenance = if text_cache.is_some() {
        SourceProvenance::LocalPdf
    } else {
        // Either image-only scan OR pdftotext not installed; mark ScannedPdf so users transcribe
        // exact theorem excerpts and verify side-by-side against the PDF page.
        SourceProvenance::ScannedPdf
    };

    let entry = LibrarySource {
        citation: citation.unwrap_or(stem).to_string(),
        provenance,
        arxiv_id: None,
        doi: None,
        url: None,
        ref_note: if text_cache.is_some() {
            "Local PDF indexed by page; create verified excerpts for load-bearing theorems.".into()
        } else {
            "Scanned/unindexed PDF; transcribe specific theorems into excerpts and verify side-by-side.".into()
        },
        pdf_blob: Some(pdf_rel),
        tex_dir: None,
        text_cache,
        sha256: Some(sha),
    };

    data.index.sources.insert(slug.clone(), entry.clone());
    save_library_index(root, &data.index)?;
    Ok((slug, entry))
}

/// Download a direct HTTP/HTTPS PDF URL into `library/blobs/`, index pages via `pdftotext`,
/// and store its canonical URL so `autocrank source fetch` can re-hydrate it after `git clone`.
pub async fn add_url_pdf(
    root: &Path,
    url: &str,
    citation: Option<&str>,
    explicit_id: Option<&str>,
) -> Result<(String, LibrarySource)> {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        bail!("expected an http(s):// PDF URL, got `{trimmed}`");
    }
    let client = reqwest::Client::builder()
        .user_agent("autocrank/0.1 (math research workbench)")
        .timeout(std::time::Duration::from_secs(60))
        .build()?;
    let resp = client
        .get(trimmed)
        .send()
        .await
        .with_context(|| format!("failed to fetch `{trimmed}`"))?;
    let status = resp.status();
    if !status.is_success() {
        bail!("HTTP {status} fetching `{trimmed}`");
    }
    let bytes = resp.bytes().await?;
    if !bytes.starts_with(b"%PDF") {
        bail!("URL `{trimmed}` did not return a PDF payload (missing `%PDF` header)");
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
    let mut data = load_library(root);
    let slug = match explicit_id {
        Some(s) if is_valid_slug(s) => s.to_string(),
        Some(s) => slugify(s),
        None => {
            let base = slugify(stem);
            if data.index.sources.contains_key(&base) {
                unique_slug_in(&blobs_dir, &base, ".pdf")
            } else {
                base
            }
        }
    };

    let sha = sha256_bytes(&bytes);
    let pdf_rel = format!("blobs/{slug}.pdf");
    let dest = lib_dir.join(&pdf_rel);
    fs::write(&dest, &bytes)?;

    let text_cache = try_extract_pdf_pages(&lib_dir, &slug, &dest).await;
    let provenance = if text_cache.is_some() {
        SourceProvenance::LocalPdf
    } else {
        SourceProvenance::ScannedPdf
    };

    let entry = LibrarySource {
        citation: citation.unwrap_or(stem).to_string(),
        provenance,
        arxiv_id: None,
        doi: None,
        url: Some(trimmed.to_string()),
        ref_note: if text_cache.is_some() {
            "Direct PDF downloaded & indexed by page; visually verify dense math pages via `source render-page`.".into()
        } else {
            "Direct PDF downloaded (unindexed/scanned); transcribe excerpts visually via `source render-page`.".into()
        },
        pdf_blob: Some(pdf_rel),
        tex_dir: None,
        text_cache,
        sha256: Some(sha),
    };

    data.index.sources.insert(slug.clone(), entry.clone());
    save_library_index(root, &data.index)?;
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
) -> Result<(LibrarySource, bool)> {
    if !pdf_src.is_file() {
        bail!("PDF file not found: {}", pdf_src.display());
    }
    let mut data = load_library(root);
    let Some(existing) = data.index.sources.get(source_id).cloned() else {
        bail!("unknown library source `{source_id}` (check `autocrank source list`)");
    };

    let bytes = fs::read(pdf_src)?;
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
    let pdf_rel = format!("blobs/{source_id}.pdf");
    let dest = lib_dir.join(&pdf_rel);
    if dest.exists() || dest.symlink_metadata().is_ok() {
        let _ = fs::remove_file(&dest);
    }
    if use_symlink {
        #[cfg(unix)]
        std::os::unix::fs::symlink(pdf_src.canonicalize()?, &dest)?;
        #[cfg(not(unix))]
        fs::write(&dest, &bytes)?;
    } else {
        fs::write(&dest, &bytes)?;
    }

    let _text_cache = try_extract_pdf_pages(&lib_dir, source_id, &dest).await;
    // Preserve tracked `library/index.toml` verbatim on hash-matched hydration so running
    // `source fetch --from` or `source attach` on a machine with/without `pdftotext` never
    // dirties Git or downgrades shared provenance/Merkle hashes.
    let needs_index_update = !hash_matched
        || existing.sha256.is_none()
        || existing.pdf_blob.as_deref() != Some(pdf_rel.as_str());
    let mut updated = existing;
    if needs_index_update {
        updated.pdf_blob = Some(pdf_rel);
        if updated.sha256.is_none() || !hash_matched {
            updated.sha256 = Some(actual_sha);
        }
        if updated.provenance == SourceProvenance::ScannedPdf && _text_cache.is_some() {
            updated.provenance = SourceProvenance::LocalPdf;
        }
        if _text_cache.is_some() {
            updated.text_cache = _text_cache;
        }
        data.index
            .sources
            .insert(source_id.to_string(), updated.clone());
        save_library_index(root, &data.index)?;
    }
    Ok((updated, hash_matched))
}

/// Download missing git-ignored arXiv PDF/TeX blobs and local text cache without mutating `library/index.toml`.
pub async fn hydrate_arxiv_source(root: &Path, slug: &str, src: &LibrarySource) -> Result<()> {
    let Some(ref arxiv_id) = src.arxiv_id else {
        bail!("source `{slug}` has no arxiv_id");
    };
    let lib_dir = root.join("library");
    let blobs_dir = lib_dir.join("blobs");
    fs::create_dir_all(&blobs_dir)?;
    let client = reqwest::Client::builder()
        .user_agent("autocrank/0.1 (math research workbench)")
        .timeout(std::time::Duration::from_secs(60))
        .build()?;

    let pdf_rel = src
        .pdf_blob
        .clone()
        .unwrap_or_else(|| format!("blobs/{slug}.pdf"));
    let pdf_path = safe_join(&lib_dir, &pdf_rel)?;
    let mut has_pdf = pdf_path.is_file();
    if !has_pdf {
        let pdf_url = format!("https://arxiv.org/pdf/{arxiv_id}.pdf");
        if let Ok(resp) = client.get(&pdf_url).send().await
            && resp.status().is_success()
        {
            let bytes = resp.bytes().await?;
            if bytes.starts_with(b"%PDF") {
                if let Some(parent) = pdf_path.parent() {
                    fs::create_dir_all(parent)?;
                }
                fs::write(&pdf_path, &bytes)?;
                has_pdf = true;
            }
        }
    }

    let tex_rel = src
        .tex_dir
        .clone()
        .unwrap_or_else(|| format!("blobs/{slug}-src"));
    let tex_dir = safe_join(&lib_dir, &tex_rel)?;
    let mut has_tex = tex_dir.is_dir() && dir_has_tex_files(&tex_dir);
    if !has_tex && src.tex_dir.is_some() {
        let eprint_url = format!("https://arxiv.org/e-print/{arxiv_id}");
        if let Ok(resp) = client.get(&eprint_url).send().await
            && resp.status().is_success()
        {
            let bytes = resp.bytes().await?;
            if !bytes.starts_with(b"%PDF") && !bytes.is_empty() {
                let _ = fs::remove_dir_all(&tex_dir);
                fs::create_dir_all(&tex_dir)?;
                let archive = blobs_dir.join(format!("{slug}.eprint"));
                fs::write(&archive, &bytes)?;
                let tar_ok = Command::new("tar")
                    .arg("-xzf")
                    .arg(&archive)
                    .arg("-C")
                    .arg(&tex_dir)
                    .output()
                    .await
                    .is_ok_and(|o| o.status.success());
                if !tar_ok {
                    let gz_out = Command::new("gunzip")
                        .arg("-c")
                        .arg(&archive)
                        .output()
                        .await;
                    match gz_out {
                        Ok(o) if o.status.success() && !o.stdout.is_empty() => {
                            fs::write(tex_dir.join("main.tex"), &o.stdout)?;
                        }
                        _ => {
                            if bytes.windows(14).any(|w| w == b"\\documentclass")
                                || bytes.windows(6).any(|w| w == b"\\begin")
                            {
                                fs::write(tex_dir.join("main.tex"), &bytes)?;
                            }
                        }
                    }
                }
                let _ = fs::remove_file(&archive);
                has_tex = dir_has_tex_files(&tex_dir);
                if !has_tex {
                    let _ = fs::remove_dir_all(&tex_dir);
                }
            }
        }
    }

    if !has_pdf && !has_tex {
        bail!("failed to hydrate arXiv:{arxiv_id} for `{slug}` (offline or unavailable)");
    }
    if has_pdf && !has_tex {
        let _ = try_extract_pdf_pages(&lib_dir, slug, &pdf_path).await;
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
    let Some(ref url) = src.url else {
        bail!("source `{slug}` has no url");
    };
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        bail!("expected an http(s):// PDF URL for `{slug}`, got `{trimmed}`");
    }
    let client = reqwest::Client::builder()
        .user_agent("autocrank/0.1 (math research workbench)")
        .timeout(std::time::Duration::from_secs(60))
        .build()?;
    let resp = client
        .get(trimmed)
        .send()
        .await
        .with_context(|| format!("failed to fetch `{trimmed}`"))?;
    let status = resp.status();
    if !status.is_success() {
        bail!("HTTP {status} fetching `{trimmed}`");
    }
    let bytes = resp.bytes().await?;
    if !bytes.starts_with(b"%PDF") {
        bail!("URL `{trimmed}` did not return a PDF payload (missing `%PDF` header)");
    }

    let lib_dir = root.join("library");
    let pdf_rel = src
        .pdf_blob
        .clone()
        .unwrap_or_else(|| format!("blobs/{slug}.pdf"));
    let dest = safe_join(&lib_dir, &pdf_rel)?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&dest, &bytes)?;
    let _ = try_extract_pdf_pages(&lib_dir, slug, &dest).await;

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
        let missing = src
            .pdf_blob
            .as_ref()
            .is_none_or(|rel| !root.join("library").join(rel).is_file());
        if !missing {
            continue;
        }
        if let Some(ref want_sha) = src.sha256
            && let Some(found_path) = by_sha.get(want_sha)
        {
            attach_local_pdf(root, slug, found_path, use_symlink, false).await?;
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
    if last.saturating_sub(first) > 40 {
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
    let pdf_rel = src.pdf_blob.as_deref().ok_or_else(|| {
        anyhow!("source `{source_id}` has no cached PDF blob (run `autocrank source fetch`)")
    })?;
    let pdf_path = safe_join(&root.join("library"), pdf_rel)?;
    if !pdf_path.is_file() {
        bail!(
            "PDF blob missing at {} (run `autocrank source fetch`)",
            pdf_path.display()
        );
    }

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
        let ch = s[i..].chars().next().unwrap();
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

fn collect_tex_files(dir: &Path, depth: usize, out: &mut Vec<String>) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(|e| e.ok()) {
        let p = entry.path();
        if p.is_dir() {
            collect_tex_files(&p, depth + 1, out);
        } else if p
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("tex"))
            && let Ok(raw) = fs::read_to_string(&p)
        {
            out.push(strip_tex_comments(&raw));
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
                    if disp_low.contains("conjecture") {
                        conjectures.insert(env_clean);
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
    let Ok(tex_dir) = safe_join(&root.join("library"), tex_rel) else {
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
        initial_status,
        body,
        &[],
        &[],
    )
}

#[allow(clippy::too_many_arguments)]
pub fn create_excerpt_with_meta(
    root: &Path,
    source_id: &str,
    title: &str,
    pages: Option<&str>,
    page_start: Option<u32>,
    initial_status: ExcerptStatus,
    body: Option<&str>,
    context: &[String],
    conventions: &[String],
) -> Result<(String, PathBuf)> {
    if !is_valid_slug(source_id) {
        bail!("invalid source id `{source_id}`");
    }
    let lib = load_library(root);
    if !lib.index.sources.contains_key(source_id) {
        bail!("unknown library source `{source_id}` (add it first via `autocrank source add`)");
    }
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
        None => (
            "Transcribe the exact theorem statement and hypotheses here, then verify side-by-side against the PDF page.\n".to_string(),
            false,
        ),
    };
    let final_status = if auto_verified {
        ExcerptStatus::Verified
    } else {
        initial_status
    };
    let fm = ExcerptFrontmatter {
        title: title.to_string(),
        pages: pages.map(|s| s.to_string()),
        page_start,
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

/// Set or clear the human-gated `suspect` flag on a library `SRC` excerpt.
/// Does not alter `merkle_hash`, so flagging or clearing doubt never stales downstream receipts.
pub fn set_excerpt_suspect(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    suspect: bool,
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
    fm.suspect = suspect;
    let updated = format!("+++\n{}+++\n{}", toml::to_string_pretty(&fm)?, body);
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
    fs::write(&p, updated)?;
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
    } else {
        remove_excerpt_verify_receipt(root, source_id, excerpt_slug);
    }
    if let Some(pre) = pre_eval
        && let Ok(ws_after) = crate::workspace::Workspace::load(root)
    {
        let post = crate::merkle::evaluate_workspace(&ws_after);
        let _ = crate::merkle::restamp_legacy_receipts(&ws_after, &pre, &post);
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

    // Tier 2: Unpacked arXiv `.tex` sources
    for (src_id, src) in &lib.index.sources {
        if source_filter.is_some_and(|sf| sf != src_id) {
            continue;
        }
        if let Some(ref td) = src.tex_dir
            && let Ok(dir_path) = safe_join(&lib_dir, td)
        {
            search_tex_dir(&dir_path, src_id, &q, max_hits, 0, &mut report);
        }
    }

    // Tier 3: Born-digital PDF page caches (supports both recorded `text_cache` and hydrated local cache)
    for (src_id, src) in &lib.index.sources {
        if source_filter.is_some_and(|sf| sf != src_id) {
            continue;
        }
        let default_tc = format!("cache/{src_id}.pages.txt");
        let tc = src.text_cache.as_deref().unwrap_or(&default_tc);
        if let Ok(p) = safe_join(&lib_dir, tc)
            && let Ok(content) = fs::read_to_string(&p)
        {
            let mut cur_page = "1".to_string();
            for line in content.lines() {
                if let Some(rest) = line.strip_prefix("=== PAGE ") {
                    cur_page = rest.trim_end_matches(" ===").trim().to_string();
                    continue;
                }
                if contains_ignore_case(line, &q) {
                    let page_snap = cur_page.clone();
                    record_hit(
                        &mut report,
                        &|| SearchHit {
                            tier: "pdf-cache",
                            source_id: src_id.clone(),
                            location: format!("page {page_snap}"),
                            snippet: line.trim().chars().take(180).collect(),
                            excerpt_slug: None,
                        },
                        src_id,
                    );
                }
            }
        }
    }

    report
}

const DEFAULT_MATLAS_URL: &str = "https://leansearch.net/thm/search";
const MATLAS_TASK: &str = "Given a math statement, retrieve useful references, such as theorems, lemmas, and definitions, that are useful for solving the given problem.";

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq, Eq)]
pub struct TheoremSearchHit {
    #[serde(default)]
    pub arxiv_id: String,
    #[serde(default)]
    pub theorem_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub theorem: String,
}

pub fn parse_matlas_response(body: &str) -> Result<Vec<TheoremSearchHit>> {
    let items: Vec<serde_json::Value> =
        serde_json::from_str(body).context("theorem search endpoint did not return a JSON list")?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let get_s = |k: &str| {
            obj.get(k)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .trim()
                .to_string()
        };
        let theorem = get_s("theorem");
        let arxiv_id = get_s("arxiv_id");
        if theorem.is_empty() && arxiv_id.is_empty() {
            continue;
        }
        out.push(TheoremSearchHit {
            arxiv_id,
            theorem_id: get_s("theorem_id"),
            title: get_s("title"),
            theorem,
        });
    }
    Ok(out)
}

/// Free, zero-auth semantic search over verbatim arXiv theorem/lemma/definition statements
/// via `leansearch.net/thm/search` (overrideable with `AUTOCRANK_MATLAS_URL`).
pub async fn find_arxiv_theorems(query: &str, limit: usize) -> Result<Vec<TheoremSearchHit>> {
    let q = query.trim();
    if q.is_empty() {
        bail!("theorem search query cannot be empty");
    }
    let url = std::env::var("AUTOCRANK_MATLAS_URL")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_MATLAS_URL.to_string());
    let num_results = limit.clamp(1, 20);
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(25))
        .user_agent("autocrank/0.1 (+https://github.com/ptem/autocrank)")
        .build()?;
    let payload = serde_json::json!({
        "query": q,
        "task": MATLAS_TASK,
        "num_results": num_results,
    });
    let resp = client
        .post(&url)
        .header("Accept", "application/json")
        .json(&payload)
        .send()
        .await
        .with_context(|| format!("failed to contact theorem search endpoint `{url}`"))?;
    let status = resp.status();
    let body = resp.text().await?;
    if !status.is_success() {
        bail!(
            "theorem search endpoint returned HTTP {}: {}",
            status.as_u16(),
            body.chars().take(240).collect::<String>()
        );
    }
    parse_matlas_response(&body)
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct ArxivPreview {
    pub arxiv_id: String,
    pub title: String,
    pub authors: Vec<String>,
    pub published: String,
    pub summary: String,
}

pub fn parse_arxiv_preview_xml(atom_xml: &str, arxiv_id: &str) -> ArxivPreview {
    let entry = atom_xml
        .find("<entry>")
        .map_or(atom_xml, |i| &atom_xml[i..]);
    let title = extract_xml_tag(entry, "title").unwrap_or_else(|| format!("arXiv:{arxiv_id}"));
    let published = extract_xml_tag(entry, "published")
        .map(|d| d.chars().take(10).collect::<String>())
        .unwrap_or_default();
    let summary = extract_xml_tag(entry, "summary").unwrap_or_default();
    let mut authors = Vec::new();
    let mut cursor = entry;
    while let Some(a_idx) = cursor.find("<author>") {
        let rest = &cursor[a_idx + 8..];
        if let Some(a_end) = rest.find("</author>") {
            if let Some(name) = extract_xml_tag(&rest[..a_end], "name") {
                authors.push(name);
            }
            cursor = &rest[a_end + 9..];
        } else {
            break;
        }
    }
    ArxivPreview {
        arxiv_id: arxiv_id.to_string(),
        title,
        authors,
        published,
        summary,
    }
}

/// Fetch read-only arXiv metadata & abstract for previewing before importing into `library/`.
pub async fn fetch_arxiv_preview(arxiv_id: &str) -> Result<ArxivPreview> {
    let aid =
        normalize_arxiv_id(arxiv_id).ok_or_else(|| anyhow!("invalid arXiv ID `{arxiv_id}`"))?;
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .user_agent("autocrank/0.1 (+https://github.com/ptem/autocrank)")
        .build()?;
    let url = format!("https://export.arxiv.org/api/query?id_list={aid}");
    let resp = client
        .get(&url)
        .send()
        .await
        .with_context(|| format!("failed to fetch arXiv metadata for `{aid}`"))?;
    if !resp.status().is_success() {
        bail!("arXiv API returned HTTP {}", resp.status().as_u16());
    }
    let xml = resp.text().await?;
    Ok(parse_arxiv_preview_xml(&xml, &aid))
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
    let mut paths: Vec<PathBuf> = entries.filter_map(|x| x.ok().map(|e| e.path())).collect();
    paths.sort();
    for p in paths {
        if p.is_dir() {
            search_tex_dir(&p, src_id, q_lower, max_hits, depth + 1, report);
        } else if p.extension().and_then(|s| s.to_str()) == Some("tex") {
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
    fn parses_matlas_theorem_search_json() {
        let raw = r#"[
            {"arxiv_id": "1910.07247", "theorem_id": "Theorem 1", "title": "Harmonic Clustering", "theorem": "Then $2h(G) \\ge \\lambda_1$."},
            {"arxiv_id": "", "theorem": ""}
        ]"#;
        let hits = parse_matlas_response(raw).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].arxiv_id, "1910.07247");
        assert_eq!(hits[0].theorem_id, "Theorem 1");
        assert!(hits[0].theorem.contains("\\lambda_1"));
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
                arxiv_id: Some("1709.06187".into()),
                doi: None,
                url: None,
                ref_note: String::new(),
                pdf_blob: None,
                tex_dir: Some("blobs/arxiv-test-src".into()),
                text_cache: None,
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
}
