use super::ingest::{
    LibraryHttpPolicy, MAX_PDF_FETCH_BYTES, attach_local_pdf, build_safe_library_http_client,
    collect_pdf_files, download_arxiv_eprint_if_available, download_arxiv_pdf_if_available,
    is_safe_public_https_url, read_bounded_bytes, sync_pdf_text_cache,
};
use super::scan::{dir_has_tex_files, scan_source_artifacts};
use super::{
    has_pdf_magic, load_library, resolve_local_pdf_blob, validate_library_subpath,
    validate_library_tex_dir,
};
use crate::fsutil::{atomic_write_bytes, is_valid_slug, sha256_bytes};
use crate::model::*;
use crate::sandbox::{
    NetworkPolicy, RunnerEnvProfile, SandboxEnvRoot, SandboxOverride, SandboxSpec, SandboxSurface,
    load_effective_sandbox_config, prepare_sandboxed_command, prepare_sandboxed_std_command,
};
use anyhow::{Context, Result, anyhow, bail};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// Download missing git-ignored arXiv PDF/TeX blobs and local text cache without mutating `library/index.toml`.
pub async fn hydrate_arxiv_source(root: &Path, slug: &str, src: &LibrarySource) -> Result<()> {
    if !is_valid_slug(slug) {
        bail!("invalid source id `{slug}`");
    }
    let Some(ref raw_arxiv_id) = src.arxiv_id else {
        bail!("source `{slug}` has no arxiv_id");
    };
    let Some(arxiv_id) = crate::identifiers::normalize_arxiv_id(raw_arxiv_id) else {
        bail!("source `{slug}` has invalid arxiv_id `{raw_arxiv_id}`");
    };
    let lib_dir = root.join("library");
    let blobs_dir = crate::fsutil::verify_anchored_dir_chain(root, "library/blobs")?;
    fs::create_dir_all(&blobs_dir)?;
    let client = build_safe_library_http_client(LibraryHttpPolicy::Arxiv, 60)?;

    let pdf_rel = src
        .pdf_blob
        .clone()
        .unwrap_or_else(|| format!("blobs/{slug}.pdf"));
    let pdf_sub = validate_library_subpath(&pdf_rel, "blobs")?;
    let pdf_path = crate::fsutil::safe_join_strict_child_anchored(root, "library/blobs", &pdf_sub)?;
    let mut has_pdf = pdf_path.is_file();
    if !has_pdf {
        has_pdf = download_arxiv_pdf_if_available(&client, &arxiv_id, &pdf_path)
            .await?
            .is_some();
    }

    let tex_rel = src
        .tex_dir
        .clone()
        .unwrap_or_else(|| format!("blobs/{slug}-src"));
    let (tex_root_name, tex_sub) = validate_library_tex_dir(&tex_rel)?;
    let tex_root_rel = format!("library/{tex_root_name}");
    let tex_root_dir = crate::fsutil::verify_anchored_dir_chain(root, &tex_root_rel)?;
    fs::create_dir_all(&tex_root_dir)?;
    let tex_dir = crate::fsutil::safe_join_strict_child_anchored(root, &tex_root_rel, &tex_sub)?;
    let mut has_tex = tex_dir.is_dir() && dir_has_tex_files(&tex_dir);
    if !has_tex && src.tex_dir.is_some() {
        has_tex = download_arxiv_eprint_if_available(&client, &arxiv_id, &tex_dir).await?;
    }

    if !has_pdf && !has_tex {
        bail!("failed to hydrate arXiv:{arxiv_id} for `{slug}` (offline or unavailable)");
    }
    if has_pdf && !has_tex {
        let keep_scanned =
            src.provenance == SourceProvenance::ScannedPdf && !src.text_index_pending;
        let _ = sync_pdf_text_cache(&lib_dir, slug, &pdf_path, keep_scanned).await;
    }
    let flags = scan_source_artifacts(root, slug, src, None).await;
    for f in flags {
        if !src.scan_flags.contains(&f) {
            eprintln!("warning: hydrated `{slug}` triggered scan flag: {f}");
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
    let blobs_dir = crate::fsutil::verify_anchored_dir_chain(root, "library/blobs")?;
    fs::create_dir_all(&blobs_dir)?;
    let pdf_rel = src
        .effective_pdf_blob(slug)
        .unwrap_or_else(|| format!("blobs/{slug}.pdf"));
    let pdf_sub = validate_library_subpath(&pdf_rel, "blobs")?;
    let dest = crate::fsutil::safe_join_strict_child_anchored(root, "library/blobs", &pdf_sub)?;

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

    atomic_write_bytes(&dest, &bytes)?;
    let keep_scanned = src.provenance == SourceProvenance::ScannedPdf && !src.text_index_pending;
    let _ = sync_pdf_text_cache(&lib_dir, slug, &dest, keep_scanned).await;

    let flags = scan_source_artifacts(root, slug, src, Some(&bytes)).await;
    for f in flags {
        if !src.scan_flags.contains(&f) {
            eprintln!("warning: hydrated `{slug}` triggered scan flag: {f}");
        }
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
    // Check which sources actually need a local PDF BEFORE walking/hashing `--from` directories!
    let lib = load_library(root);
    let mut wanted: BTreeMap<String, Vec<(String, bool)>> = BTreeMap::new();
    for (slug, src) in &lib.index.sources {
        let missing = src.expects_pdf_blob() && resolve_local_pdf_blob(root, slug, src).is_err();
        if !missing {
            continue;
        }
        if let Some(ref want_sha) = src.sha256 {
            let keep_scanned =
                src.provenance == SourceProvenance::ScannedPdf && !src.text_index_pending;
            wanted
                .entry(want_sha.clone())
                .or_default()
                .push((slug.clone(), keep_scanned));
        }
    }
    if wanted.is_empty() {
        return Ok(Vec::new());
    }

    let candidates = collect_pdf_files(search_paths);
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut matched: BTreeMap<String, (PathBuf, bool)> = BTreeMap::new();
    for p in candidates {
        let Ok(bytes) = fs::read(&p) else {
            continue;
        };
        let sha = sha256_bytes(&bytes);
        if let Some(targets) = wanted.remove(&sha) {
            for (slug, skip_index) in targets {
                matched.insert(slug, (p.clone(), skip_index));
            }
            if wanted.is_empty() {
                break;
            }
        }
    }

    let mut hydrated = Vec::new();
    for (slug, (found_path, skip_index)) in matched {
        // `attach_local_pdf` preserves tracked provenance verbatim on hash-matched hydration while
        // still populating the git-ignored local `library/cache/<slug>.pages.txt` for non-scanned
        // or `text_index_pending` PDFs.
        attach_local_pdf(root, &slug, &found_path, use_symlink, false, skip_index).await?;
        hydrated.push((slug, found_path));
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
    /// Slugs whose git-ignored local `library/cache/<slug>.pages.txt` was freshly built during `--rescan`.
    pub indexed_pdfs: Vec<String>,
}

/// Fetch any missing remote arXiv / URL PDF blobs (or missing arXiv `tex_dir` caches) across
/// `library/index.toml` and list remaining local-only PDFs that cannot be downloaded automatically.
pub async fn hydrate_remote_sources(root: &Path) -> HydrateRemoteReport {
    hydrate_remote_sources_filtered(root, &[], None, false).await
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

/// Parse a comma-separated 1-indexed page selector like `"1,4,12-16"` into sorted unique page ranges.
pub fn parse_page_spec_list(spec: &str) -> Result<Vec<(u32, u32)>> {
    let mut ranges = Vec::new();
    let mut total = 0u32;
    for part in spec.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let (first, last) = parse_page_range(p)?;
        total = total.saturating_add(last.saturating_sub(first) + 1);
        if total > 40 {
            bail!("refusing to render {total} pages at once (max 40 per call); split the range");
        }
        ranges.push((first, last));
    }
    if ranges.is_empty() {
        bail!("invalid empty page specification `{spec}`");
    }
    Ok(ranges)
}

/// Render selected PDF page(s) of a library source to PNG images using `pdftoppm`
/// so dense LaTeX/subscripts can be inspected visually without `pdftotext` corruption.
/// Supports single pages (`83`), ranges (`76-84`), and comma lists (`1,4,12-16`).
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
    let ranges = parse_page_spec_list(page_spec)?;
    let lib = load_library(root);
    let src = lib
        .index
        .sources
        .get(source_id)
        .ok_or_else(|| anyhow!("unknown library source `{source_id}`"))?;
    let pdf_path = resolve_local_pdf_blob(root, source_id, src)?;

    let clamped_dpi = dpi.clamp(72, 400);
    let target_dir = match out_dir {
        Some(d) => d.to_path_buf(),
        None => {
            let base = root
                .join("library")
                .join("cache")
                .join("pages")
                .join(source_id);
            if clamped_dpi == 180 {
                base
            } else {
                base.join(format!("dpi-{clamped_dpi}"))
            }
        }
    };
    fs::create_dir_all(&target_dir)?;
    let target_dir_canon = target_dir
        .canonicalize()
        .unwrap_or_else(|_| target_dir.clone());
    let pdf_path_canon = pdf_path.canonicalize().unwrap_or_else(|_| pdf_path.clone());
    let sb_cfg = load_effective_sandbox_config(Some(root));

    let prefix = target_dir_canon.join(format!("{source_id}-p"));
    let mut wanted_pages = std::collections::BTreeSet::new();
    for &(first, last) in &ranges {
        for pg in first..=last {
            wanted_pages.insert(pg);
        }
        let page_count = u64::from(last.saturating_sub(first).saturating_add(1));
        let range_timeout = std::time::Duration::from_secs(
            20u64.saturating_add(page_count.saturating_mul(5)).min(180),
        );
        let run_tmp = tempfile::Builder::new()
            .prefix("autocrank-ppm-")
            .tempdir()
            .context("failed to create ephemeral pdftoppm tempdir")?;
        let run_tmp_canon = run_tmp
            .path()
            .canonicalize()
            .unwrap_or_else(|_| run_tmp.path().to_path_buf());
        let args = vec![
            "-png".to_string(),
            "-r".to_string(),
            clamped_dpi.to_string(),
            "-f".to_string(),
            first.to_string(),
            "-l".to_string(),
            last.to_string(),
            pdf_path_canon.to_string_lossy().into_owned(),
            prefix.to_string_lossy().into_owned(),
        ];
        let sb_spec = SandboxSpec {
            surface: SandboxSurface::PdfParsers,
            network: NetworkPolicy::Deny,
            chdir: target_dir_canon.clone(),
            ws_root_canon: None,
            ro_paths: vec![pdf_path_canon.clone()],
            rw_paths: vec![target_dir_canon.clone(), run_tmp_canon.clone()],
            ro_file_mounts: Vec::new(),
            mask_paths: Vec::new(),
            work_tmpfs: None,
            env_profile: RunnerEnvProfile::PdfParser,
            env_root: Some(SandboxEnvRoot::Host(run_tmp_canon)),
        };
        let prepared = prepare_sandboxed_command(
            &sb_spec,
            &sb_cfg,
            SandboxOverride::Default,
            "pdftoppm",
            &args,
        )?;
        for notice in &prepared.notices {
            eprintln!("[autocrank] {notice}");
        }
        let outcome = crate::subprocess::run_command_bounded(
            prepared.command,
            None,
            Some(range_timeout),
            None,
        )
        .await
        .context("failed to run `pdftoppm` (install `poppler-utils` or enter `nix develop`)")?;
        drop(run_tmp);
        match outcome {
            crate::subprocess::RunOutcome::Completed { status, stderr, .. } => {
                if !status.success() {
                    bail!(
                        "`pdftoppm` failed (exit {:?}): {}",
                        status.code(),
                        String::from_utf8_lossy(&stderr)
                    );
                }
            }
            crate::subprocess::RunOutcome::TimedOut => {
                bail!(
                    "`pdftoppm` timed out after {}s rendering pages {first}-{last}",
                    range_timeout.as_secs()
                );
            }
            crate::subprocess::RunOutcome::Cancelled => {
                bail!("`pdftoppm` cancelled rendering pages {first}-{last}");
            }
        }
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
            && wanted_pages.contains(&pg)
        {
            rendered.push((pg, p));
        }
    }
    rendered.sort_by_key(|(pg, _)| *pg);
    Ok(rendered.into_iter().map(|(_, p)| p).collect())
}

/// Filtered remote hydration (and optional artifact rescanning) for `autocrank source fetch`.
pub async fn hydrate_remote_sources_filtered(
    root: &Path,
    slugs: &[String],
    only: Option<&str>,
    rescan: bool,
) -> HydrateRemoteReport {
    let lib = load_library(root);
    let lib_dir = root.join("library");
    let has_pdftotext = rescan && crate::fsutil::find_executable("pdftotext").is_some();
    let mut warned_missing_pdftotext = false;
    let mut rep = HydrateRemoteReport::default();
    for (slug, src) in &lib.index.sources {
        if !slugs.is_empty() && !slugs.iter().any(|s| s == slug) {
            continue;
        }
        let is_arxiv = src.arxiv_id.is_some();
        let is_url = src.downloadable_pdf_url().is_some();
        if let Some(filter) = only {
            match filter {
                "arxiv" if !is_arxiv => continue,
                "url" if !is_url => continue,
                _ => {}
            }
        }
        let missing_pdf =
            src.expects_pdf_blob() && resolve_local_pdf_blob(root, slug, src).is_err();
        let missing_tex = src
            .tex_dir
            .as_ref()
            .is_some_and(|d| !root.join("library").join(d).is_dir());
        if missing_pdf || missing_tex {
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
                rep.missing_local_pdfs.push((
                    slug.clone(),
                    src.citation.clone(),
                    src.sha256.clone(),
                ));
            }
        }
        if rescan {
            rescan_hydrated_source(
                root,
                &lib_dir,
                slug,
                src,
                has_pdftotext,
                &mut warned_missing_pdftotext,
                &mut rep,
            )
            .await;
        }
    }
    rep
}

async fn rescan_hydrated_source(
    root: &Path,
    lib_dir: &Path,
    slug: &str,
    src: &LibrarySource,
    has_pdftotext: bool,
    warned_missing_pdftotext: &mut bool,
    rep: &mut HydrateRemoteReport,
) {
    let has_tex = src
        .tex_dir
        .as_ref()
        .is_some_and(|d| lib_dir.join(d).is_dir());
    let default_tc = format!("cache/{slug}.pages.txt");
    let tc_rel = src.text_cache.as_deref().unwrap_or(&default_tc);
    let cache_dir = lib_dir.join("cache");
    let cache_missing = if !cache_dir.exists() {
        validate_library_subpath(tc_rel, "cache").is_ok()
    } else {
        validate_library_subpath(tc_rel, "cache")
            .and_then(|sub| crate::fsutil::safe_join_strict_child(&cache_dir, &sub))
            .map(|p| !p.is_file())
            .unwrap_or(false)
    };
    let skip_index = src.provenance == SourceProvenance::ScannedPdf && !src.text_index_pending;
    if !has_tex
        && !skip_index
        && cache_missing
        && let Ok(pdf_path) = resolve_local_pdf_blob(root, slug, src)
    {
        if has_pdftotext {
            if sync_pdf_text_cache(lib_dir, slug, &pdf_path, false)
                .await
                .is_some()
            {
                rep.indexed_pdfs.push(slug.to_string());
            }
        } else if !*warned_missing_pdftotext {
            rep.warnings.push(
                "pdftotext not found on PATH; skipped local PDF text indexing (install poppler-utils or enter nix develop)".to_string(),
            );
            *warned_missing_pdftotext = true;
        }
    }

    let detected = scan_source_artifacts(root, slug, src, None).await;
    // Additive-only union: never wipe committed `scan_flags` when local artifacts or
    // `pdftohtml` are absent (clearing scan flags is human-only via `source edit --clear-flags`).
    let mut merged = src.scan_flags.clone();
    for flag in detected {
        if !merged.contains(&flag) {
            merged.push(flag);
        }
    }
    if merged != src.scan_flags
        && let Err(e) = super::mutate_library_index(root, |idx| {
            if let Some(saved) = idx.sources.get_mut(slug) {
                for flag in &merged {
                    if !saved.scan_flags.contains(flag) {
                        saved.scan_flags.push(flag.clone());
                    }
                }
            }
            Ok(())
        })
    {
        rep.warnings
            .push(format!("could not save scan flags for `{slug}`: {e}"));
    }
}

/// Cached probe for `pdftoppm` on `PATH` so the UI knows whether server-rendered page PNGs are available.
pub fn pdftoppm_available() -> bool {
    static HAS_PDFTOPPM: OnceLock<bool> = OnceLock::new();
    *HAS_PDFTOPPM.get_or_init(|| {
        std::process::Command::new("pdftoppm")
            .arg("-v")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok()
    })
}

/// Cached page count lookup via `pdfinfo` (runs at most once per `(path, size, mtime)`).
pub fn cached_pdf_page_count(path: &Path) -> Option<u32> {
    cached_pdf_page_count_in_ws(None, path)
}

/// Workspace-aware cached page count lookup via `pdfinfo` (runs at most once per
/// `(path, size, mtime)`). Passing `Some(ws_root)` applies that workspace's sandbox config
/// even when the PDF lives outside the standard `library/blobs/` nesting depth.
pub fn cached_pdf_page_count_in_ws(ws_root: Option<&Path>, path: &Path) -> Option<u32> {
    type CacheKey = (PathBuf, u64, u64, u32);
    static PAGE_CACHE: OnceLock<Mutex<HashMap<CacheKey, Option<u32>>>> = OnceLock::new();

    let md = std::fs::metadata(path).ok()?;
    let (secs, nanos) = md
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    let key = (path.to_path_buf(), md.len(), secs, nanos);
    let cache = PAGE_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(cached) = guard.get(&key)
    {
        return *cached;
    }

    let path_canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    // Infer workspace root when `ws_root` is omitted and `path` lives inside `<ws>/library/blobs/...`.
    let ws_root_eff = ws_root.or_else(|| {
        path.parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .filter(|ws| ws.join("project.toml").is_file())
    });
    let sb_cfg = load_effective_sandbox_config(ws_root_eff);
    let sb_spec = SandboxSpec {
        surface: SandboxSurface::PdfParsers,
        network: NetworkPolicy::Deny,
        chdir: PathBuf::from("/"),
        ws_root_canon: None,
        ro_paths: vec![path_canon.clone()],
        rw_paths: Vec::new(),
        ro_file_mounts: Vec::new(),
        mask_paths: Vec::new(),
        work_tmpfs: None,
        env_profile: RunnerEnvProfile::PdfParser,
        env_root: None,
    };
    let args = vec![path_canon.to_string_lossy().into_owned()];
    let Ok(prepared) = prepare_sandboxed_std_command(&sb_spec, &sb_cfg, "pdfinfo", &args) else {
        // Do not poison PAGE_CACHE on a transient sandbox refusal (e.g. FailClosed without bwrap).
        return None;
    };
    for notice in &prepared.notices {
        eprintln!("[autocrank] {notice}");
    }
    let pages = crate::subprocess::run_command_bounded_sync(
        prepared.command,
        std::time::Duration::from_secs(5),
        64 * 1024,
    )
    .ok()
    .flatten()
    .filter(|(st, _)| st.success())
    .and_then(|(_, stdout)| {
        let txt = String::from_utf8_lossy(&stdout);
        for line in txt.lines() {
            if let Some(rest) = line.strip_prefix("Pages:")
                && let Ok(n) = rest.trim().parse::<u32>()
                && n > 0
            {
                return Some(n);
            }
        }
        None
    });
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 512 {
            guard.clear();
        }
        guard.insert(key, pages);
    }
    pages
}
