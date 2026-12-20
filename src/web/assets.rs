use crate::web::types::AccessMode;
use axum::{
    extract::{Path as AxPath, Query},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::sync::OnceLock;

#[derive(Deserialize, Default)]
pub(super) struct AssetVersionQuery {
    v: Option<String>,
}

pub const APP_CSS: &str = include_str!("../../assets/app.css");
pub const FAVICON_SVG: &[u8] = include_bytes!("../../assets/brand/favicon.svg");
pub const FAVICON_PNG: &[u8] = include_bytes!("../../assets/brand/favicon-32.png");
pub const APPLE_TOUCH_ICON: &[u8] = include_bytes!("../../assets/brand/apple-touch-icon.png");
pub const WORDMARK_SVG_STR: &str =
    include_str!("../../assets/brand/autocrank-wordmark-compact.svg");
pub const ICON_SVG: &[u8] = include_bytes!("../../assets/brand/autocrank-icon.svg");
pub const KATEX_JS: &[u8] = include_bytes!("../../assets/vendor/katex.min.js");
pub const KATEX_CSS: &[u8] = include_bytes!("../../assets/vendor/katex.min.css");
pub const KATEX_AUTORENDER_JS: &[u8] = include_bytes!("../../assets/vendor/auto-render.min.js");

pub const APP_JS_FILES: &[(&str, &str)] = &[
    ("boot.js", include_str!("../../assets/js/boot.js")),
    (
        "appearance.js",
        include_str!("../../assets/js/appearance.js"),
    ),
    ("dom.js", include_str!("../../assets/js/dom.js")),
    ("core.js", include_str!("../../assets/js/core.js")),
    ("nav.js", include_str!("../../assets/js/nav.js")),
    (
        "textarea-ac.js",
        include_str!("../../assets/js/textarea-ac.js"),
    ),
    (
        "md-highlight.js",
        include_str!("../../assets/js/md-highlight.js"),
    ),
    ("md-editor.js", include_str!("../../assets/js/md-editor.js")),
    (
        "card-modal.js",
        include_str!("../../assets/js/card-modal.js"),
    ),
    (
        "card-modal-editor.js",
        include_str!("../../assets/js/card-modal-editor.js"),
    ),
    (
        "referee-modal.js",
        include_str!("../../assets/js/referee-modal.js"),
    ),
    (
        "swarm-strip.js",
        include_str!("../../assets/js/swarm-strip.js"),
    ),
    ("cook-pan.js", include_str!("../../assets/js/cook-pan.js")),
    ("board.js", include_str!("../../assets/js/board.js")),
    (
        "board-multithread.js",
        include_str!("../../assets/js/board-multithread.js"),
    ),
    (
        "board-swarm.js",
        include_str!("../../assets/js/board-swarm.js"),
    ),
    ("ledger.js", include_str!("../../assets/js/ledger.js")),
    ("library.js", include_str!("../../assets/js/library.js")),
    (
        "library-reader.js",
        include_str!("../../assets/js/library-reader.js"),
    ),
    (
        "manuscript-editor.js",
        include_str!("../../assets/js/manuscript-editor.js"),
    ),
    (
        "manuscript.js",
        include_str!("../../assets/js/manuscript.js"),
    ),
    (
        "manuscript-audit.js",
        include_str!("../../assets/js/manuscript-audit.js"),
    ),
    ("notes.js", include_str!("../../assets/js/notes.js")),
    ("settings.js", include_str!("../../assets/js/settings.js")),
    ("sync.js", include_str!("../../assets/js/sync.js")),
];

pub fn app_js(name: &str) -> Option<&'static str> {
    APP_JS_FILES
        .iter()
        .find_map(|(k, src)| (*k == name).then_some(*src))
}

pub const KATEX_FONT_NAMES: &[&str] = &[
    "KaTeX_AMS-Regular.woff2",
    "KaTeX_Caligraphic-Bold.woff2",
    "KaTeX_Caligraphic-Regular.woff2",
    "KaTeX_Fraktur-Bold.woff2",
    "KaTeX_Fraktur-Regular.woff2",
    "KaTeX_Main-BoldItalic.woff2",
    "KaTeX_Main-Bold.woff2",
    "KaTeX_Main-Italic.woff2",
    "KaTeX_Main-Regular.woff2",
    "KaTeX_Math-BoldItalic.woff2",
    "KaTeX_Math-Italic.woff2",
    "KaTeX_SansSerif-Bold.woff2",
    "KaTeX_SansSerif-Italic.woff2",
    "KaTeX_SansSerif-Regular.woff2",
    "KaTeX_Script-Regular.woff2",
    "KaTeX_Size1-Regular.woff2",
    "KaTeX_Size2-Regular.woff2",
    "KaTeX_Size3-Regular.woff2",
    "KaTeX_Size4-Regular.woff2",
    "KaTeX_Typewriter-Regular.woff2",
];

pub fn katex_font(name: &str) -> Option<&'static [u8]> {
    match name {
        "KaTeX_AMS-Regular.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_AMS-Regular.woff2"
        )),
        "KaTeX_Caligraphic-Bold.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Caligraphic-Bold.woff2"
        )),
        "KaTeX_Caligraphic-Regular.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Caligraphic-Regular.woff2"
        )),
        "KaTeX_Fraktur-Bold.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Fraktur-Bold.woff2"
        )),
        "KaTeX_Fraktur-Regular.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Fraktur-Regular.woff2"
        )),
        "KaTeX_Main-BoldItalic.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Main-BoldItalic.woff2"
        )),
        "KaTeX_Main-Bold.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Main-Bold.woff2"
        )),
        "KaTeX_Main-Italic.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Main-Italic.woff2"
        )),
        "KaTeX_Main-Regular.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Main-Regular.woff2"
        )),
        "KaTeX_Math-BoldItalic.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Math-BoldItalic.woff2"
        )),
        "KaTeX_Math-Italic.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Math-Italic.woff2"
        )),
        "KaTeX_SansSerif-Bold.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_SansSerif-Bold.woff2"
        )),
        "KaTeX_SansSerif-Italic.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_SansSerif-Italic.woff2"
        )),
        "KaTeX_SansSerif-Regular.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_SansSerif-Regular.woff2"
        )),
        "KaTeX_Script-Regular.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Script-Regular.woff2"
        )),
        "KaTeX_Size1-Regular.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Size1-Regular.woff2"
        )),
        "KaTeX_Size2-Regular.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Size2-Regular.woff2"
        )),
        "KaTeX_Size3-Regular.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Size3-Regular.woff2"
        )),
        "KaTeX_Size4-Regular.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Size4-Regular.woff2"
        )),
        "KaTeX_Typewriter-Regular.woff2" => Some(include_bytes!(
            "../../assets/vendor/fonts/KaTeX_Typewriter-Regular.woff2"
        )),
        _ => None,
    }
}

// ---------- Static vendored assets ----------

const VENDOR_CACHE: &str = "public, max-age=86400";
const IMMUTABLE_CACHE: &str = "public, max-age=31536000, immutable";

pub fn app_css_version() -> &'static str {
    static VER: OnceLock<String> = OnceLock::new();
    VER.get_or_init(|| crate::merkle::sha256_bytes(APP_CSS.as_bytes())[..16].to_string())
}

pub fn app_css_url(mode: AccessMode) -> String {
    if mode.is_static_export() {
        "/assets/app.css".to_string()
    } else {
        format!("/assets/app.css?v={}", app_css_version())
    }
}

fn app_js_versions() -> &'static std::collections::BTreeMap<&'static str, String> {
    static VERS: OnceLock<std::collections::BTreeMap<&'static str, String>> = OnceLock::new();
    VERS.get_or_init(|| {
        APP_JS_FILES
            .iter()
            .map(|(name, src)| {
                let h = crate::merkle::sha256_bytes(src.as_bytes());
                (*name, h[..16].to_string())
            })
            .collect()
    })
}

pub fn app_js_version(name: &str) -> Option<&'static str> {
    app_js_versions().get(name).map(String::as_str)
}

pub fn shell_head_assets(mode: AccessMode, active_tab: &str) -> (&'static str, String, String) {
    let needs_katex = !matches!(active_tab, "stats" | "settings");
    let katex_css = if needs_katex {
        "\n  <link rel=\"stylesheet\" href=\"/assets/katex.min.css\" />"
    } else {
        ""
    };
    let mut vendor = String::new();
    if needs_katex {
        vendor.push_str("\n  <script src=\"/assets/katex.min.js\" defer></script>\n  <script src=\"/assets/auto-render.min.js\" defer></script>");
    }
    let names: &[&str] = if mode.is_static_export() {
        &[]
    } else if mode.is_read_only() {
        &["card-modal.js"]
    } else if active_tab == "settings" {
        &[
            "textarea-ac.js",
            "md-highlight.js",
            "md-editor.js",
            "card-modal.js",
            "card-modal-editor.js",
            "swarm-strip.js",
            "cook-pan.js",
            "settings.js",
        ]
    } else {
        &[
            "textarea-ac.js",
            "md-highlight.js",
            "md-editor.js",
            "card-modal.js",
            "card-modal-editor.js",
            "swarm-strip.js",
            "cook-pan.js",
        ]
    };
    let extra = names
        .iter()
        .map(|n| {
            format!(
                "\n  <script src=\"{}\" defer></script>",
                app_js_url(n, mode)
            )
        })
        .collect();
    (katex_css, vendor, extra)
}

pub fn app_js_url(name: &str, mode: AccessMode) -> String {
    if !mode.is_static_export()
        && let Some(ver) = app_js_version(name)
    {
        return format!("/assets/js/{name}?v={ver}");
    }
    format!("/assets/js/{name}")
}

/// Stamp content-hashed `?v=<sha16>` query params on `<script src="/assets/js/...">` tags in
/// live server mode while keeping static export URLs bare for offline link rewriting.
pub fn stamp_versioned_app_js_tags(html: &str, mode: AccessMode) -> String {
    const PREFIX: &str = r#"src="/assets/js/"#;
    if mode.is_static_export() || !html.contains(PREFIX) {
        return html.to_string();
    }
    let versions = app_js_versions();
    let mut out = String::with_capacity(html.len() + 128);
    let mut rest = html;
    while let Some(pos) = rest.find(PREFIX) {
        out.push_str(&rest[..pos + PREFIX.len()]);
        rest = &rest[pos + PREFIX.len()..];
        if let Some(q) = rest.find('"') {
            let name = &rest[..q];
            if let Some(ver) = versions.get(name) {
                out.push_str(name);
                out.push_str("?v=");
                out.push_str(ver);
                out.push('"');
                rest = &rest[q + 1..];
                continue;
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(debug_assertions)]
fn dev_assets_dir() -> Option<std::path::PathBuf> {
    let raw = std::env::var_os("AUTOCRANK_DEV_ASSETS")?;
    if raw.is_empty() {
        return None;
    }
    let dir = std::path::PathBuf::from(raw);
    dir.is_dir().then_some(dir)
}

#[cfg(debug_assertions)]
fn read_dev_asset(dir: &std::path::Path, rel: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(rel)).ok()
}

pub(super) async fn serve_app_css(
    Query(q): Query<AssetVersionQuery>,
    headers: HeaderMap,
) -> Response {
    #[cfg(debug_assertions)]
    if let Some(dir) = dev_assets_dir()
        && let Some(body) = read_dev_asset(&dir, "app.css")
    {
        return (
            [
                (header::CONTENT_TYPE, "text/css; charset=utf-8"),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response();
    }
    let ver = app_css_version();
    let etag = format!("\"{ver}\"");
    let cache = if q.v.as_deref() == Some(ver) {
        IMMUTABLE_CACHE
    } else {
        "public, no-cache"
    };
    let mut hdrs = HeaderMap::new();
    hdrs.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    if let Ok(v) = HeaderValue::from_str(&etag) {
        hdrs.insert(header::ETAG, v);
    }
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|inm| super::types::etag_matches(inm, &etag))
    {
        return (StatusCode::NOT_MODIFIED, hdrs).into_response();
    }
    hdrs.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/css; charset=utf-8"),
    );
    (hdrs, APP_CSS).into_response()
}

pub(super) async fn serve_app_js(
    AxPath(name): AxPath<String>,
    Query(q): Query<AssetVersionQuery>,
    headers: HeaderMap,
) -> Response {
    let Some(src) = app_js(&name) else {
        return (StatusCode::NOT_FOUND, "script not found").into_response();
    };
    #[cfg(debug_assertions)]
    if let Some(dir) = dev_assets_dir()
        && let Some(body) = read_dev_asset(&dir, &format!("js/{name}"))
    {
        return (
            [
                (
                    header::CONTENT_TYPE,
                    "application/javascript; charset=utf-8",
                ),
                (header::CACHE_CONTROL, "no-store"),
            ],
            body,
        )
            .into_response();
    }
    let ver = app_js_version(name.as_str());
    let cache = if ver.is_some() && q.v.as_deref() == ver {
        IMMUTABLE_CACHE
    } else {
        "public, no-cache"
    };
    let mut hdrs = HeaderMap::new();
    hdrs.insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    if let Some(ver_str) = ver {
        let etag = format!("\"{ver_str}\"");
        if let Ok(v) = HeaderValue::from_str(&etag) {
            hdrs.insert(header::ETAG, v);
        }
        if headers
            .get(header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|inm| super::types::etag_matches(inm, &etag))
        {
            return (StatusCode::NOT_MODIFIED, hdrs).into_response();
        }
    }
    hdrs.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/javascript; charset=utf-8"),
    );
    (hdrs, src).into_response()
}
pub(super) async fn serve_favicon_svg() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, VENDOR_CACHE),
        ],
        FAVICON_SVG,
    )
}
pub(super) async fn serve_favicon_png() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, VENDOR_CACHE),
        ],
        FAVICON_PNG,
    )
}
pub(super) async fn serve_apple_touch_icon() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/png"),
            (header::CACHE_CONTROL, VENDOR_CACHE),
        ],
        APPLE_TOUCH_ICON,
    )
}
pub(super) async fn serve_icon_svg() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, VENDOR_CACHE),
        ],
        ICON_SVG,
    )
}
pub(super) async fn serve_katex_js() -> impl IntoResponse {
    (
        [
            (
                header::CONTENT_TYPE,
                "application/javascript; charset=utf-8",
            ),
            (header::CACHE_CONTROL, VENDOR_CACHE),
        ],
        KATEX_JS,
    )
}
pub(super) async fn serve_katex_css() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/css; charset=utf-8"),
            (header::CACHE_CONTROL, VENDOR_CACHE),
        ],
        KATEX_CSS,
    )
}
pub(super) async fn serve_katex_autorender() -> impl IntoResponse {
    (
        [
            (
                header::CONTENT_TYPE,
                "application/javascript; charset=utf-8",
            ),
            (header::CACHE_CONTROL, VENDOR_CACHE),
        ],
        KATEX_AUTORENDER_JS,
    )
}
pub(super) async fn serve_katex_font(AxPath(name): AxPath<String>) -> Response {
    match katex_font(&name) {
        Some(bytes) => (
            [
                (header::CONTENT_TYPE, "font/woff2"),
                (header::CACHE_CONTROL, VENDOR_CACHE),
            ],
            bytes,
        )
            .into_response(),
        None => (StatusCode::NOT_FOUND, "font not found").into_response(),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(debug_assertions)]
    #[test]
    fn dev_asset_fallback_reads_known_files_and_allowlist_blocks_traversal() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("app.css"), "/* dev css */").unwrap();
        std::fs::create_dir_all(dir.path().join("js")).unwrap();
        std::fs::write(dir.path().join("js/core.js"), "// dev core").unwrap();
        assert_eq!(
            super::read_dev_asset(dir.path(), "app.css").as_deref(),
            Some("/* dev css */")
        );
        assert_eq!(
            super::read_dev_asset(dir.path(), "js/core.js").as_deref(),
            Some("// dev core")
        );
        assert!(super::read_dev_asset(dir.path(), "missing.css").is_none());
        assert!(super::app_js("../Cargo.toml").is_none());
        assert!(super::app_js("js/core.js").is_none());
        assert!(super::app_js("core.js").is_some());
    }
}
