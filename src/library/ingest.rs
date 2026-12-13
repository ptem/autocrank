use super::{
    MAX_BIBTEX_FETCH_BYTES, MAX_TRANSCRIPT_BYTES, has_pdf_magic, is_kerodon_source, is_kerodon_url,
    is_mathlib_docs_url, is_mathlib_source, is_stacks_source, is_stacks_url, load_library,
    load_library_index_strict, next_unique_pdf_source_slug, non_pdf_guidance_error,
    resolve_local_pdf_blob, safe_join_strict_child, save_library_index, validate_library_subpath,
    validate_library_tex_dir,
};
use crate::identifiers::{normalize_arxiv_id, normalize_doi};
use crate::merkle::sha256_bytes;
use crate::model::*;
use crate::workspace::{is_valid_slug, slugify, unique_slug_in};
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use std::path::{Path, PathBuf};
use std::{collections::BTreeMap, fs};
use tokio::process::Command;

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

pub(super) fn is_safe_public_https_url(u: &url::Url) -> bool {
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
pub(super) async fn unpack_arxiv_eprint_safe(raw_bytes: &[u8], tex_dir: &Path) -> Result<bool> {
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

pub(super) fn dir_has_tex_files(dir: &Path) -> bool {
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
    let lib_dir = root.join("library");
    let blobs_dir = lib_dir.join("blobs");
    fs::create_dir_all(&blobs_dir)?;
    let sha = sha256_bytes(bytes);
    let pdf_rel = format!("blobs/{slug}.pdf");
    let dest = safe_join_strict_child(&blobs_dir, &format!("{slug}.pdf"))?;
    crate::workspace::atomic_write_bytes(&dest, bytes)?;

    let text_cache = if opts.scanned {
        remove_local_text_cache(&lib_dir, slug);
        None
    } else {
        try_extract_pdf_pages(&lib_dir, slug, &dest).await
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

    let clean_url = opts
        .url
        .map(str::trim)
        .filter(|u| crate::model::is_safe_http_url(u))
        .map(str::to_string);
    let mut entry = LibrarySource {
        citation: opts.citation.unwrap_or(stem).to_string(),
        provenance,
        kind: Some(opts.kind.unwrap_or(SourceKind::Pdf)),
        arxiv_id: None,
        doi: opts.doi.and_then(normalize_doi),
        url: clean_url,
        pdf_url: Some(pdf_url.to_string()),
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

    index.sources.insert(slug.to_string(), entry.clone());
    save_library_index(root, index)?;
    if let Some(tr_path) = opts.transcript {
        let _ = attach_transcript(root, slug, tr_path)?;
        if let Some(refreshed) = load_library_index_strict(root)?.sources.get(slug).cloned() {
            entry = refreshed;
        }
    }
    Ok(entry)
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

/// Summary of hydrating missing remote (arXiv / URL PDF) sources and cataloging still-missing
/// local-only PDFs across `library/index.toml`.
#[derive(Debug, Default, Clone)]
pub struct HydrateRemoteReport {
    /// `(slug, origin_label)` pairs hydrated successfully (e.g. `arXiv:2412.04241` or PDF URL).
    pub hydrated: Vec<(String, String)>,
    /// Non-fatal warnings (hash mismatches on URL PDFs and individual remote fetch errors).
    pub warnings: Vec<String>,
    /// Number of remote sources whose download/hydration returned an error.
    pub failed_count: usize,
    /// `(slug, citation, sha256)` for sources that require a local PDF with no remote origin.
    pub missing_local_pdfs: Vec<(String, String, Option<String>)>,
}

/// Fetch any missing remote arXiv / URL PDF blobs (or missing arXiv `tex_dir` caches) across
/// `library/index.toml` and list remaining local-only PDFs that cannot be downloaded automatically.
pub async fn hydrate_remote_sources(root: &Path) -> HydrateRemoteReport {
    let lib = load_library(root);
    let mut rep = HydrateRemoteReport::default();
    for (slug, src) in &lib.index.sources {
        let missing_pdf =
            src.expects_pdf_blob() && resolve_local_pdf_blob(root, slug, src).is_err();
        let missing_tex = src
            .tex_dir
            .as_ref()
            .is_some_and(|d| !root.join("library").join(d).is_dir());
        if !missing_pdf && !missing_tex {
            continue;
        }
        if let Some(ref aid) = src.arxiv_id {
            match hydrate_arxiv_source(root, slug, src).await {
                Ok(()) => rep.hydrated.push((slug.clone(), format!("arXiv:{aid}"))),
                Err(e) => {
                    rep.warnings
                        .push(format!("could not fetch `{slug}` (arXiv:{aid}): {e}"));
                    rep.failed_count += 1;
                }
            }
        } else if let Some(url) = src.downloadable_pdf_url() {
            match hydrate_url_pdf(root, slug, src).await {
                Ok(warn) => {
                    rep.hydrated.push((slug.clone(), url.to_string()));
                    if let Some(w) = warn {
                        rep.warnings.push(w);
                    }
                }
                Err(e) => {
                    rep.warnings
                        .push(format!("could not fetch `{slug}` ({url}): {e}"));
                    rep.failed_count += 1;
                }
            }
        } else if missing_pdf {
            rep.missing_local_pdfs
                .push((slug.clone(), src.citation.clone(), src.sha256.clone()));
        }
    }
    rep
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
