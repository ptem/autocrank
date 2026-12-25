mod snapshot;
mod ssr;

pub use snapshot::{
    LibraryBootPayload, LibraryWorkspaceSnapshot, SourceDetailPayload, build_library_snapshot,
    build_library_snapshot_with_eval, build_source_detail,
};

use crate::markdown::rewrite_html_links;
use crate::web::types::{AccessMode, PageChrome};
use crate::workspace::{ThreadData, Workspace};
use std::cell::RefCell;
use std::collections::BTreeMap;

/// Reusable workspace-wide citation, snapshot, and per-source detail cache so
/// `export_static_site` computes each snapshot depth and source detail once instead of
/// `O(S + E)` times.
#[derive(Debug, Clone)]
pub struct LibraryExportCatalog {
    pub base_snapshot: LibraryWorkspaceSnapshot,
    depth_snapshots: RefCell<BTreeMap<usize, LibraryWorkspaceSnapshot>>,
    base_details: RefCell<BTreeMap<String, Option<SourceDetailPayload>>>,
    depth_details: RefCell<BTreeMap<(String, usize), Option<SourceDetailPayload>>>,
}

impl LibraryExportCatalog {
    pub fn build(ws: &Workspace, active_thread: &ThreadData, mode: AccessMode) -> Self {
        let base_snapshot = build_library_snapshot(ws, active_thread, mode, 0);
        Self {
            base_snapshot,
            depth_snapshots: RefCell::new(BTreeMap::new()),
            base_details: RefCell::new(BTreeMap::new()),
            depth_details: RefCell::new(BTreeMap::new()),
        }
    }

    pub fn snapshot_for_depth(&self, depth: usize) -> LibraryWorkspaceSnapshot {
        if depth == 0 {
            return self.base_snapshot.clone();
        }
        if let Some(hit) = self.depth_snapshots.borrow().get(&depth) {
            return hit.clone();
        }
        let mut snap = self.base_snapshot.clone();
        let prefix = "../".repeat(depth);
        snap.static_prefix = prefix.clone();
        for ms in &mut snap.manuscripts {
            ms.href = format!("{prefix}manuscript/{}/index.html", ms.slug);
        }
        for cv in &mut snap.conventions {
            cv.symbol_html = rewrite_html_links(&cv.symbol_html, depth);
            cv.definition_html = rewrite_html_links(&cv.definition_html, depth);
            cv.source_notation_html = cv
                .source_notation_html
                .as_deref()
                .map(|h| rewrite_html_links(h, depth));
            cv.ledger_href = format!(
                "{prefix}t/{}/ledger/index.html#shared-conv-{}",
                snap.active_thread, cv.key
            );
        }
        for src in &mut snap.sources {
            src.standing_assumptions_html = src
                .standing_assumptions_html
                .as_deref()
                .map(|h| rewrite_html_links(h, depth));
            for c in &mut src.used_by {
                c.href = format!("{prefix}t/{}/c/{}/index.html", c.thread, c.card);
            }
            for ex in &mut src.excerpts {
                ex.standing_assumptions_html = ex
                    .standing_assumptions_html
                    .as_deref()
                    .map(|h| rewrite_html_links(h, depth));
                for c in &mut ex.used_by {
                    c.href = format!("{prefix}t/{}/c/{}/index.html", c.thread, c.card);
                }
                for c in &mut ex.audited_by {
                    c.href = format!("{prefix}t/{}/c/{}/index.html", c.thread, c.card);
                }
            }
        }
        for sp in &mut snap.cited_spools {
            for c in &mut sp.used_by {
                c.href = format!("{prefix}t/{}/c/{}/index.html", c.thread, c.card);
            }
        }
        self.depth_snapshots
            .borrow_mut()
            .insert(depth, snap.clone());
        snap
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

pub fn render_library_page_cached(
    ws: &Workspace,
    active_thread: &ThreadData,
    opts: LibraryViewOpts<'_>,
    snapshot: LibraryWorkspaceSnapshot,
    precomputed_detail: Option<SourceDetailPayload>,
    chrome: PageChrome<'_>,
) -> String {
    render_library_page_inner(
        ws,
        active_thread,
        opts,
        snapshot,
        None,
        Some(precomputed_detail),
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
    let snapshot = catalog.snapshot_for_depth(opts.static_depth);
    render_library_page_inner(
        ws,
        active_thread,
        opts,
        snapshot,
        Some(catalog),
        None,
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
    snapshot: LibraryWorkspaceSnapshot,
    catalog: Option<&LibraryExportCatalog>,
    precomputed_detail: Option<Option<SourceDetailPayload>>,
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
    let initial_detail = match precomputed_detail {
        Some(det) => det,
        None => selected_source.as_deref().and_then(|sid| match catalog {
            Some(cat) => {
                cached_source_detail(cat, ws, active_thread, sid, chrome.mode, opts.static_depth)
            }
            None => build_source_detail(ws, active_thread, sid, chrome.mode, opts.static_depth),
        }),
    };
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
        snapshot,
        initial_detail,
    };
    ssr::render_library_html(ws, active_thread, &opts, &boot, chrome)
}
