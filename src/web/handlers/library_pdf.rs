use crate::web::http::{load_ws_api, serve_pdf_file};
use crate::web::state::AppState;
use crate::workspace::is_valid_slug;
use axum::{
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

#[derive(Deserialize, Default)]
pub struct PdfPageQuery {
    dpi: Option<u32>,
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

    let pages = std::process::Command::new("pdfinfo")
        .arg(path)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            let txt = String::from_utf8_lossy(&o.stdout);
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

pub async fn library_pdf_handler(
    State(state): State<Arc<AppState>>,
    AxPath(source): AxPath<String>,
    headers: HeaderMap,
) -> Result<Response, Response> {
    if !is_valid_slug(&source) {
        return Err((StatusCode::BAD_REQUEST, "Invalid source id").into_response());
    }
    let ws = load_ws_api(&state)?;
    let Some(src) = ws.library.index.sources.get(&source) else {
        return Err((StatusCode::NOT_FOUND, "No local PDF for this source").into_response());
    };
    let path = match crate::library::resolve_local_pdf_blob(&state.root, &source, src) {
        Ok(p) => p,
        Err(_) => return Err((StatusCode::NOT_FOUND, "PDF blob missing on disk").into_response()),
    };
    Ok(serve_pdf_file(&path, &headers, true))
}

/// `GET /library/pdf/{source}/page/{page}?dpi=150`: render and cache a single PDF page as PNG via
/// `pdftoppm` so Reader Witness Dock and Verify spreads display clean paper with zero PDFium/PDF.js
/// browser toolbar chrome and clean dark-mode inversion.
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
    let ws = load_ws_api(&state)?;
    let Some(src) = ws.library.index.sources.get(&source) else {
        return Err((StatusCode::NOT_FOUND, "No local PDF for this source").into_response());
    };
    let pdf_path = match crate::library::resolve_local_pdf_blob(&state.root, &source, src) {
        Ok(p) => p,
        Err(_) => return Err((StatusCode::NOT_FOUND, "PDF blob missing on disk").into_response()),
    };
    if !pdftoppm_available() {
        return Err((
            StatusCode::SERVICE_UNAVAILABLE,
            "pdftoppm is not available on PATH",
        )
            .into_response());
    }
    let dpi = q.dpi.unwrap_or(150).clamp(72, 300);
    let md = std::fs::metadata(&pdf_path)
        .map_err(|_| (StatusCode::NOT_FOUND, "PDF blob unreadable").into_response())?;
    let (secs, nanos) = md
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    let key_input = format!(
        "{}|{}|{}|{}|{}|{}",
        pdf_path.display(),
        md.len(),
        secs,
        nanos,
        dpi,
        page
    );
    let cache_hash = crate::merkle::sha256_bytes(key_input.as_bytes());
    let short_key = &cache_hash[..24];
    let etag = format!("W/\"{short_key}\"");

    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|inm| inm.trim() == etag || inm.split(',').any(|p| p.trim() == etag))
    {
        let mut hdrs = HeaderMap::new();
        hdrs.insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, max-age=3600"),
        );
        if let Ok(v) = HeaderValue::from_str(&etag) {
            hdrs.insert(header::ETAG, v);
        }
        return Ok((StatusCode::NOT_MODIFIED, hdrs).into_response());
    }

    let cache_dir = std::env::temp_dir().join("autocrank-pdf-pages");
    if std::fs::create_dir_all(&cache_dir).is_err() {
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to create PDF page cache directory",
        )
            .into_response());
    }
    let png_path = cache_dir.join(format!("{short_key}.png"));
    if !png_path.is_file() {
        static PDFTOPPM_SEM: OnceLock<tokio::sync::Semaphore> = OnceLock::new();
        let _permit = PDFTOPPM_SEM
            .get_or_init(|| tokio::sync::Semaphore::new(4))
            .acquire()
            .await
            .map_err(|_| (StatusCode::SERVICE_UNAVAILABLE, "PDF renderer busy").into_response())?;
        if !png_path.is_file() {
            let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
            let tmp_prefix =
                cache_dir.join(format!("{short_key}.tmp.{}.{seq}", std::process::id()));
            let tmp_png =
                cache_dir.join(format!("{short_key}.tmp.{}.{seq}.png", std::process::id()));
            let out = tokio::process::Command::new("pdftoppm")
                .args([
                    "-png",
                    "-singlefile",
                    "-r",
                    &dpi.to_string(),
                    "-f",
                    &page.to_string(),
                    "-l",
                    &page.to_string(),
                ])
                .arg(&pdf_path)
                .arg(&tmp_prefix)
                .output()
                .await
                .map_err(|_| {
                    (StatusCode::SERVICE_UNAVAILABLE, "Failed to invoke pdftoppm").into_response()
                })?;
            if !out.status.success() || !tmp_png.is_file() {
                let _ = std::fs::remove_file(&tmp_png);
                return Err((StatusCode::NOT_FOUND, "PDF page out of range").into_response());
            }
            if std::fs::rename(&tmp_png, &png_path).is_err() {
                let _ = std::fs::remove_file(&tmp_png);
                if !png_path.is_file() {
                    return Err((
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to cache rendered PDF page",
                    )
                        .into_response());
                }
            }
        }
    }

    let bytes = std::fs::read(&png_path).map_err(|_| {
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to read cached PDF page",
        )
            .into_response()
    })?;
    let mut hdrs = HeaderMap::new();
    hdrs.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    hdrs.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, max-age=3600"),
    );
    if let Ok(v) = HeaderValue::from_str(&etag) {
        hdrs.insert(header::ETAG, v);
    }
    Ok((hdrs, bytes).into_response())
}
