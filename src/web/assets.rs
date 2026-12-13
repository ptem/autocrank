use axum::{
    extract::Path as AxPath,
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use std::sync::OnceLock;

pub const APP_CSS: &str = include_str!("../../assets/app.css");
pub const FAVICON_SVG: &[u8] = include_bytes!("../../assets/brand/favicon.svg");
pub const FAVICON_PNG: &[u8] = include_bytes!("../../assets/brand/favicon-32.png");
pub const APPLE_TOUCH_ICON: &[u8] = include_bytes!("../../assets/brand/apple-touch-icon.png");
pub const WORDMARK_SVG: &[u8] = include_bytes!("../../assets/brand/autocrank-wordmark-compact.svg");
pub const WORDMARK_SVG_STR: &str =
    include_str!("../../assets/brand/autocrank-wordmark-compact.svg");
pub const ICON_SVG: &[u8] = include_bytes!("../../assets/brand/autocrank-icon.svg");
pub const SPINNER_SVG: &[u8] = include_bytes!("../../assets/brand/autocrank-spinner.svg");
pub const SPINNER_COMPACT_SVG: &[u8] =
    include_bytes!("../../assets/brand/autocrank-spinner-compact.svg");
pub const SWARM_ICON_SVG: &[u8] = include_bytes!("../../assets/brand/autocrank-swarm-icon.svg");
pub const BABEL_JPG: &[u8] = include_bytes!("../../assets/brand/babel.jpg");
pub const HTMX_JS: &[u8] = include_bytes!("../../assets/vendor/htmx.min.js");
pub const KATEX_JS: &[u8] = include_bytes!("../../assets/vendor/katex.min.js");
pub const KATEX_CSS: &[u8] = include_bytes!("../../assets/vendor/katex.min.css");
pub const KATEX_AUTORENDER_JS: &[u8] = include_bytes!("../../assets/vendor/auto-render.min.js");

pub const APP_JS_FILES: &[(&str, &str)] = &[
    ("core.js", include_str!("../../assets/js/core.js")),
    ("nav.js", include_str!("../../assets/js/nav.js")),
    ("workbench.js", include_str!("../../assets/js/workbench.js")),
    (
        "swarm-strip.js",
        include_str!("../../assets/js/swarm-strip.js"),
    ),
    ("cook-pan.js", include_str!("../../assets/js/cook-pan.js")),
    (
        "board-layers.js",
        include_str!("../../assets/js/board-layers.js"),
    ),
    (
        "board-overlays.js",
        include_str!("../../assets/js/board-overlays.js"),
    ),
    ("board.js", include_str!("../../assets/js/board.js")),
    (
        "board-swarm-preflight.js",
        include_str!("../../assets/js/board-swarm-preflight.js"),
    ),
    (
        "board-swarm.js",
        include_str!("../../assets/js/board-swarm.js"),
    ),
    ("ledger.js", include_str!("../../assets/js/ledger.js")),
    ("library.js", include_str!("../../assets/js/library.js")),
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

fn app_css_etag() -> &'static str {
    static ETAG: OnceLock<String> = OnceLock::new();
    ETAG.get_or_init(|| {
        let h = crate::merkle::sha256_bytes(APP_CSS.as_bytes());
        format!("\"{}\"", &h[..16])
    })
}

pub(super) async fn serve_app_css(headers: HeaderMap) -> Response {
    let etag = app_css_etag();
    let mut hdrs = HeaderMap::new();
    hdrs.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, no-cache"),
    );
    if let Ok(v) = HeaderValue::from_str(etag) {
        hdrs.insert(header::ETAG, v);
    }
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|inm| super::http::etag_matches(inm, etag))
    {
        return (StatusCode::NOT_MODIFIED, hdrs).into_response();
    }
    hdrs.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/css; charset=utf-8"),
    );
    (hdrs, APP_CSS).into_response()
}

fn app_js_etags() -> &'static std::collections::BTreeMap<&'static str, String> {
    static ETAGS: OnceLock<std::collections::BTreeMap<&'static str, String>> = OnceLock::new();
    ETAGS.get_or_init(|| {
        APP_JS_FILES
            .iter()
            .map(|(name, src)| {
                let h = crate::merkle::sha256_bytes(src.as_bytes());
                (*name, format!("\"{}\"", &h[..16]))
            })
            .collect()
    })
}

pub(super) async fn serve_app_js(AxPath(name): AxPath<String>, headers: HeaderMap) -> Response {
    let Some(src) = app_js(&name) else {
        return (StatusCode::NOT_FOUND, "script not found").into_response();
    };
    let mut hdrs = HeaderMap::new();
    hdrs.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("public, no-cache"),
    );
    if let Some(etag) = app_js_etags().get(name.as_str()) {
        if let Ok(v) = HeaderValue::from_str(etag) {
            hdrs.insert(header::ETAG, v);
        }
        if headers
            .get(header::IF_NONE_MATCH)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|inm| super::http::etag_matches(inm, etag))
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
pub(super) async fn serve_wordmark_svg() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, VENDOR_CACHE),
        ],
        WORDMARK_SVG,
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
pub(super) async fn serve_spinner_svg() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, VENDOR_CACHE),
        ],
        SPINNER_SVG,
    )
}
pub(super) async fn serve_spinner_compact_svg() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, VENDOR_CACHE),
        ],
        SPINNER_COMPACT_SVG,
    )
}
pub(super) async fn serve_swarm_icon_svg() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, VENDOR_CACHE),
        ],
        SWARM_ICON_SVG,
    )
}
pub(super) async fn serve_babel_jpg() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, VENDOR_CACHE),
        ],
        BABEL_JPG,
    )
}
pub(super) async fn serve_htmx() -> impl IntoResponse {
    (
        [
            (
                header::CONTENT_TYPE,
                "application/javascript; charset=utf-8",
            ),
            (header::CACHE_CONTROL, VENDOR_CACHE),
        ],
        HTMX_JS,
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
