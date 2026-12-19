//! Canonical cross-page URL and query builders for the web workbench.
//!
//! All builders accept raw (non-HTML-escaped) slugs/paths and percent-encode query parameter
//! values so handlers (`Redirect::to`) and HTML views (applying `escape_html` at attribute
//! boundaries) share one route contract. Pass `None` for `thread` in static-export mode so
//! exported `file://` bundles omit `?t=...` query strings.

use crate::web::types::percent_encode_query;

pub(crate) fn card_url(thread: &str, card: &str) -> String {
    format!("/t/{thread}/c/{card}")
}

pub(crate) fn card_url_with_query(
    thread: &str,
    card: &str,
    query_key: &str,
    query_val: &str,
) -> String {
    format!(
        "/t/{thread}/c/{card}?{query_key}={}",
        percent_encode_query(query_val)
    )
}

pub(crate) fn with_wb_view_query(base: &str, filter: Option<&str>, inactive: bool) -> String {
    let mut extra = Vec::new();
    if let Some(f) = filter.filter(|s| !s.is_empty() && *s != "all")
        && !base.contains("filter=")
    {
        extra.push(format!("filter={}", percent_encode_query(f)));
    }
    if inactive && !base.contains("inactive=") {
        extra.push("inactive=1".to_string());
    }
    if extra.is_empty() {
        return base.to_string();
    }
    let sep = if base.contains('?') { '&' } else { '?' };
    format!("{base}{sep}{}", extra.join("&"))
}

pub(crate) fn thread_board_url(thread: &str) -> String {
    format!("/t/{thread}/graph")
}

pub(crate) fn active_threads_board_url() -> &'static str {
    "/graph"
}

pub(crate) fn project_map_url() -> &'static str {
    "/graph/map"
}

pub(crate) fn thread_ledger_url(thread: &str, anchor: Option<&str>) -> String {
    match anchor.filter(|a| !a.is_empty()) {
        Some(a) => format!("/t/{thread}/ledger#{a}"),
        None => format!("/t/{thread}/ledger"),
    }
}

pub(crate) fn thread_ledger_for_source_url(thread: &str, source: &str) -> String {
    format!("/t/{thread}/ledger?source={}", percent_encode_query(source))
}

pub(crate) fn thread_notes_url(thread: &str, file: Option<&str>) -> String {
    match file.filter(|f| !f.is_empty()) {
        Some(f) => format!("/t/{thread}/notes?file={}", percent_encode_query(f)),
        None => format!("/t/{thread}/notes"),
    }
}

pub(crate) fn library_source_url(source: &str, thread: Option<&str>) -> String {
    match thread.filter(|t| !t.is_empty()) {
        Some(t) => format!("/library/{source}?t={}", percent_encode_query(t)),
        None => format!("/library/{source}"),
    }
}

pub(crate) fn library_excerpt_url(source: &str, excerpt: &str, thread: Option<&str>) -> String {
    match thread.filter(|t| !t.is_empty()) {
        Some(t) => format!(
            "/library/{source}/e/{excerpt}?t={}",
            percent_encode_query(t)
        ),
        None => format!("/library/{source}/e/{excerpt}"),
    }
}

pub(crate) fn library_excerpt_url_with_opts(
    source: &str,
    excerpt: &str,
    thread: Option<&str>,
    tab: Option<&str>,
    from_card: Option<&str>,
) -> String {
    let mut params = Vec::new();
    if let Some(t) = thread.filter(|s| !s.is_empty()) {
        params.push(format!("t={}", percent_encode_query(t)));
    }
    if let Some(tb) = tab.filter(|s| !s.is_empty()) {
        params.push(format!("tab={}", percent_encode_query(tb)));
    }
    if let Some(fc) = from_card.filter(|s| !s.is_empty()) {
        params.push(format!("from={}", percent_encode_query(fc)));
    }
    if params.is_empty() {
        format!("/library/{source}/e/{excerpt}")
    } else {
        format!("/library/{source}/e/{excerpt}?{}", params.join("&"))
    }
}

pub(crate) fn manuscript_url(slug: Option<&str>, thread: Option<&str>) -> String {
    let base = match slug.filter(|s| !s.is_empty()) {
        Some(s) => format!("/manuscript/{s}"),
        None => "/manuscript".to_string(),
    };
    match thread.filter(|t| !t.is_empty()) {
        Some(t) => format!("{base}?t={}", percent_encode_query(t)),
        None => base,
    }
}
