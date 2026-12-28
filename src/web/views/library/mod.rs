mod snapshot;
mod ssr;

pub use snapshot::{
    LibraryWorkspaceSnapshot, SourceDetailPayload, build_library_snapshot_with_eval,
    build_source_detail,
};

use crate::markdown::rewrite_html_links;
use crate::merkle::WorkspaceEvaluation;
use crate::web::types::{AccessMode, PageChrome};
use crate::workspace::{ThreadData, Workspace};
use serde::Serialize;
use std::cell::RefCell;
use std::collections::BTreeMap;

/// Lightweight Library boot envelope serialized into `#autocrank-library-data`; the full
/// `snapshot` is either spliced from a cached escaped JSON buffer (live SSR) or loaded once via
/// `/assets/library-snapshot.js` (static export).
#[derive(Debug, Clone, Serialize)]
pub(super) struct LibraryBootMeta {
    pub initial_tab: String,
    pub selected_source: Option<String>,
    pub selected_excerpt: Option<String>,
    pub selected_spool_ref: Option<String>,
    pub initial_spool_mount: Option<String>,
    pub initial_from: Option<String>,
    pub initial_page: Option<u32>,
    pub initial_query: Option<String>,
    pub flash: Option<String>,
    pub flash_err: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub static_prefix: Option<String>,
    pub initial_detail: Option<SourceDetailPayload>,
}

/// Reusable workspace-wide citation, snapshot, and per-source detail cache so
/// `export_static_site` computes the base snapshot and each per-source detail once instead of
/// `O(S + E)` times.
#[derive(Debug, Clone)]
pub struct LibraryExportCatalog {
    pub base_snapshot: LibraryWorkspaceSnapshot,
    base_details: RefCell<BTreeMap<String, Option<SourceDetailPayload>>>,
    depth_details: RefCell<BTreeMap<(String, usize), Option<SourceDetailPayload>>>,
}

impl LibraryExportCatalog {
    pub fn build_with_eval(
        ws: &Workspace,
        ws_eval: &WorkspaceEvaluation,
        active_thread: &ThreadData,
        mode: AccessMode,
    ) -> Self {
        let base_snapshot = build_library_snapshot_with_eval(ws, ws_eval, active_thread, mode, 0);
        Self {
            base_snapshot,
            base_details: RefCell::new(BTreeMap::new()),
            depth_details: RefCell::new(BTreeMap::new()),
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct LibraryViewOpts<'a> {
    pub selected_source: Option<&'a str>,
    pub selected_excerpt: Option<&'a str>,
    pub selected_spool_ref: Option<&'a str>,
    pub initial_spool_mount: Option<&'a str>,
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
        Some("spools") => "spools".to_string(),
        _ => {
            if opts.selected_spool_ref.is_some() {
                "spools".to_string()
            } else if opts.selected_source.is_some() {
                "reader".to_string()
            } else {
                "sources".to_string()
            }
        }
    }
}

enum LibraryRenderSource<'a> {
    Live {
        snapshot: &'a LibraryWorkspaceSnapshot,
        escaped_json: &'a str,
        detail: Option<Box<SourceDetailPayload>>,
    },
    StaticCatalog(&'a LibraryExportCatalog),
}

pub fn render_library_page_cached(
    ws: &Workspace,
    active_thread: &ThreadData,
    opts: LibraryViewOpts<'_>,
    snapshot: &LibraryWorkspaceSnapshot,
    snapshot_json_escaped: &str,
    precomputed_detail: Option<SourceDetailPayload>,
    chrome: PageChrome<'_>,
) -> String {
    render_library_page_inner(
        ws,
        active_thread,
        opts,
        LibraryRenderSource::Live {
            snapshot,
            escaped_json: snapshot_json_escaped,
            detail: precomputed_detail.map(Box::new),
        },
        chrome,
    )
}

pub fn render_library_page_with_catalog(
    ws: &Workspace,
    active_thread: &ThreadData,
    opts: LibraryViewOpts<'_>,
    catalog: &LibraryExportCatalog,
    chrome: PageChrome<'_>,
) -> String {
    render_library_page_inner(
        ws,
        active_thread,
        opts,
        LibraryRenderSource::StaticCatalog(catalog),
        chrome,
    )
}

fn rewrite_source_detail_links(
    base: &SourceDetailPayload,
    active_thread: &str,
    depth: usize,
) -> SourceDetailPayload {
    let mut out = base.clone();
    if depth == 0 {
        return out;
    }
    if let Some(ref html) = out.transcript_html {
        out.transcript_html = Some(rewrite_html_links(html, depth));
    }
    for item in out.excerpts.values_mut() {
        item.verbatim_html = rewrite_html_links(&item.verbatim_html, depth);
        if !item.notes_html.is_empty() {
            item.notes_html = rewrite_html_links(&item.notes_html, depth);
        }
    }
    for nm in &mut out.notation_maps {
        nm.symbol_html = rewrite_html_links(&nm.symbol_html, depth);
        nm.expr_html = rewrite_html_links(&nm.expr_html, depth);
    }
    let pref = "../".repeat(depth);
    out.conventions_by_paper_href = if out.conventions_by_paper_href.contains("?source=") {
        format!(
            "{pref}t/{active_thread}/ledger/index.html?source={}",
            crate::web::types::percent_encode_query(&out.source_id)
        )
    } else {
        format!("{pref}t/{active_thread}/ledger/index.html")
    };
    out
}

fn cached_source_detail(
    catalog: &LibraryExportCatalog,
    ws: &Workspace,
    active_thread: &ThreadData,
    sid: &str,
    mode: AccessMode,
    static_depth: usize,
) -> Option<SourceDetailPayload> {
    let depth_key = (sid.to_string(), static_depth);
    if let Some(hit) = catalog.depth_details.borrow().get(&depth_key) {
        return hit.clone();
    }
    let base = {
        let mut base_map = catalog.base_details.borrow_mut();
        if let Some(existing) = base_map.get(sid) {
            existing.clone()
        } else {
            let built = build_source_detail(ws, active_thread, sid, mode, 0);
            base_map.insert(sid.to_string(), built.clone());
            built
        }
    };
    let adapted = base.map(|b| {
        if mode.is_static_export() && static_depth > 0 {
            rewrite_source_detail_links(&b, &active_thread.slug, static_depth)
        } else {
            b
        }
    });
    catalog
        .depth_details
        .borrow_mut()
        .insert(depth_key, adapted.clone());
    adapted
}

fn render_library_page_inner(
    ws: &Workspace,
    active_thread: &ThreadData,
    opts: LibraryViewOpts<'_>,
    source: LibraryRenderSource<'_>,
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
    let (snapshot, snapshot_json_escaped, initial_detail) = match source {
        LibraryRenderSource::Live {
            snapshot,
            escaped_json,
            detail,
        } => (snapshot, Some(escaped_json), detail.map(|b| *b)),
        LibraryRenderSource::StaticCatalog(cat) => {
            let det = selected_source.as_deref().and_then(|sid| {
                cached_source_detail(cat, ws, active_thread, sid, chrome.mode, opts.static_depth)
            });
            (&cat.base_snapshot, None, det)
        }
    };
    let initial_from = opts.from_card.and_then(|raw| {
        let (t, c) = raw.trim().split_once('/')?;
        (crate::workspace::is_valid_slug(t)
            && crate::workspace::is_valid_slug(c)
            && ws.card(t, c).is_some())
        .then(|| format!("{t}/{c}"))
    });
    let static_prefix = chrome
        .mode
        .is_static_export()
        .then(|| "../".repeat(opts.static_depth));
    let boot = LibraryBootMeta {
        initial_tab: resolve_initial_tab(&opts),
        selected_source,
        selected_excerpt,
        selected_spool_ref: opts
            .selected_spool_ref
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        initial_spool_mount: opts
            .initial_spool_mount
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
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
        static_prefix,
        initial_detail,
    };
    ssr::render_library_html(
        ws,
        active_thread,
        &opts,
        &boot,
        snapshot,
        snapshot_json_escaped,
        chrome,
    )
}
