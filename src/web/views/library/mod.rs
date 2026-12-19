mod meta;
mod snapshot;
mod ssr;

pub use snapshot::{
    LibraryBootPayload, LibraryExportCatalog, LibraryWorkspaceSnapshot, build_library_snapshot,
    build_library_snapshot_with_eval, build_source_detail,
};

use crate::web::state::PageChrome;
use crate::workspace::{ThreadData, Workspace};

#[derive(Debug, Default, Clone, Copy)]
pub struct LibraryViewOpts<'a> {
    pub selected_source: Option<&'a str>,
    pub selected_excerpt: Option<&'a str>,
    pub initial_tab: Option<&'a str>,
    pub from_card: Option<&'a str>,
    pub initial_page: Option<u32>,
    pub search_query: Option<&'a str>,
    pub flash: Option<&'a str>,
    pub flash_err: Option<&'a str>,
    pub static_depth: usize,
}

fn resolve_initial_tab(opts: &LibraryViewOpts<'_>) -> String {
    match opts
        .initial_tab
        .map(str::trim)
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("sources") => "sources".to_string(),
        Some("reader") => "reader".to_string(),
        Some("verify") => "verify".to_string(),
        _ => {
            if opts.selected_source.is_some() {
                "reader".to_string()
            } else {
                "sources".to_string()
            }
        }
    }
}

pub fn render_library_page(
    ws: &Workspace,
    active_thread: &ThreadData,
    opts: LibraryViewOpts<'_>,
    chrome: PageChrome<'_>,
) -> String {
    let snapshot = build_library_snapshot(ws, active_thread, chrome.mode, opts.static_depth);
    render_library_page_inner(ws, active_thread, opts, snapshot, chrome)
}

pub fn render_library_page_with_catalog(
    ws: &Workspace,
    active_thread: &ThreadData,
    opts: LibraryViewOpts<'_>,
    catalog: &LibraryExportCatalog,
    chrome: PageChrome<'_>,
) -> String {
    let snapshot = catalog.snapshot_for_depth(opts.static_depth);
    render_library_page_inner(ws, active_thread, opts, snapshot, chrome)
}

fn render_library_page_inner(
    ws: &Workspace,
    active_thread: &ThreadData,
    opts: LibraryViewOpts<'_>,
    snapshot: LibraryWorkspaceSnapshot,
    chrome: PageChrome<'_>,
) -> String {
    let selected_source = opts
        .selected_source
        .filter(|s| ws.library.index.sources.contains_key(*s))
        .map(str::to_string);
    let selected_excerpt = selected_source.as_deref().and_then(|sid| {
        opts.selected_excerpt
            .filter(|e| {
                ws.library
                    .excerpts
                    .get(sid)
                    .is_some_and(|m| m.contains_key(*e))
            })
            .map(str::to_string)
    });
    let initial_detail = selected_source.as_deref().and_then(|sid| {
        build_source_detail(ws, active_thread, sid, chrome.mode, opts.static_depth)
    });
    let initial_from = opts.from_card.and_then(|raw| {
        let (t, c) = raw.trim().split_once('/')?;
        (crate::workspace::is_valid_slug(t)
            && crate::workspace::is_valid_slug(c)
            && ws.card(t, c).is_some())
        .then(|| format!("{t}/{c}"))
    });
    let boot = LibraryBootPayload {
        initial_tab: resolve_initial_tab(&opts),
        selected_source,
        selected_excerpt,
        initial_from,
        initial_page: opts.initial_page,
        initial_query: opts
            .search_query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        flash: opts
            .flash
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        flash_err: opts
            .flash_err
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        snapshot,
        initial_detail,
    };
    ssr::render_library_html(ws, active_thread, &opts, &boot, chrome)
}
