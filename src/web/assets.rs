pub const APP_CSS: &str = include_str!("../../assets/app.css");
pub const FAVICON_SVG: &[u8] = include_bytes!("../../assets/brand/favicon.svg");
pub const FAVICON_PNG: &[u8] = include_bytes!("../../assets/brand/favicon-32.png");
pub const APPLE_TOUCH_ICON: &[u8] = include_bytes!("../../assets/brand/apple-touch-icon.png");
pub const WORDMARK_SVG: &[u8] = include_bytes!("../../assets/brand/autocrank-wordmark-compact.svg");
pub const ICON_SVG: &[u8] = include_bytes!("../../assets/brand/autocrank-icon.svg");
pub const BABEL_JPG: &[u8] = include_bytes!("../../assets/brand/babel.jpg");
pub const HTMX_JS: &[u8] = include_bytes!("../../assets/vendor/htmx.min.js");
pub const KATEX_JS: &[u8] = include_bytes!("../../assets/vendor/katex.min.js");
pub const KATEX_CSS: &[u8] = include_bytes!("../../assets/vendor/katex.min.css");
pub const KATEX_AUTORENDER_JS: &[u8] = include_bytes!("../../assets/vendor/auto-render.min.js");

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
