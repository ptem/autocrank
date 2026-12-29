use super::scan::{
    PdfTextProbe, dir_has_tex_files, scan_source_artifacts,
    scan_source_artifacts_sync_preserving_pdf, try_extract_pdf_pages,
};
use super::{
    MAX_BIBTEX_FETCH_BYTES, MAX_TRANSCRIPT_BYTES, has_pdf_magic, is_kerodon_source, is_kerodon_url,
    is_mathlib_docs_url, is_mathlib_source, is_stacks_source, is_stacks_url, load_library,
    load_library_index_strict, mutate_library_index, next_unique_pdf_source_slug,
    non_pdf_guidance_error, parse_grouped_ref_target, safe_join_strict_child,
};
use crate::fsutil::{
    atomic_write_bytes, canonicalize_text, is_valid_slug, sha256_bytes, slugify, unique_slug_in,
};
use crate::identifiers::{normalize_arxiv_base_id, normalize_arxiv_id, normalize_doi};
use crate::model::*;
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use std::path::{Path, PathBuf};
use std::{collections::BTreeMap, fs};

/// Shared source-target classification for both CLI (`allow_local_paths = true`) and Web
/// (`allow_local_paths = false`, never stating server-local filesystem paths).
#[derive(Debug, Clone)]
pub enum SourceTarget {
    Empty,
    LocalPath(PathBuf),
    InlineBibtex(String),
    Arxiv {
        id: String,
        base_id: String,
        doi: Option<String>,
    },
    GroupedRef {
        spec: GroupedRefTarget,
        label: &'static str,
        locator: String,
    },
    Doi(String),
    UrlPdf(String),
    Unknown,
}

pub fn classify_source_target(raw: &str, allow_local_paths: bool) -> SourceTarget {
    if allow_local_paths {
        let local_path = PathBuf::from(raw);
        if local_path.exists() {
            return SourceTarget::LocalPath(local_path);
        }
    }
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return SourceTarget::Empty;
    }
    if !allow_local_paths && crate::bibtex::looks_like_bibtex(trimmed) {
        return SourceTarget::InlineBibtex(trimmed.to_string());
    }
    if let Some(id) = normalize_arxiv_id(trimmed) {
        let base_id = normalize_arxiv_base_id(&id).unwrap_or_else(|| id.clone());
        let doi = normalize_doi(trimmed);
        return SourceTarget::Arxiv { id, base_id, doi };
    }
    if let Some((spec, label, locator)) = parse_grouped_ref_target(trimmed) {
        return SourceTarget::GroupedRef {
            spec,
            label,
            locator,
        };
    }
    if let Some(doi) = normalize_doi(trimmed) {
        return SourceTarget::Doi(doi);
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        return SourceTarget::UrlPdf(trimmed.to_string());
    }
    SourceTarget::Unknown
}

pub(super) async fn download_arxiv_pdf_if_available(
    client: &reqwest::Client,
    arxiv_id: &str,
    pdf_path: &Path,
) -> Result<Option<String>> {
    let pdf_url = format!("https://arxiv.org/pdf/{arxiv_id}.pdf");
    if let Ok(resp) = client.get(&pdf_url).send().await
        && resp.status().is_success()
    {
        let bytes = read_bounded_bytes(resp, MAX_PDF_FETCH_BYTES, "arXiv PDF").await?;
        if bytes.starts_with(b"%PDF") {
            let sha = sha256_bytes(&bytes);
            atomic_write_bytes(pdf_path, &bytes)?;
            return Ok(Some(sha));
        }
    }
    Ok(None)
}

pub(super) async fn download_arxiv_eprint_if_available(
    client: &reqwest::Client,
    arxiv_id: &str,
    tex_dir: &Path,
) -> Result<bool> {
    let eprint_url = format!("https://arxiv.org/e-print/{arxiv_id}");
    if let Ok(resp) = client.get(&eprint_url).send().await
        && resp.status().is_success()
    {
        let bytes = read_bounded_bytes(resp, MAX_EPRINT_FETCH_BYTES, "arXiv e-print").await?;
        return unpack_arxiv_eprint_safe(&bytes, tex_dir).await;
    }
    Ok(false)
}

pub(super) async fn sync_pdf_text_cache(
    lib_dir: &Path,
    slug: &str,
    pdf_path: &Path,
    is_scanned: bool,
) -> Option<String> {
    if is_scanned {
        remove_local_text_cache(lib_dir, slug);
        None
    } else {
        match try_extract_pdf_pages(lib_dir, slug, pdf_path).await {
            PdfTextProbe::Extracted(rel) => Some(rel),
            PdfTextProbe::SparseOrScan => None,
            PdfTextProbe::ToolMissing(msg) => {
                eprintln!(
                    "warning: pdftotext not found ({msg}); PDF text index skipped for `{slug}` (install poppler-utils or enter nix develop)"
                );
                None
            }
            PdfTextProbe::SandboxError(msg) => {
                eprintln!(
                    "warning: pdftotext sandbox failed ({msg}); PDF text index skipped for `{slug}`"
                );
                None
            }
        }
    }
}

const MAX_ARXIV_XML_BYTES: u64 = 2 * 1024 * 1024;
pub(super) const MAX_PDF_FETCH_BYTES: u64 = 150 * 1024 * 1024;
pub(super) const MAX_EPRINT_FETCH_BYTES: u64 = 100 * 1024 * 1024;
const MAX_EPRINT_UNCOMPRESSED_BYTES: u64 = 100 * 1024 * 1024;
const MAX_EPRINT_FILES: usize = 2_000;

pub(crate) use crate::fetch::read_bounded_bytes;
pub(super) use crate::fetch::{
    HttpFetchPolicy as LibraryHttpPolicy, build_safe_http_client as build_safe_library_http_client,
    is_safe_public_https_url,
};

#[cfg(test)]
use crate::fetch::is_safe_public_ip;

pub(super) fn remove_local_text_cache(lib_dir: &Path, slug: &str) {
    if !is_valid_slug(slug) {
        return;
    }
    if fs::symlink_metadata(lib_dir).is_ok_and(|m| m.file_type().is_symlink()) {
        return;
    }
    if let Ok(p) = crate::fsutil::safe_join_strict_child_anchored(
        lib_dir,
        "cache",
        &format!("{slug}.pages.txt"),
    ) && !fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink())
    {
        let _ = fs::remove_file(p);
    }
}

/// Decompress gzip bytes using `gunzip -c` with a strict output byte cap and timeout
/// (blocking decompression bombs before touching disk). Returns `Ok(None)` if input is not gzip.
pub(crate) async fn bounded_gunzip(raw_bytes: &[u8], max_bytes: u64) -> Result<Option<Vec<u8>>> {
    bounded_gunzip_in_ws(raw_bytes, max_bytes, None).await
}

pub(crate) async fn bounded_gunzip_in_ws(
    raw_bytes: &[u8],
    max_bytes: u64,
    ws_root: Option<&Path>,
) -> Result<Option<Vec<u8>>> {
    if raw_bytes.len() < 2 || raw_bytes[0] != 0x1f || raw_bytes[1] != 0x8b {
        return Ok(None);
    }
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if crate::fsutil::find_executable("gunzip").is_none() {
        bail!("missing required `gunzip` executable on PATH");
    }
    let sb_cfg = crate::sandbox::load_effective_sandbox_config(ws_root);
    let sb_spec = crate::sandbox::SandboxSpec {
        surface: crate::sandbox::SandboxSurface::PdfParsers,
        network: crate::sandbox::NetworkPolicy::Deny,
        chdir: PathBuf::from("/"),
        ws_root_canon: None,
        ro_paths: Vec::new(),
        rw_paths: Vec::new(),
        ro_file_mounts: Vec::new(),
        mask_paths: Vec::new(),
        work_tmpfs: None,
        env_profile: crate::sandbox::RunnerEnvProfile::PdfParser,
        env_root: None,
    };
    let mut prepared = crate::sandbox::prepare_sandboxed_command(
        &sb_spec,
        &sb_cfg,
        crate::sandbox::SandboxOverride::Default,
        "gunzip",
        &["-c".to_string()],
    )?;
    for notice in &prepared.notices {
        eprintln!("[autocrank] {notice}");
    }
    crate::subprocess::configure_process_group(&mut prepared.command);
    prepared
        .command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = crate::subprocess::spawn_tokio_command(&mut prepared.command)
        .await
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
        let writer = tokio::spawn(async move {
            let _ = stdin.write_all(&input).await;
            let _ = stdin.shutdown().await;
        });
        let mut out = Vec::new();
        let mut limited = stdout.take(max_bytes.saturating_add(1));
        let read_res = limited.read_to_end(&mut out).await;
        drop(limited);
        if read_res.is_ok() && (out.len() as u64) > max_bytes {
            writer.abort();
            if let Some(pid) = child.id() {
                crate::subprocess::kill_process_group_id(pid);
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            bail!("gzip payload exceeded {max_bytes} byte limit");
        }
        let _ = writer.await;
        read_res?;
        let status = child.wait().await?;
        if !status.success() {
            return Ok(None);
        }
        Ok(Some(out))
    };
    tokio::time::timeout(std::time::Duration::from_secs(30), work)
        .await
        .map_err(|_| anyhow!("gunzip timed out while unpacking gzip archive"))?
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

pub(super) fn parse_pax_path(payload: &[u8]) -> Option<String> {
    let mut pos = 0usize;
    while pos < payload.len() {
        let sp = payload[pos..].iter().position(|&b| b == b' ')?;
        let len_str = std::str::from_utf8(payload.get(pos..pos + sp)?).ok()?;
        let rec_len: usize = len_str.parse().ok()?;
        let next_pos = pos.checked_add(rec_len)?;
        let start = pos.checked_add(sp)?.checked_add(1)?;
        if rec_len <= sp + 1 || next_pos > payload.len() || start > next_pos {
            break;
        }
        let rec = payload.get(start..next_pos)?;
        let rec = rec.strip_suffix(b"\n").unwrap_or(rec);
        if let Some(val) = rec.strip_prefix(b"path=") {
            return Some(String::from_utf8_lossy(val).to_string());
        }
        pos = next_pos;
    }
    None
}

pub(crate) struct TarEntry<'a> {
    pub name: String,
    pub typeflag: u8,
    pub payload: &'a [u8],
}

/// Iterate POSIX/ustar/GNU/PAX tar entries in memory, verifying every header checksum and
/// resolving GNU LongName (`L`) and PAX (`x`, priority) extended paths.
pub(crate) fn visit_tar_entries<'a>(
    tar_bytes: &'a [u8],
    archive_label: &str,
    mut on_entry: impl FnMut(TarEntry<'a>) -> Result<std::ops::ControlFlow<()>>,
) -> Result<()> {
    let mut offset = 0usize;
    let mut next_long_name: Option<String> = None;
    let mut next_pax_path: Option<String> = None;

    while offset + 512 <= tar_bytes.len() {
        let hdr: &[u8; 512] = tar_bytes[offset..offset + 512]
            .try_into()
            .map_err(|_| anyhow!("invalid tar header slice"))?;
        offset += 512;
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        if !verify_tar_header_checksum(hdr) {
            bail!("corrupt tar header checksum in {archive_label}");
        }
        let size = parse_tar_octal(&hdr[124..136])
            .ok_or_else(|| anyhow!("invalid tar entry size in {archive_label}"))?;
        let size_usize = usize::try_from(size)
            .map_err(|_| anyhow!("tar entry size overflows platform usize"))?;
        if offset.saturating_add(size_usize) > tar_bytes.len() {
            bail!("truncated tar entry in {archive_label}");
        }
        let payload = &tar_bytes[offset..offset + size_usize];
        let padded = size_usize.div_ceil(512).saturating_mul(512);
        offset = offset.saturating_add(padded).min(tar_bytes.len());

        let typeflag = hdr[156];
        if typeflag == b'L' {
            next_long_name = Some(parse_tar_cstr(payload));
            continue;
        }
        if typeflag == b'x' {
            if let Some(p) = parse_pax_path(payload) {
                next_pax_path = Some(p);
            }
            continue;
        }
        if typeflag == b'g' || typeflag == b'K' {
            continue;
        }

        let name = if let Some(p) = next_pax_path.take() {
            next_long_name = None;
            p
        } else if let Some(l) = next_long_name.take() {
            l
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

        if on_entry(TarEntry {
            name,
            typeflag,
            payload,
        })?
        .is_break()
        {
            break;
        }
    }
    Ok(())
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
    let mut file_count = 0usize;
    let mut total_written = 0u64;

    visit_tar_entries(tar_bytes, "arXiv e-print", |entry| {
        // Only extract regular files (0 / NUL) and directories (5); skip symlinks (2),
        // hardlinks (1), devices (3/4), FIFOs (6), and unknown types safely.
        if !matches!(entry.typeflag, b'0' | 0 | b'5') {
            return Ok(std::ops::ControlFlow::Continue(()));
        }

        let clean = entry
            .name
            .trim()
            .trim_start_matches("./")
            .trim_end_matches('/');
        if clean.is_empty() || clean == "." {
            return Ok(std::ops::ControlFlow::Continue(()));
        }
        if clean.contains('\0') || clean.contains('\\') {
            bail!("invalid path `{clean}` in arXiv tarball");
        }
        let dest = safe_join_strict_child(&tex_c, clean)
            .with_context(|| format!("rejected unsafe tar entry path `{}`", entry.name))?;

        file_count += 1;
        if file_count > MAX_EPRINT_FILES {
            bail!("arXiv tarball exceeds {MAX_EPRINT_FILES} entry limit");
        }
        if entry.typeflag == b'5' {
            fs::create_dir_all(&dest)?;
            return Ok(std::ops::ControlFlow::Continue(()));
        }
        total_written = total_written.saturating_add(entry.payload.len() as u64);
        if total_written > MAX_EPRINT_UNCOMPRESSED_BYTES {
            bail!("arXiv tarball exceeds {MAX_EPRINT_UNCOMPRESSED_BYTES} uncompressed byte cap");
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, entry.payload)?;
        Ok(std::ops::ControlFlow::Continue(()))
    })?;
    Ok(true)
}

/// Safely unpack an arXiv e-print payload (`.tar.gz`, `.tar`, single `.tex.gz`, or plain `.tex`)
/// into `tex_dir` without ever invoking `tar -xzf` or allowing symlinks, hardlinks, traversal,
/// or decompression bombs.
pub(super) async fn unpack_arxiv_eprint_safe(raw_bytes: &[u8], tex_dir: &Path) -> Result<bool> {
    if raw_bytes.is_empty() || raw_bytes.starts_with(b"%PDF") {
        return Ok(false);
    }
    if let Ok(md) = fs::symlink_metadata(tex_dir) {
        if md.file_type().is_symlink() {
            bail!(
                "refusing to unpack arXiv e-print into symlinked path {}",
                tex_dir.display()
            );
        }
        if md.is_dir() {
            fs::remove_dir_all(tex_dir)?;
        } else {
            fs::remove_file(tex_dir)?;
        }
    }
    fs::create_dir_all(tex_dir)?;

    let ws_root_guess = tex_dir
        .parent()
        .and_then(|p| p.parent())
        .and_then(|p| p.parent())
        .filter(|ws| ws.join("project.toml").is_file());
    let maybe_gunzipped =
        bounded_gunzip_in_ws(raw_bytes, MAX_EPRINT_UNCOMPRESSED_BYTES, ws_root_guess).await?;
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

use super::scan_core::decode_xml_entities;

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

pub(super) fn extract_arxiv_citation(atom_xml: &str, arxiv_id: &str) -> String {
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
        3..=8 => {
            let (head, last) = authors.split_at(authors.len() - 1);
            format!("{}, and {}, ", head.join(", "), last[0])
        }
        _ => format!("{}, et al., ", authors[..8].join(", ")),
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
    let lib_dir = crate::fsutil::verify_anchored_dir_chain(root, "library")?;
    let blobs_dir = crate::fsutil::verify_anchored_dir_chain(root, "library/blobs")?;
    let excerpts_dir = crate::fsutil::verify_anchored_dir_chain(root, "library/excerpts")?;
    fs::create_dir_all(&blobs_dir)?;
    fs::create_dir_all(&excerpts_dir)?;

    let index = load_library_index_strict(root)?;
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
    if let Some(base_id) = normalize_arxiv_base_id(arxiv_id) {
        for (existing_slug, existing_src) in &index.sources {
            let existing_base = existing_src
                .arxiv_id
                .as_deref()
                .and_then(normalize_arxiv_base_id);
            if existing_base.as_deref() == Some(base_id.as_str()) {
                bail!(
                    "arXiv source `{arxiv_id}` (base `{base_id}`) is already registered as `{existing_slug}`; use `autocrank source fetch {existing_slug}` or `autocrank source edit {existing_slug}`"
                );
            }
        }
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
    let pdf_path = crate::fsutil::safe_join_strict_child_anchored(
        root,
        "library/blobs",
        &format!("{slug}.pdf"),
    )?;
    let sha256 = download_arxiv_pdf_if_available(&client, arxiv_id, &pdf_path).await?;
    let has_pdf = sha256.is_some();

    // 3. Raw TeX e-print download & safe unpack
    let tex_rel = format!("blobs/{slug}-src");
    let tex_dir = crate::fsutil::safe_join_strict_child_anchored(
        root,
        "library/blobs",
        &format!("{slug}-src"),
    )?;
    let has_tex = download_arxiv_eprint_if_available(&client, arxiv_id, &tex_dir).await?;

    if !metadata_ok && !has_pdf && !has_tex {
        bail!(
            "failed to reach arXiv for `{arxiv_id}` (offline or rate-limited){}",
            crate::fetch::proxy_hint_suffix()
        );
    }

    // Extract page text cache if born-digital PDF and no TeX
    let text_cache = if has_pdf && !has_tex {
        sync_pdf_text_cache(&lib_dir, &slug, &pdf_path, false).await
    } else {
        None
    };

    let provenance = if has_tex {
        SourceProvenance::OpenedTex
    } else if has_pdf {
        SourceProvenance::LocalPdf
    } else {
        SourceProvenance::AbstractOnly
    };

    let mut entry = LibrarySource {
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
        text_index_pending: false,
        skip_text_index: false,
        transcript: None,
        sha256,
        scan_flags: Vec::new(),
        standing_assumptions: None,
        defaults: BTreeMap::new(),
    };
    entry.scan_flags = scan_source_artifacts(root, &slug, &entry, None).await;

    mutate_library_index(root, |idx| {
        if idx.sources.contains_key(&slug) {
            bail!(
                "source `{slug}` already exists; use `autocrank source edit {slug}` to update metadata or choose another `--id`"
            );
        }
        idx.sources.insert(slug.clone(), entry.clone());
        Ok(())
    })?;
    Ok((slug, entry))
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

fn resolve_pdf_source_slug(
    index: &LibraryIndex,
    blobs_dir: &Path,
    stem: &str,
    explicit_id: Option<&str>,
) -> Result<String> {
    match explicit_id.map(str::trim).filter(|s| !s.is_empty()) {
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
            Ok(cand)
        }
        None => {
            let base = slugify(stem);
            Ok(next_unique_pdf_source_slug(
                &index.sources,
                blobs_dir,
                &base,
            ))
        }
    }
}

fn attach_transcript_and_reload(
    root: &Path,
    slug: &str,
    transcript: Option<&Path>,
    mut entry: LibrarySource,
) -> Result<LibrarySource> {
    if let Some(tr_path) = transcript {
        let _ = attach_transcript(root, slug, tr_path)?;
        if let Some(refreshed) = load_library_index_strict(root)?.sources.get(slug).cloned() {
            entry = refreshed;
        }
    }
    Ok(entry)
}

struct PdfSourceRegistration<'a> {
    slug: &'a str,
    stem: &'a str,
    bytes: &'a [u8],
    pdf_url: Option<&'a str>,
    symlink_src: Option<&'a Path>,
    opts: &'a PdfAddOptions<'a>,
}

async fn register_pdf_source(
    root: &Path,
    index: &LibraryIndex,
    reg: PdfSourceRegistration<'_>,
) -> Result<LibrarySource> {
    if !is_valid_slug(reg.slug) {
        bail!("invalid source slug `{}`", reg.slug);
    }
    let lib_dir = crate::fsutil::verify_anchored_dir_chain(root, "library")?;
    let blobs_c = crate::fsutil::verify_anchored_dir_chain(root, "library/blobs")?;
    fs::create_dir_all(&blobs_c)?;
    let sha = sha256_bytes(reg.bytes);
    if let Some((existing_slug, _)) = index
        .sources
        .iter()
        .find(|(_, src)| src.sha256.as_deref() == Some(sha.as_str()))
    {
        bail!(
            "PDF with identical SHA-256 is already registered as `{existing_slug}`; use `autocrank source edit {existing_slug}` or `autocrank source fetch {existing_slug}`"
        );
    }

    let pdf_rel = format!("blobs/{}.pdf", reg.slug);
    let dest = blobs_c.join(format!("{}.pdf", reg.slug));
    if let Some(pdf_src) = reg.symlink_src {
        if dest.symlink_metadata().is_ok() {
            fs::remove_file(&dest)?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(pdf_src.canonicalize()?, &dest)?;
        #[cfg(not(unix))]
        atomic_write_bytes(&dest, reg.bytes)?;
    } else {
        atomic_write_bytes(&dest, reg.bytes)?;
    }

    let opts = reg.opts;
    let (text_cache, tool_missing) = if opts.scanned {
        remove_local_text_cache(&lib_dir, reg.slug);
        (None, false)
    } else {
        match try_extract_pdf_pages(&lib_dir, reg.slug, &dest).await {
            PdfTextProbe::Extracted(rel) => (Some(rel), false),
            PdfTextProbe::SparseOrScan => {
                remove_local_text_cache(&lib_dir, reg.slug);
                (None, false)
            }
            PdfTextProbe::ToolMissing(msg) => {
                remove_local_text_cache(&lib_dir, reg.slug);
                eprintln!(
                    "warning: pdftotext not found ({msg}); stored `{}` without PDF text index (install poppler-utils and run `autocrank source fetch --rescan` to index locally, or pass `--scanned` for scans)",
                    reg.slug
                );
                (None, true)
            }
            PdfTextProbe::SandboxError(msg) => {
                let _ = fs::remove_file(&dest);
                bail!(
                    "cannot run pdftotext inside sandbox for `{}` ({msg}); check `[sandbox]` configuration or pass `--scanned` if this PDF is a scan",
                    reg.slug
                );
            }
        }
    };
    let provenance = if opts.unrefereed {
        SourceProvenance::UnrefereedPreprint
    } else if opts.scanned || text_cache.is_none() {
        SourceProvenance::ScannedPdf
    } else {
        SourceProvenance::LocalPdf
    };
    let default_note = if reg.pdf_url.is_some() {
        if opts.scanned {
            "Direct PDF downloaded (`--scanned`); inspect visually via `source render-page` or attach a transcript."
        } else if text_cache.is_some() {
            "Direct PDF downloaded & indexed by page; visually verify dense math pages via `source render-page`."
        } else if tool_missing {
            "Direct PDF downloaded without pdftotext; install poppler-utils and run `source fetch --rescan` to index locally, or transcribe excerpts visually via `source render-page`."
        } else {
            "Direct PDF downloaded (unindexed/scanned); transcribe excerpts visually via `source render-page`."
        }
    } else if opts.scanned {
        "Scanned/handwritten PDF (`--scanned`); inspect visually via `source render-page` or attach a transcript."
    } else if text_cache.is_some() {
        "Local PDF indexed by page; create verified excerpts for load-bearing theorems."
    } else if tool_missing {
        "Local PDF stored without pdftotext; install poppler-utils and run `source fetch --rescan` to index locally, or transcribe excerpts visually via `source render-page`."
    } else {
        "Scanned/unindexed PDF; transcribe specific theorems into excerpts and verify side-by-side."
    };

    let clean_url = opts
        .url
        .map(str::trim)
        .filter(|u| crate::model::is_safe_http_url(u))
        .map(str::to_string);
    let mut entry = LibrarySource {
        citation: opts.citation.unwrap_or(reg.stem).to_string(),
        provenance,
        kind: Some(opts.kind.unwrap_or(SourceKind::Pdf)),
        arxiv_id: None,
        doi: opts.doi.and_then(normalize_doi),
        url: clean_url,
        pdf_url: reg.pdf_url.map(str::to_string),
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
            .unwrap_or_else(|| default_note.to_string()),
        pdf_blob: Some(pdf_rel),
        tex_dir: None,
        text_cache,
        text_index_pending: tool_missing && !opts.scanned,
        skip_text_index: opts.scanned && provenance != SourceProvenance::ScannedPdf,
        transcript: None,
        sha256: Some(sha),
        scan_flags: Vec::new(),
        standing_assumptions: None,
        defaults: BTreeMap::new(),
    };
    entry.scan_flags = scan_source_artifacts(root, reg.slug, &entry, Some(reg.bytes)).await;

    let sha_check = entry.sha256.clone();
    if let Err(e) = mutate_library_index(root, |idx| {
        if idx.sources.contains_key(reg.slug) {
            bail!(
                "source `{}` already exists; use `autocrank source edit {}` to update metadata or choose another `--id`",
                reg.slug,
                reg.slug
            );
        }
        if let Some(ref s) = sha_check
            && let Some((existing_slug, _)) = idx
                .sources
                .iter()
                .find(|(_, src)| src.sha256.as_deref() == Some(s.as_str()))
        {
            bail!(
                "PDF with identical SHA-256 is already registered as `{existing_slug}`; use `autocrank source edit {existing_slug}` or `autocrank source fetch {existing_slug}`"
            );
        }
        idx.sources.insert(reg.slug.to_string(), entry.clone());
        Ok(())
    }) {
        let _ = fs::remove_file(&dest);
        remove_local_text_cache(&lib_dir, reg.slug);
        return Err(e);
    }
    attach_transcript_and_reload(root, reg.slug, opts.transcript, entry)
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
    let blobs_dir = crate::fsutil::verify_anchored_dir_chain(root, "library/blobs")?;
    let excerpts_dir = crate::fsutil::verify_anchored_dir_chain(root, "library/excerpts")?;
    fs::create_dir_all(&blobs_dir)?;
    fs::create_dir_all(&excerpts_dir)?;

    let stem = pdf_src
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("source");
    let index = load_library_index_strict(root)?;
    let slug = resolve_pdf_source_slug(&index, &blobs_dir, stem, opts.explicit_id)?;
    let entry = register_pdf_source(
        root,
        &index,
        PdfSourceRegistration {
            slug: &slug,
            stem,
            bytes: &bytes,
            pdf_url: None,
            symlink_src: opts.use_symlink.then_some(pdf_src),
            opts,
        },
    )
    .await?;
    Ok((slug, entry))
}

/// Download a direct HTTP/HTTPS PDF URL into `library/blobs/`, index pages via `pdftotext`,
/// and store its canonical PDF URL so `autocrank source fetch` can re-hydrate it after `git clone`.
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

    let blobs_dir = crate::fsutil::verify_anchored_dir_chain(root, "library/blobs")?;
    fs::create_dir_all(&blobs_dir)?;
    let mut index = load_library_index_strict(root)?;
    let slug = resolve_pdf_source_slug(&index, &blobs_dir, stem, opts.explicit_id)?;

    let client = build_safe_library_http_client(LibraryHttpPolicy::PublicHttps, 60)?;
    let resp = client.get(parsed_url).send().await.with_context(|| {
        format!(
            "failed to fetch `{trimmed}`{}",
            crate::fetch::proxy_hint_suffix()
        )
    })?;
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

    let entry = persist_url_pdf_bytes(root, &mut index, &slug, stem, trimmed, &bytes, opts).await?;
    Ok((slug, entry))
}

pub(super) async fn persist_url_pdf_bytes(
    root: &Path,
    index: &mut LibraryIndex,
    slug: &str,
    stem: &str,
    pdf_url: &str,
    bytes: &[u8],
    opts: &PdfAddOptions<'_>,
) -> Result<LibrarySource> {
    register_pdf_source(
        root,
        index,
        PdfSourceRegistration {
            slug,
            stem,
            bytes,
            pdf_url: Some(pdf_url),
            symlink_src: None,
            opts,
        },
    )
    .await
}

/// Collect `.pdf` files from a mix of files and directories in deterministic sorted order.
pub fn collect_pdf_files(paths: &[PathBuf]) -> Vec<PathBuf> {
    const MAX_WALK_DEPTH: usize = 32;
    fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
        if depth >= MAX_WALK_DEPTH {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut kids: Vec<_> = entries.filter_map(|e| e.ok()).collect();
        kids.sort_by_key(|e| e.path());
        for entry in kids {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            }
            let p = entry.path();
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if ft.is_dir() {
                if name.starts_with('.') || name == "target" {
                    continue;
                }
                walk(&p, depth + 1, out);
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
            walk(p, 0, &mut out);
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
    let index = load_library_index_strict(root)?;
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

    let lib_dir = crate::fsutil::verify_anchored_dir_chain(root, "library")?;
    let blobs_dir = crate::fsutil::verify_anchored_dir_chain(root, "library/blobs")?;
    // Reclassify provenance when the blob changed, the source was not yet classified, or the human
    // explicitly ran `--force` on a provisional `text_index_pending` PDF to promote it now that
    // `pdftotext` is available.
    let reclassify = !hash_matched
        || (force && !scanned && existing.text_index_pending)
        || matches!(
            existing.provenance,
            SourceProvenance::ExternalRef
                | SourceProvenance::AbstractOnly
                | SourceProvenance::RecalledUnverified
        )
        || (existing.provenance == SourceProvenance::ScannedPdf && existing.sha256.is_none());
    let skip_probe = scanned || (existing.skips_text_index() && !reclassify);
    // Probe `pdf_src` BEFORE touching `library/blobs/<source_id>.pdf` so a failed sandbox probe
    // never deletes or clobbers an existing attached blob.
    let (text_cache, tool_missing) = if skip_probe {
        (None, false)
    } else {
        match try_extract_pdf_pages(&lib_dir, source_id, pdf_src).await {
            PdfTextProbe::Extracted(rel) => (Some(rel), false),
            PdfTextProbe::SparseOrScan => (None, false),
            PdfTextProbe::ToolMissing(msg) => {
                if reclassify {
                    eprintln!(
                        "warning: pdftotext not found ({msg}); attached `{source_id}` without PDF text index (install poppler-utils and run `autocrank source fetch --rescan` to index locally, or pass `--scanned` for scans)"
                    );
                } else {
                    eprintln!(
                        "warning: pdftotext not found ({msg}); PDF text index skipped for `{source_id}` (install poppler-utils or enter nix develop)"
                    );
                }
                (None, true)
            }
            PdfTextProbe::SandboxError(msg) => {
                if reclassify {
                    bail!(
                        "cannot run pdftotext inside sandbox for `{source_id}` ({msg}); check `[sandbox]` configuration or pass `--scanned` if this PDF is a scan"
                    );
                }
                eprintln!(
                    "warning: pdftotext sandbox failed ({msg}); PDF text index skipped for `{source_id}`"
                );
                (None, false)
            }
        }
    };

    fs::create_dir_all(&blobs_dir)?;
    let pdf_rel = format!("blobs/{source_id}.pdf");
    let dest = blobs_dir.join(format!("{source_id}.pdf"));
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
    if skip_probe {
        remove_local_text_cache(&lib_dir, source_id);
    }

    let target_prov = if existing.provenance == SourceProvenance::UnrefereedPreprint {
        SourceProvenance::UnrefereedPreprint
    } else if scanned {
        SourceProvenance::ScannedPdf
    } else if reclassify {
        if text_cache.is_some() {
            SourceProvenance::LocalPdf
        } else {
            SourceProvenance::ScannedPdf
        }
    } else {
        existing.provenance
    };

    let target_text_index_pending = if scanned {
        false
    } else if reclassify {
        tool_missing
    } else {
        existing.text_index_pending
    };
    let target_skip_text_index = if scanned {
        target_prov != SourceProvenance::ScannedPdf
    } else if !hash_matched {
        false
    } else {
        existing.skip_text_index
    };

    // Preserve tracked `library/index.toml` verbatim on hash-matched hydration so running
    // `source fetch --from` or `source attach` on a machine with/without `pdftotext` never
    // dirties Git or alters shared provenance/Merkle hashes unless explicitly changed.
    let prov_changed = target_prov != existing.provenance;
    let pending_changed = target_text_index_pending != existing.text_index_pending;
    let skip_changed = target_skip_text_index != existing.skip_text_index;
    let clear_cache = scanned && existing.text_cache.is_some();
    let needs_index_update = !hash_matched
        || existing.sha256.is_none()
        || existing.pdf_blob.as_deref() != Some(pdf_rel.as_str())
        || prov_changed
        || pending_changed
        || skip_changed
        || clear_cache;
    let mut updated = existing;
    if needs_index_update {
        updated.pdf_blob = Some(pdf_rel);
        if updated.sha256.is_none() || !hash_matched {
            updated.sha256 = Some(actual_sha);
        }
        updated.provenance = target_prov;
        updated.text_index_pending = target_text_index_pending;
        updated.skip_text_index = target_skip_text_index;
        if skip_probe
            || (!hash_matched && text_cache.is_none())
            || (target_prov == SourceProvenance::ScannedPdf && text_cache.is_none())
        {
            updated.text_cache = None;
            remove_local_text_cache(&lib_dir, source_id);
        } else if text_cache.is_some() && target_prov != SourceProvenance::ScannedPdf {
            updated.text_cache = text_cache;
        }
        updated.scan_flags = scan_source_artifacts(root, source_id, &updated, Some(&bytes)).await;
        let new_pdf_blob = updated.pdf_blob.clone();
        let new_sha256 = updated.sha256.clone();
        let new_prov = updated.provenance;
        let new_text_cache = updated.text_cache.clone();
        let new_text_index_pending = updated.text_index_pending;
        let new_skip_text_index = updated.skip_text_index;
        let new_scan_flags = updated.scan_flags.clone();
        let mut final_src = updated;
        mutate_library_index(root, |idx| {
            let entry = idx.sources.get_mut(source_id).ok_or_else(|| {
                anyhow::anyhow!("library source `{source_id}` was removed while attaching PDF")
            })?;
            entry.pdf_blob = new_pdf_blob.clone();
            entry.sha256 = new_sha256.clone();
            entry.provenance = new_prov;
            entry.text_cache = new_text_cache.clone();
            entry.text_index_pending = new_text_index_pending;
            entry.skip_text_index = new_skip_text_index;
            entry.scan_flags = new_scan_flags.clone();
            final_src = entry.clone();
            Ok(())
        })?;
        return Ok((final_src, hash_matched));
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
    let mut updated_src: Option<LibrarySource> = None;
    let mut citation_changed = false;
    mutate_library_index(root, |idx| {
        let Some(src) = idx.sources.get_mut(source_id) else {
            bail!("unknown library source `{source_id}`");
        };

        let was_stacks = source_id == "stacks-project" || is_stacks_source(src);
        let was_kerodon = source_id == "kerodon" || is_kerodon_source(src);
        let was_mathlib = source_id == "mathlib4" || is_mathlib_source(src);

        // Preserve legacy URL-downloaded PDF hydration before changing kind/doi/url.
        if (opts.kind.is_some() || opts.doi.is_some() || opts.url.is_some())
            && src.pdf_url.is_none()
            && let Some(legacy_pdf) = src.downloadable_pdf_url()
        {
            src.pdf_url = Some(legacy_pdf.to_string());
        }

        if let Some(raw_cit) = opts.citation {
            let cit = raw_cit.trim();
            if cit.is_empty() {
                bail!("citation cannot be empty");
            }
            if canonicalize_text(&src.citation) != canonicalize_text(cit) {
                citation_changed = true;
            }
            src.citation = cit.to_string();
        }
        if let Some(k) = opts.kind {
            src.kind = Some(k);
        }
        if let Some(raw_doi) = opts.doi {
            let t = raw_doi.trim();
            src.doi = if t.is_empty() {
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

        updated_src = Some(src.clone());
        Ok(())
    })?;
    let src = updated_src.ok_or_else(|| anyhow!("unknown library source `{source_id}`"))?;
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
    let index = load_library_index_strict(root)?;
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

    let entry = LibrarySource {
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
        text_index_pending: false,
        skip_text_index: false,
        transcript: None,
        sha256: None,
        scan_flags: Vec::new(),
        standing_assumptions: None,
        defaults: BTreeMap::new(),
    };

    mutate_library_index(root, |idx| {
        if idx.sources.contains_key(&slug) {
            bail!(
                "source `{slug}` already exists; use `autocrank source edit {slug}` to update metadata or choose another `--id`"
            );
        }
        idx.sources.insert(slug.clone(), entry.clone());
        Ok(())
    })?;
    let entry = attach_transcript_and_reload(root, &slug, opts.transcript, entry)?;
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
        let normalized_raw = bib.raw_bibtex.replace("\r\n", "\n");
        let standalone_clean = !crate::bibtex::bibtex_has_preamble_directive(&normalized_raw)
            && crate::bibtex::parse_bibtex(&normalized_raw)
                .ok()
                .filter(|v| v.len() == 1)
                .and_then(|v| v.into_iter().next())
                .is_some_and(|e| {
                    e.fields == bib.fields
                        && e.fields
                            .values()
                            .all(|val| crate::bibtex::balance_bibtex_braces(val) == *val)
                });
        let stored_bibtex = if standalone_clean {
            normalized_raw
        } else {
            crate::bibtex::format_bibtex_entry_safe(&bib.entry_type, &bib.cite_key, &bib.fields)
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
            bibtex: Some(stored_bibtex),
            ref_note: note,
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
        index.sources.insert(desired_slug.clone(), entry.clone());
        report.added.push((desired_slug, entry));
    }
    if !report.added.is_empty() {
        mutate_library_index(root, |idx| {
            for (slug, entry) in &report.added {
                idx.sources
                    .entry(slug.clone())
                    .or_insert_with(|| entry.clone());
            }
            Ok(())
        })?;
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
        mutate_library_index(root, |idx| {
            if let Some(saved) = idx.sources.get_mut(&slug) {
                saved.doi = Some(doi.clone());
                if let Some(cit) = explicit_citation.map(str::trim).filter(|s| !s.is_empty()) {
                    saved.citation = cit.to_string();
                }
                entry = saved.clone();
            }
            Ok(())
        })?;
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
            let index = load_library_index_strict(root)?;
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
                text_index_pending: false,
                skip_text_index: false,
                transcript: None,
                sha256: None,
                scan_flags: Vec::new(),
                standing_assumptions: None,
                defaults: BTreeMap::new(),
            };
            fs::create_dir_all(root.join("library").join("excerpts"))?;
            mutate_library_index(root, |idx| {
                idx.sources.insert(slug.clone(), entry.clone());
                Ok(())
            })?;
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
                format!(
                    "failed to fetch BibTeX for DOI `{doi}` (pass `--citation \"...\"` to register offline){}",
                    crate::fetch::proxy_hint_suffix()
                )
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
    let index = load_library_index_strict(root)?;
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
            text_index_pending: false,
            skip_text_index: false,
            transcript: None,
            sha256: None,
            scan_flags: Vec::new(),
            standing_assumptions: None,
            defaults: BTreeMap::new(),
        };
        mutate_library_index(root, |idx| {
            idx.sources.insert(slug.clone(), entry.clone());
            Ok(())
        })?;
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
            text_index_pending: false,
            skip_text_index: false,
            transcript: None,
            sha256: None,
            scan_flags: Vec::new(),
            standing_assumptions: None,
            defaults: BTreeMap::new(),
        };
        mutate_library_index(root, |idx| {
            idx.sources
                .entry(default_src_id.to_string())
                .or_insert_with(|| entry.clone());
            Ok(())
        })?;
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
        erratum: None,
        superseded_by: None,
        context: Vec::new(),
        conventions: Vec::new(),
        standing_assumptions: None,
        defaults: BTreeMap::new(),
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

    let index = load_library_index_strict(root)?;
    if !index.sources.contains_key(source_id) {
        bail!("unknown library source `{source_id}` (check `autocrank source list`)");
    }

    let tr_dir = crate::fsutil::verify_anchored_dir_chain(root, "library/transcripts")?;
    fs::create_dir_all(&tr_dir)?;
    let tr_rel = format!("transcripts/{source_id}.md");
    let dest = crate::fsutil::safe_join_strict_child_anchored(
        root,
        "library/transcripts",
        &format!("{source_id}.md"),
    )?;
    let same_file = dest.is_file()
        && src_path
            .canonicalize()
            .ok()
            .zip(dest.canonicalize().ok())
            .is_some_and(|(a, b)| a == b);
    if !same_file {
        atomic_write_bytes(&dest, text.replace("\r\n", "\n").as_bytes())?;
    }
    mutate_library_index(root, |idx| {
        let Some(saved) = idx.sources.get_mut(source_id) else {
            bail!("unknown library source `{source_id}`");
        };
        saved.transcript = Some(tr_rel.clone());
        saved.scan_flags = scan_source_artifacts_sync_preserving_pdf(root, source_id, saved);
        Ok(())
    })?;
    Ok(dest)
}

#[cfg(test)]
mod ssrf_tests {
    use super::*;
    use std::net::IpAddr;

    #[test]
    fn safe_public_ip_rejects_reserved_v4_and_transition_v6_ranges() {
        for bad in [
            "0.0.0.1",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.169.254",
            "192.0.2.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "240.0.0.1",
            "::1",
            "::127.0.0.1",
            "::ffff:127.0.0.1",
            "::ffff:0:127.0.0.1",
            "64:ff9b::127.0.0.1",
            "64:ff9b:1::1",
            "2002:7f00:0001::1",
            "2001::1",
            "2001:db8::1",
            "2001:2::1",
            "100::1",
            "fec0::1",
            "fc00::1",
            "fe80::1",
        ] {
            let ip: IpAddr = bad.parse().unwrap();
            assert!(!is_safe_public_ip(ip), "expected SSRF block for {bad}");
        }
        for good in [
            "1.1.1.1",
            "93.184.216.34",
            "2606:2800:220:1:248:1893:25c8:1946",
        ] {
            let ip: IpAddr = good.parse().unwrap();
            assert!(is_safe_public_ip(ip), "expected public IP allowed: {good}");
        }
    }
}
