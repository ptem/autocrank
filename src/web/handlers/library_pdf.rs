use crate::library::pdftoppm_available;
use crate::subprocess::{RunOutcome, run_command_bounded};
use crate::web::http::{load_ws_api, serve_pdf_file};
use crate::web::state::AppState;
use crate::workspace::is_valid_slug;
use axum::{
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

const PDFTOPPM_PAGE_TIMEOUT: Duration = Duration::from_secs(20);
const CORP_HEADER: HeaderName = HeaderName::from_static("cross-origin-resource-policy");

struct TempFileGuard {
    path: PathBuf,
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[derive(Deserialize, Default)]
pub struct PdfPageQuery {
    dpi: Option<u32>,
}

pub async fn library_pdf_handler(
    State(state): State<Arc<AppState>>,
    AxPath(source): AxPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !is_valid_slug(&source) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source id").into_response());
    }
    let ws = load_ws_api(&state).await?;
    let Some(src) = ws.library.index.sources.get(&source) else {
        return Err((StatusCode::NOT_FOUND, "No local PDF for this source").into_response());
    };
    let path = match crate::library::resolve_local_pdf_blob(&state.root, &source, src) {
        Ok(p) => p,
        Err(_) => return Err((StatusCode::NOT_FOUND, "PDF blob missing on disk").into_response()),
    };
    Ok(serve_pdf_file(&path, &headers, true).await)
}

fn read_opened_png(mut file: std::fs::File) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// `GET /library/pdf/{source}/page/{page}?dpi=150`: render and cache a single PDF page as PNG via
/// `pdftoppm` into a per-server `0o700` temp cache with bounded LRU eviction so Reader Witness Dock
/// and Verify spreads display clean paper with zero PDFium/PDF.js chrome and clean dark-mode inversion.
pub async fn library_pdf_page_handler(
    State(state): State<Arc<AppState>>,
    AxPath((source, page)): AxPath<(String, u32)>,
    Query(q): Query<PdfPageQuery>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

    if !is_valid_slug(&source) || page == 0 || page > 5000 {
        return Err((StatusCode::BAD_REQUEST, "Invalid source id or page number").into_response());
    }
    let ws = load_ws_api(&state).await?;
    let Some(src) = ws.library.index.sources.get(&source) else {
        return Err((StatusCode::NOT_FOUND, "No local PDF for this source").into_response());
    };
    let pdf_path = match crate::library::resolve_local_pdf_blob(&state.root, &source, src) {
        Ok(p) => p,
        Err(_) => return Err((StatusCode::NOT_FOUND, "PDF blob missing on disk").into_response()),
    };
    static PDFINFO_SEM: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();
    let pdfinfo_sem = PDFINFO_SEM.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(2)));
    let _info_permit = pdfinfo_sem
        .acquire()
        .await
        .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "PDF probe unavailable").into_response())?;
    let ws_root_for_info = state.root.clone();
    let pdf_path_for_info = pdf_path.clone();
    let max_pages = tokio::task::spawn_blocking(move || {
        crate::library::cached_pdf_page_count_in_ws(Some(&ws_root_for_info), &pdf_path_for_info)
    })
    .await
    .ok()
    .flatten();
    drop(_info_permit);
    if let Some(total) = max_pages
        && page > total
    {
        return Err((
            StatusCode::NOT_FOUND,
            format!("PDF page {page} exceeds document length ({total} pages)"),
        )
            .into_response());
    }
    if !pdftoppm_available() {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "pdftoppm is not available on PATH",
        )
            .into_response());
    }
    let dpi: u32 = if q.dpi.unwrap_or(150) <= 200 {
        150
    } else {
        300
    };
    let md = std::fs::metadata(&pdf_path)
        .map_err(|_| (StatusCode::NOT_FOUND, "PDF blob unreadable").into_response())?;
    let (secs, nanos) = md
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    #[cfg(unix)]
    let (ino, ctime, ctime_nsec) = {
        use std::os::unix::fs::MetadataExt;
        (md.ino(), md.ctime(), md.ctime_nsec())
    };
    #[cfg(not(unix))]
    let (ino, ctime, ctime_nsec) = (0u64, 0i64, 0i64);
    let key_input = format!(
        "{}|{}|{}|{}|{}|{}|{}|{}|{}",
        pdf_path.display(),
        md.len(),
        secs,
        nanos,
        ino,
        ctime,
        ctime_nsec,
        dpi,
        page
    );
    let cache_hash = crate::merkle::sha256_bytes(key_input.as_bytes());
    let short_key = &cache_hash[..24];
    let etag = format!("W/\"{short_key}\"");

    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|inm| crate::web::types::etag_matches(inm, &etag))
    {
        let mut hdrs = HeaderMap::new();
        hdrs.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=3600"),
        );
        hdrs.insert(CORP_HEADER, HeaderValue::from_static("same-origin"));
        if let Ok(v) = HeaderValue::from_str(&etag) {
            hdrs.insert(header::ETAG, v);
        }
        return Ok((StatusCode::NOT_MODIFIED, hdrs).into_response());
    }

    let bytes = if let Some(file) = state.pdf_page_cache.open_cached(short_key) {
        read_opened_png(file).map_err(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to read cached PDF page",
            )
                .into_response()
        })?
    } else {
        static PDFTOPPM_SEM: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
        let _permit = PDFTOPPM_SEM
            .get_or_init(|| tokio::sync::Semaphore::new(4))
            .acquire()
            .await
            .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "PDF renderer busy").into_response())?;

        if let Some(file) = state.pdf_page_cache.open_cached(short_key) {
            read_opened_png(file).map_err(|_| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to read cached PDF page",
                )
                    .into_response()
            })?
        } else {
            let cache_dir = state.pdf_page_cache.ensure_dir().map_err(|_| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to create private PDF page cache directory",
                )
                    .into_response()
            })?;
            let cache_dir_canon = cache_dir
                .canonicalize()
                .unwrap_or_else(|_| cache_dir.clone());
            let pdf_canon = pdf_path.canonicalize().unwrap_or_else(|_| pdf_path.clone());
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp_prefix =
                cache_dir_canon.join(format!("{short_key}.tmp.{}.{seq}", std::process::id()));
            let tmp_png =
                cache_dir_canon.join(format!("{short_key}.tmp.{}.{seq}.png", std::process::id()));
            let _tmp_guard = TempFileGuard {
                path: tmp_png.clone(),
            };
            let sb_cfg = crate::sandbox::load_effective_sandbox_config(Some(&state.root));
            let args = vec![
                "-png".to_string(),
                "-singlefile".to_string(),
                "-r".to_string(),
                dpi.to_string(),
                "-f".to_string(),
                page.to_string(),
                "-l".to_string(),
                page.to_string(),
                pdf_canon.to_string_lossy().into_owned(),
                tmp_prefix.to_string_lossy().into_owned(),
            ];
            let sb_spec = crate::sandbox::SandboxSpec {
                surface: crate::sandbox::SandboxSurface::PdfParsers,
                network: crate::sandbox::NetworkPolicy::Deny,
                chdir: cache_dir_canon.clone(),
                ws_root_canon: None,
                ro_paths: vec![pdf_canon],
                rw_paths: vec![cache_dir_canon],
                ro_file_mounts: Vec::new(),
                mask_paths: Vec::new(),
                work_tmpfs: None,
                env_profile: crate::sandbox::RunnerEnvProfile::PdfParser,
                env_root: None,
            };
            if crate::fsutil::find_executable("pdftoppm").is_none() {
                return Err((
                    StatusCode::SERVICE_UNAVAILABLE,
                    "PDF renderer unavailable: `pdftoppm` not found on PATH (install poppler-utils)",
                )
                    .into_response());
            }
            let prepared = crate::sandbox::prepare_sandboxed_command(
                &sb_spec,
                &sb_cfg,
                crate::sandbox::SandboxOverride::Default,
                "pdftoppm",
                &args,
            )
            .map_err(|e| {
                (
                    StatusCode::FORBIDDEN,
                    format!("PDF renderer blocked by sandbox policy: {e}"),
                )
                    .into_response()
            })?;
            for notice in &prepared.notices {
                eprintln!("[autocrank] {notice}");
            }
            let outcome = run_command_bounded(
                prepared.command,
                None,
                Some(PDFTOPPM_PAGE_TIMEOUT),
                Some(state.shutdown_rx()),
            )
            .await
            .map_err(|_| {
                (StatusCode::SERVICE_UNAVAILABLE, "Failed to invoke pdftoppm").into_response()
            })?;
            match outcome {
                RunOutcome::TimedOut => {
                    return Err(
                        (StatusCode::GATEWAY_TIMEOUT, "PDF page rendering timed out")
                            .into_response(),
                    );
                }
                RunOutcome::Cancelled => {
                    return Err((
                        StatusCode::SERVICE_UNAVAILABLE,
                        "PDF page rendering cancelled",
                    )
                        .into_response());
                }
                RunOutcome::Completed { status, .. } => {
                    let ok_tmp = std::fs::symlink_metadata(&tmp_png)
                        .is_ok_and(|m| !m.file_type().is_symlink() && m.is_file());
                    if !status.success() || !ok_tmp {
                        return Err(
                            (StatusCode::NOT_FOUND, "PDF page out of range").into_response()
                        );
                    }
                }
            }
            let rendered_bytes = std::fs::read(&tmp_png).map_err(|_| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to read rendered PDF page",
                )
                    .into_response()
            })?;
            let _ = state.pdf_page_cache.commit_rendered(short_key, &tmp_png);
            rendered_bytes
        }
    };

    let mut hdrs = HeaderMap::new();
    hdrs.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    hdrs.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    hdrs.insert(CORP_HEADER, HeaderValue::from_static("same-origin"));
    if let Ok(v) = HeaderValue::from_str(&etag) {
        hdrs.insert(header::ETAG, v);
    }
    Ok((hdrs, bytes).into_response())
}
