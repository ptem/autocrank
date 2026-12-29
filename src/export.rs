use crate::drivers::DriversFile;
use crate::graph::GraphScope;
use crate::markdown::{escape_html, note_file_slug, rewrite_html_links};
use crate::merkle::evaluate_workspace;
use crate::web::assets;
use crate::web::views::{
    LibraryExportCatalog, LibraryViewOpts, ManuscriptViewOpts, NotesViewReq, PageChrome,
    render_graph_page, render_ledger_page, render_library_page_with_catalog,
    render_manuscript_page, render_notes_workbench, render_static_card_page,
};
use crate::workspace::{Workspace, safe_join};
use anyhow::{Result, bail};
use std::fs;
use std::path::Path;

#[derive(Debug, Default)]
pub struct ExportStats {
    pub pages: usize,
    pub assets: usize,
    pub pdfs: usize,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct ExportOptions {
    pub include_pdfs: bool,
    pub include_notes: bool,
    pub allow_unsafe_html_figures: bool,
}

/// Test convenience wrapper for exporting without raw Markdown notes (`include_notes = false`).
#[cfg(test)]
pub fn export_static_site(root: &Path, out_dir: &Path, include_pdfs: bool) -> Result<ExportStats> {
    export_static_site_with_opts(
        root,
        out_dir,
        ExportOptions {
            include_pdfs,
            include_notes: false,
            allow_unsafe_html_figures: false,
        },
    )
}

/// Export a self-contained static read-only HTML bundle with explicit opt-in flags for
/// library PDFs (`include_pdfs`), raw Markdown notes + `notes/figures/*` (`include_notes`),
/// and raw unwrapped HTML figures (`allow_unsafe_html_figures`).
pub fn export_static_site_with_opts(
    root: &Path,
    out_dir: &Path,
    opts: ExportOptions,
) -> Result<ExportStats> {
    let ExportOptions {
        include_pdfs,
        include_notes,
        allow_unsafe_html_figures,
    } = opts;
    let ws = Workspace::load(root)?;
    let Some(first_slug) = crate::workspace_ops::default_landing_thread_slug(&ws) else {
        bail!("workspace has no threads to export");
    };
    let active_thread = &ws.threads[&first_slug];

    fs::create_dir_all(out_dir)?;
    let mut stats = ExportStats::default();
    let chrome = PageChrome::static_export_with_notes(include_pdfs, include_notes);
    let drivers = DriversFile::default();

    // 1. Write bundled offline CSS/JS/brand/KaTeX fonts
    write_assets(out_dir, &mut stats)?;

    // 2. Render every thread (index redirect, every card, board, ledger, notes)
    let ws_eval = evaluate_workspace(&ws);
    for (slug, td) in &ws.threads {
        let thread_index_html = render_static_redirect_page(
            &format!("{} — autocrank", td.config.title),
            "graph/index.html",
            "../../assets/app.css",
        );
        let thread_index_dir = out_dir.join("t").join(slug);
        fs::create_dir_all(&thread_index_dir)?;
        fs::write(thread_index_dir.join("index.html"), thread_index_html)?;
        stats.pages += 1;

        for cid in td.claims.keys() {
            let html = render_static_card_page(&ws, td, &ws_eval, cid, chrome.clone());
            write_page_opts(
                out_dir,
                &format!("t/{slug}/c/{cid}"),
                &html,
                !include_notes,
                &mut stats,
            )?;
        }

        let graph_html = render_graph_page(
            &ws,
            td,
            &ws_eval,
            GraphScope::Thread(slug),
            None,
            chrome.clone(),
        );
        write_page_opts(
            out_dir,
            &format!("t/{slug}/graph"),
            &graph_html,
            !include_notes,
            &mut stats,
        )?;

        let ledger_html = render_ledger_page(&ws, td, None, None, chrome.clone());
        write_page_opts(
            out_dir,
            &format!("t/{slug}/ledger"),
            &ledger_html,
            !include_notes,
            &mut stats,
        )?;

        if include_notes {
            let notes_default_html = render_notes_workbench(NotesViewReq {
                ws: &ws,
                td,
                ws_eval: &ws_eval,
                drivers: &drivers,
                selected_file: None,
                flash: None,
                flash_err: None,
                active_job: None,
                chrome: chrome.clone(),
            });
            write_page(
                out_dir,
                &format!("t/{slug}/notes"),
                &notes_default_html,
                &mut stats,
            )?;
            copy_thread_note_figures(td, out_dir, slug, allow_unsafe_html_figures, &mut stats)?;
        }

        for n in &td.notes {
            if !include_notes && !n.is_manuscript() {
                continue;
            }
            let nh = render_notes_workbench(NotesViewReq {
                ws: &ws,
                td,
                ws_eval: &ws_eval,
                drivers: &drivers,
                selected_file: Some(&n.slug),
                flash: None,
                flash_err: None,
                active_job: None,
                chrome: chrome.clone(),
            });
            let ns = note_file_slug(&n.slug);
            write_page_opts(
                out_dir,
                &format!("t/{slug}/notes/{ns}"),
                &nh,
                !include_notes,
                &mut stats,
            )?;
        }

        // Copy thread-authored PDFs (compiled notes/*.pdf, card pdf_file/proof_file PDFs; legacy external PDFs only when include_pdfs)
        copy_thread_pdfs(&ws.root, td, out_dir, slug, include_pdfs, &mut stats)?;
    }

    // 3. Render workspace-wide Crank Board + library index, sources, and excerpts
    let ws_graph_html = render_graph_page(
        &ws,
        active_thread,
        &ws_eval,
        GraphScope::Workspace,
        None,
        chrome.clone(),
    );
    write_page(out_dir, "graph", &ws_graph_html, &mut stats)?;
    let pm_html =
        crate::web::views::render_project_map_page(&ws, active_thread, &ws_eval, chrome.clone());
    write_page(out_dir, "graph/map", &pm_html, &mut stats)?;

    let lib_catalog =
        LibraryExportCatalog::build_with_eval(&ws, &ws_eval, active_thread, chrome.mode);
    let lib_snapshot_js = format!(
        "window.__AUTOCRANK_LIB_SNAPSHOT = {};\n",
        crate::web::types::json_for_script(&lib_catalog.base_snapshot)
    );
    fs::write(
        out_dir.join("assets").join("library-snapshot.js"),
        lib_snapshot_js,
    )?;
    stats.assets += 1;
    let lib_index_html = render_library_page_with_catalog(
        &ws,
        active_thread,
        LibraryViewOpts {
            static_depth: 1,
            ..Default::default()
        },
        &lib_catalog,
        chrome.clone(),
    );
    write_page(out_dir, "library", &lib_index_html, &mut stats)?;

    for (sid, src) in &ws.library.index.sources {
        if !crate::workspace::is_valid_slug(sid) {
            bail!("refusing to export invalid library source id `{sid}`");
        }
        let src_html = render_library_page_with_catalog(
            &ws,
            active_thread,
            LibraryViewOpts {
                selected_source: Some(sid.as_str()),
                static_depth: 2,
                ..Default::default()
            },
            &lib_catalog,
            chrome.clone(),
        );
        write_page(out_dir, &format!("library/{sid}"), &src_html, &mut stats)?;

        if let Some(ex_map) = ws.library.excerpts.get(sid) {
            for ex_slug in ex_map.keys() {
                let ex_html = render_library_page_with_catalog(
                    &ws,
                    active_thread,
                    LibraryViewOpts {
                        selected_source: Some(sid.as_str()),
                        selected_excerpt: Some(ex_slug.as_str()),
                        static_depth: 4,
                        ..Default::default()
                    },
                    &lib_catalog,
                    chrome.clone(),
                );
                write_page(
                    out_dir,
                    &format!("library/{sid}/e/{ex_slug}"),
                    &ex_html,
                    &mut stats,
                )?;
            }
        }

        if include_pdfs
            && let Ok(src_pdf) = crate::library::resolve_local_pdf_blob(&ws.root, sid, src)
        {
            let pdf_out_dir = out_dir.join("library").join("pdf");
            fs::create_dir_all(&pdf_out_dir)?;
            let dest = safe_join(&pdf_out_dir, &format!("{sid}.pdf"))?;
            fs::copy(&src_pdf, &dest)?;
            stats.pdfs += 1;
        }
    }

    // 3b. Render workspace-wide Manuscripts index + individual manuscript pages and compiled PDFs
    let ms_summaries = crate::manuscript::list_manuscripts(&ws.root)?;
    let mut first_ms_html: Option<String> = None;

    for summary in &ms_summaries {
        if !crate::workspace::is_valid_slug(&summary.slug) {
            bail!(
                "refusing to export invalid manuscript slug `{}`",
                summary.slug
            );
        }
        let ms_html = render_manuscript_page(
            &ws,
            active_thread,
            &ws_eval,
            &drivers,
            ManuscriptViewOpts {
                active_slug: Some(summary.slug.as_str()),
                active_job: None,
                msg: None,
                err: None,
                history: None,
                precomputed_insp: None,
            },
            chrome.clone(),
        );
        write_page(
            out_dir,
            &format!("manuscript/{}", summary.slug),
            &ms_html,
            &mut stats,
        )?;
        if first_ms_html.is_none() {
            first_ms_html = Some(ms_html);
        }
        let pdf_src = crate::manuscript::manuscript_dir(&ws.root, &summary.slug)?.join("paper.pdf");
        if is_regular_pdf_file(&pdf_src) {
            let pdf_out_dir = safe_join(out_dir, &format!("manuscript/{}", summary.slug))?;
            fs::create_dir_all(&pdf_out_dir)?;
            fs::copy(&pdf_src, pdf_out_dir.join("paper.pdf"))?;
            stats.pdfs += 1;
        }
    }

    let ms_index_html = first_ms_html.unwrap_or_else(|| {
        render_manuscript_page(
            &ws,
            active_thread,
            &ws_eval,
            &drivers,
            ManuscriptViewOpts {
                active_slug: None,
                active_job: None,
                msg: None,
                err: None,
                history: None,
                precomputed_insp: None,
            },
            chrome.clone(),
        )
    });
    write_page(out_dir, "manuscript", &ms_index_html, &mut stats)?;

    // 4. Write root index.html redirecting to the first thread's Board
    let target_raw = format!("t/{first_slug}/graph/index.html");
    let root_html = render_static_redirect_page(
        &format!("{} — autocrank", ws.config.name),
        &target_raw,
        "assets/app.css",
    );
    fs::write(out_dir.join("index.html"), root_html)?;
    stats.pages += 1;

    Ok(stats)
}

fn render_static_redirect_page(title: &str, target_raw: &str, css_href: &str) -> String {
    let target = escape_html(target_raw);
    let title_esc = escape_html(title);
    let css_esc = escape_html(css_href);
    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta http-equiv="refresh" content="0; url={target}" />
  <title>{title_esc}</title>
  <link rel="stylesheet" href="{css_esc}" />
</head>
<body style="padding:36px">
  <p>Opening <a href="{target}">{title_esc}</a>&hellip;</p>
</body>
</html>
"#
    )
}

fn write_assets(out_dir: &Path, stats: &mut ExportStats) -> Result<()> {
    let assets_dir = out_dir.join("assets");
    let fonts_dir = assets_dir.join("fonts");
    let js_dir = assets_dir.join("js");
    fs::create_dir_all(&fonts_dir)?;
    fs::create_dir_all(&js_dir)?;

    let files: &[(&str, &[u8])] = &[
        ("favicon.svg", assets::FAVICON_SVG),
        ("apple-touch-icon.png", assets::APPLE_TOUCH_ICON),
        ("assets/favicon-32.png", assets::FAVICON_PNG),
        ("assets/app.css", assets::APP_CSS.as_bytes()),
        ("assets/katex.min.js", assets::KATEX_JS),
        ("assets/katex.min.css", assets::KATEX_CSS),
        ("assets/auto-render.min.js", assets::KATEX_AUTORENDER_JS),
    ];
    for (rel, bytes) in files {
        fs::write(out_dir.join(rel), bytes)?;
        stats.assets += 1;
    }
    const EDIT_ONLY_JS: &[&str] = &[
        "textarea-ac.js",
        "md-highlight.js",
        "md-editor.js",
        "card-modal.js",
        "card-modal-editor.js",
        "swarm-strip.js",
        "cook-pan.js",
        "board-swarm.js",
        "settings.js",
        "sync.js",
    ];
    for (name, src) in assets::APP_JS_FILES {
        if EDIT_ONLY_JS.contains(name) {
            continue;
        }
        fs::write(js_dir.join(name), src.as_bytes())?;
        stats.assets += 1;
    }
    for font in assets::KATEX_FONT_NAMES {
        if let Some(bytes) = assets::katex_font(font) {
            fs::write(fonts_dir.join(font), bytes)?;
            stats.assets += 1;
        }
    }
    Ok(())
}

fn copy_thread_pdfs(
    ws_root: &Path,
    td: &crate::workspace::ThreadData,
    out_dir: &Path,
    slug: &str,
    include_pdfs: bool,
    stats: &mut ExportStats,
) -> Result<()> {
    let mut copied = std::collections::BTreeSet::new();
    let pdf_out_root = out_dir.join("t").join(slug).join("pdf");
    let mut copy_one = |rel_raw: &str| -> Result<()> {
        let clean = rel_raw.trim_start_matches('/').replace('\\', "/");
        if clean.is_empty()
            || !Path::new(&clean)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
        {
            return Ok(());
        }
        let resolved = safe_join(&td.dir, &clean)
            .ok()
            .filter(|p| is_regular_pdf_file(p))
            .or_else(|| {
                safe_join(ws_root, &clean)
                    .ok()
                    .filter(|p| is_regular_pdf_file(p))
            });
        let Some(src_path) = resolved else {
            return Ok(());
        };
        if !copied.insert(clean.clone()) {
            return Ok(());
        }
        fs::create_dir_all(&pdf_out_root)?;
        let dest = safe_join(&pdf_out_root, &clean)?;
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&src_path, &dest)?;
        stats.pdfs += 1;
        Ok(())
    };

    let notes_dir = td.dir.join("notes");
    if notes_dir.is_dir() {
        for entry in fs::read_dir(&notes_dir)?.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.is_file() && p.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) {
                let Some(name) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                    continue;
                };
                copy_one(&format!("notes/{name}"))?;
            }
        }
    }

    for doc in td.claims.values() {
        if let Some(ref pf_pdf) = doc.frontmatter.pdf_file {
            copy_one(pf_pdf)?;
        } else if let Some(ref pf) = doc.frontmatter.proof_file {
            let phys = crate::proof_file::proof_file_path_str(Some(&td.dir), pf);
            if Path::new(phys)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("tex") || e.eq_ignore_ascii_case("typ"))
            {
                let rel_pdf = Path::new(phys)
                    .with_extension("pdf")
                    .to_string_lossy()
                    .to_string();
                copy_one(&rel_pdf)?;
            }
        }
    }

    if include_pdfs {
        for src in td.sources.sources.values() {
            if let Some(ref rel) = src.path {
                copy_one(rel)?;
            }
        }
    }

    Ok(())
}

const EXPORTED_FIG_META_CSP: &str = r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; font-src data:; connect-src 'none'; frame-src 'none'; object-src 'none'; form-action 'none'; base-uri 'none'">"#;
const EXPORTED_PAGE_META_CSP: &str = r#"<meta http-equiv="Content-Security-Policy" content="default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; frame-src 'self'; object-src 'self'; base-uri 'self'; form-action 'none'">"#;
const MAX_EXPORT_FIGURE_WALK_DEPTH: usize = 32;

fn is_regular_pdf_file(path: &Path) -> bool {
    use std::io::Read;
    let Ok(md) = fs::symlink_metadata(path) else {
        return false;
    };
    if md.file_type().is_symlink() || !md.is_file() {
        return false;
    }
    let Ok(mut f) = fs::File::open(path) else {
        return false;
    };
    let mut header = [0u8; 1024];
    let Ok(n) = f.read(&mut header) else {
        return false;
    };
    header[..n].windows(5).any(|w| w == b"%PDF-")
}

/// Inject `EXPORTED_FIG_META_CSP` strictly in the HTML document prologue (after optional BOM,
/// whitespace, comments, `<!DOCTYPE ...>`, `<html ...>`, and `<head ...>` using quote-aware tag
/// scanning) so no element (`<img>`, `<script>`, `<title><head></title>`, or `<head a=">">`) can
/// appear before the CSP meta tag or push it into `<body>`.
fn inject_figure_meta_csp(raw_html: &str) -> String {
    let mut pos = if raw_html.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let mut insert_at = pos;
    let mut seen_html = false;
    loop {
        let rem = &raw_html[pos..];
        let ws_len = rem.len() - rem.trim_start().len();
        pos += ws_len;
        let rem = &raw_html[pos..];
        if let Some(after_comment) = rem.strip_prefix("<!--") {
            if after_comment.starts_with('>') || after_comment.starts_with("->") {
                break;
            }
            let Some(end) = after_comment.find("-->") else {
                break;
            };
            if after_comment[..end].contains("--!>") {
                break;
            }
            pos += 4 + end + 3;
            continue;
        }
        if !rem.starts_with('<') {
            break;
        }
        let Some(gt_rel) = crate::fsutil::find_html_tag_end(&rem[1..]) else {
            break;
        };
        let tag_end = pos + 1 + gt_rel + 1;
        let inner = rem[1..1 + gt_rel].trim_start();
        let name_end = inner
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .unwrap_or(inner.len());
        let tag_name = inner[..name_end].to_ascii_lowercase();
        if tag_name == "!doctype" {
            pos = tag_end;
            insert_at = pos;
            continue;
        }
        if tag_name == "html" && !seen_html {
            seen_html = true;
            pos = tag_end;
            insert_at = pos;
            continue;
        }
        if tag_name == "head" {
            insert_at = tag_end;
            break;
        }
        break;
    }
    let mut out = String::with_capacity(raw_html.len() + EXPORTED_FIG_META_CSP.len() + 2);
    out.push_str(&raw_html[..insert_at]);
    out.push('\n');
    out.push_str(EXPORTED_FIG_META_CSP);
    out.push('\n');
    out.push_str(&raw_html[insert_at..]);
    out
}

/// Wrap an exported `.html` figure in a zero-script outer viewer containing a sandboxed opaque-origin
/// `<iframe sandbox="allow-scripts" referrerpolicy="no-referrer" srcdoc="...">` so direct top-level
/// navigation on a static host cannot execute figure JavaScript on the parent origin while offline
/// interactive figures keep working.
fn render_sandboxed_html_figure_wrapper(rel_str: &str, raw_html: &str) -> String {
    let title_esc = escape_html(rel_str);
    let inner_with_csp = inject_figure_meta_csp(raw_html);
    let inner_esc = escape_html(&inner_with_csp);
    format!(
        "<!doctype html>\n<html>\n<head>\n<meta charset=\"utf-8\">\n<title>{title_esc}</title>\n{EXPORTED_FIG_META_CSP}\n<style>html,body,iframe{{margin:0;padding:0;width:100%;height:100%;border:0;display:block;overflow:hidden}}</style>\n</head>\n<body>\n<iframe sandbox=\"allow-scripts\" referrerpolicy=\"no-referrer\" title=\"{title_esc}\" srcdoc=\"{inner_esc}\"></iframe>\n</body>\n</html>\n"
    )
}

fn copy_thread_note_figures(
    td: &crate::workspace::ThreadData,
    out_dir: &Path,
    slug: &str,
    allow_unsafe_html_figures: bool,
    stats: &mut ExportStats,
) -> Result<()> {
    let Ok(fig_dir) = crate::fsutil::verify_anchored_dir_chain(
        &td.ws_root,
        &format!("threads/{slug}/notes/figures"),
    ) else {
        return Ok(());
    };
    if !fig_dir.is_dir() {
        return Ok(());
    }
    let asset_root = out_dir.join("t").join(slug).join("notes/asset");
    copy_note_figures_rec(
        &fig_dir,
        &fig_dir,
        &asset_root,
        allow_unsafe_html_figures,
        0,
        stats,
    )
}

fn copy_note_figures_rec(
    base: &Path,
    dir: &Path,
    asset_root: &Path,
    allow_unsafe_html_figures: bool,
    depth: usize,
    stats: &mut ExportStats,
) -> Result<()> {
    if depth >= MAX_EXPORT_FIGURE_WALK_DEPTH {
        return Ok(());
    }
    let Ok(rd) = fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in rd.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let p = entry.path();
        if ft.is_dir() {
            copy_note_figures_rec(
                base,
                &p,
                asset_root,
                allow_unsafe_html_figures,
                depth + 1,
                stats,
            )?;
            continue;
        }
        let Ok(md) = fs::symlink_metadata(&p) else {
            continue;
        };
        if md.file_type().is_symlink() || !md.is_file() {
            continue;
        }
        let Ok(rel) = p.strip_prefix(base) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        let ext = p
            .extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .unwrap_or_default();
        if !matches!(ext.as_str(), "svg" | "png" | "html") {
            continue;
        }
        if md.len() > crate::fsutil::MAX_FIGURE_BYTES {
            eprintln!(
                "[export] skipping oversized figure `{rel_str}` ({} bytes > {} byte cap)",
                md.len(),
                crate::fsutil::MAX_FIGURE_BYTES
            );
            continue;
        }
        let Ok(raw_bytes) =
            crate::fsutil::read_regular_file_bounded(&p, crate::fsutil::MAX_FIGURE_BYTES)
        else {
            continue;
        };
        fs::create_dir_all(asset_root)?;
        let dst = safe_join(asset_root, &rel_str)?;
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent)?;
        }
        match ext.as_str() {
            "html" => {
                let raw = String::from_utf8_lossy(&raw_bytes);
                if let Some((line, url)) = crate::fsutil::find_blocked_external_resource(&raw) {
                    eprintln!(
                        "[export] skipping offline-policy-violating HTML figure `{rel_str}` (line {line}: external resource `{url}`)"
                    );
                    continue;
                }
                if allow_unsafe_html_figures {
                    eprintln!(
                        "[export] warning: exporting unwrapped HTML figure `{rel_str}` (--allow-unsafe-html-figures)"
                    );
                    fs::write(&dst, inject_figure_meta_csp(&raw))?;
                } else {
                    fs::write(&dst, render_sandboxed_html_figure_wrapper(&rel_str, &raw))?;
                }
            }
            "svg" => {
                let Ok(svg_text) = std::str::from_utf8(&raw_bytes) else {
                    eprintln!("[export] skipping non-UTF-8 SVG figure `{rel_str}`");
                    continue;
                };
                let cleaned_svg = crate::fsutil::strip_inert_svg_metadata(svg_text);
                if let Some(reason) = crate::fsutil::find_unsafe_static_svg(&cleaned_svg) {
                    eprintln!("[export] skipping unsafe static SVG figure `{rel_str}` ({reason})");
                    continue;
                }
                fs::write(&dst, cleaned_svg.as_bytes())?;
            }
            _ => {
                fs::write(&dst, &raw_bytes)?;
            }
        }
        stats.assets += 1;
    }
    Ok(())
}

fn strip_omitted_note_backlinks(html: &str) -> String {
    const PREFIX: &str = r#"<a class="wikilink wikilink-note" href=""#;
    if !html.contains(PREFIX) {
        return html.to_string();
    }
    let mut out = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(idx) = rest.find(PREFIX) {
        out.push_str(&rest[..idx]);
        let after = &rest[idx..];
        if let Some(gt) = after.find('>')
            && let Some(close) = after[gt + 1..].find("</a>")
        {
            out.push_str(&after[gt + 1..gt + 1 + close]);
            rest = &after[gt + 1 + close + 4..];
        } else {
            out.push_str(PREFIX);
            rest = &after[PREFIX.len()..];
        }
    }
    out.push_str(rest);
    out
}

fn write_page(
    out_dir: &Path,
    rel_dir: &str,
    raw_html: &str,
    stats: &mut ExportStats,
) -> Result<()> {
    write_page_opts(out_dir, rel_dir, raw_html, false, stats)
}

fn inject_static_page_meta_csp(html: &str) -> String {
    if html
        .to_ascii_lowercase()
        .contains("http-equiv=\"content-security-policy\"")
    {
        return html.to_string();
    }
    for marker in [
        "<meta charset=\"UTF-8\" />",
        "<meta charset=\"utf-8\" />",
        "<head>",
    ] {
        if let Some(pos) = html.find(marker) {
            let split = pos + marker.len();
            let mut out = String::with_capacity(html.len() + EXPORTED_PAGE_META_CSP.len() + 4);
            out.push_str(&html[..split]);
            out.push_str("\n  ");
            out.push_str(EXPORTED_PAGE_META_CSP);
            out.push_str(&html[split..]);
            return out;
        }
    }
    format!("{EXPORTED_PAGE_META_CSP}\n{html}")
}

fn write_page_opts(
    out_dir: &Path,
    rel_dir: &str,
    raw_html: &str,
    strip_note_links: bool,
    stats: &mut ExportStats,
) -> Result<()> {
    let clean_dir = rel_dir.trim_matches('/');
    let depth = if clean_dir.is_empty() {
        0
    } else {
        clean_dir.split('/').count()
    };
    let prepared = if strip_note_links {
        std::borrow::Cow::Owned(strip_omitted_note_backlinks(raw_html))
    } else {
        std::borrow::Cow::Borrowed(raw_html)
    };
    let rewritten = inject_static_page_meta_csp(&rewrite_html_links(&prepared, depth));
    let target_dir = if clean_dir.is_empty() {
        out_dir.to_path_buf()
    } else {
        safe_join(out_dir, clean_dir)?
    };
    fs::create_dir_all(&target_dir)?;
    fs::write(target_dir.join("index.html"), rewritten)?;
    stats.pages += 1;
    Ok(())
}

#[cfg(test)]
fn collect_html_files(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for e in fs::read_dir(dir).unwrap().filter_map(|x| x.ok()) {
        let p = e.path();
        if p.is_dir() {
            collect_html_files(&p, out);
        } else if p.extension().and_then(|s| s.to_str()) == Some("html") {
            out.push(p);
        }
    }
}

#[cfg(test)]
pub(crate) fn assert_static_export_valid(out_dir: &Path) {
    let mut html_files = Vec::new();
    collect_html_files(out_dir, &mut html_files);
    assert!(!html_files.is_empty(), "expected exported HTML pages");

    for f in html_files {
        let html = fs::read_to_string(&f).unwrap();
        let norm_path = f.to_string_lossy().replace('\\', "/");
        if norm_path.contains("/notes/asset/") {
            assert!(
                html.contains(r#"http-equiv="Content-Security-Policy""#)
                    && html.contains("default-src 'none'"),
                "exported note figure {} missing offline meta CSP",
                f.display()
            );
            assert!(
                html.contains(r#"sandbox="allow-scripts""#) && html.contains(r#"srcdoc=""#),
                "exported note figure {} must wrap raw figure HTML inside a sandboxed srcdoc iframe",
                f.display()
            );
            assert!(
                !html.to_ascii_lowercase().contains("<script"),
                "exported note figure wrapper {} must not contain outer <script> tags",
                f.display()
            );
            continue;
        }
        assert!(
            !html.to_ascii_lowercase().contains("method=\"post\""),
            "exported {} contains POST form",
            f.display()
        );
        assert!(
            !html.contains("/api/version"),
            "exported {} still references /api/version",
            f.display()
        );
        assert!(
            !html.contains("pollGlobalSwarm"),
            "exported {} still includes global /api/swarm/status poller",
            f.display()
        );
        let lower_html = html.to_ascii_lowercase();
        let mut srest = lower_html.as_str();
        while let Some(idx) = srest.find("<script") {
            let after = &srest[idx + "<script".len()..];
            let next_ch = after.as_bytes().first().copied();
            if matches!(next_ch, Some(b'>' | b' ' | b'\t' | b'\n' | b'\r' | b'/')) {
                let tag_end = after.find('>').unwrap_or(after.len());
                let attrs = &after[..tag_end];
                assert!(
                    attrs.contains("src=") || attrs.contains("type=\"application/json\""),
                    "exported {} contains executable inline <script{attrs}>",
                    f.display()
                );
            }
            srest = after;
        }
        if let Some(after) = html
            .split(r#"<script type="application/json" id="autocrank-shell-config">"#)
            .nth(1)
        {
            let raw = after.split("</script>").next().unwrap_or("");
            let cfg: serde_json::Value = serde_json::from_str(raw)
                .unwrap_or_else(|e| panic!("invalid shell config JSON in {}: {e}", f.display()));
            assert_eq!(
                cfg["liveSync"],
                serde_json::Value::Bool(false),
                "exported {} must disable liveSync",
                f.display()
            );
            assert_eq!(
                cfg["swarmPoll"],
                serde_json::Value::Bool(false),
                "exported {} must disable swarmPoll",
                f.display()
            );
        }

        let base = f.parent().unwrap();
        for pat in ["href=\"", "src=\"", "data-pdf-src=\""] {
            let mut rest = html.as_str();
            while let Some(idx) = rest.find(pat) {
                let after = &rest[idx + pat.len()..];
                let Some(end) = after.find('"') else {
                    break;
                };
                let url = &after[..end];
                rest = &after[end + 1..];
                if url.starts_with("http://")
                    || url.starts_with("https://")
                    || url.starts_with('#')
                    || url.starts_with("mailto:")
                {
                    continue;
                }
                assert!(
                    !url.starts_with('/'),
                    "unrewritten root-absolute link `{url}` in {}",
                    f.display()
                );
                let clean = url.split(['#', '?']).next().unwrap();
                let resolved = base.join(clean);
                assert!(
                    resolved.exists(),
                    "broken relative link `{url}` in {} -> {} missing",
                    f.display(),
                    resolved.display()
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{add_local_pdf, create_excerpt_with_body};
    use crate::model::{CardKind, ExcerptStatus, VerificationMode};
    use crate::workspace::{create_card, create_note, init_workspace};
    use tempfile::tempdir;

    #[test]
    fn static_export_resolves_every_internal_link_and_has_no_post_forms() {
        let dir = tempdir().unwrap();
        let out = tempdir().unwrap();
        init_workspace(dir.path(), "export-demo", "t1", VerificationMode::Hybrid).unwrap();
        create_card(dir.path(), "t1", "c1", "Main Lemma", CardKind::Claim).unwrap();
        create_card(
            dir.path(),
            "t1",
            "c2",
            "Follow-up Corollary",
            CardKind::Claim,
        )
        .unwrap();
        crate::workspace::create_dead_end_card(
            dir.path(),
            "t1",
            crate::workspace::DeadEndCardSpec {
                title: "Pruned Bound",
                approach: "Try direct elementary bound.",
                obstruction: "Fails on boundary case.",
                revisit_when: Some("Only if stronger constant holds"),
                deps: vec!["c1".into()],
                targets: vec!["c2".into()],
                explicit_slug: Some("dead-pruned"),
                notes: None,
            },
        )
        .unwrap();
        create_note(dir.path(), "t1", "draft.tex").unwrap();
        fs::write(
            dir.path().join("threads/t1/notes/draft.pdf"),
            b"%PDF-1.4\nfake",
        )
        .unwrap();

        let pdf_src = dir.path().join("src.pdf");
        fs::write(&pdf_src, b"%PDF-1.4\nfake").unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(add_local_pdf(
            dir.path(),
            &pdf_src,
            Some("Taylor Notes"),
            Some("taylor"),
            false,
        ))
        .unwrap();
        create_excerpt_with_body(
            dir.path(),
            "taylor",
            "Lemma 8.2",
            Some("83"),
            Some(83),
            ExcerptStatus::Verified,
            Some("Let $G$ be a group."),
        )
        .unwrap();
        // Exercise nLab-style wiki-links in exported card prose (card, excerpt, paper, broken, and math)
        let c2_path = dir.path().join("threads/t1/cards/c2.md");
        let c2_orig = fs::read_to_string(&c2_path).unwrap();
        fs::write(
            &c2_path,
            format!(
                "{c2_orig}\n\nUses [[c1]], [[c1|Main]], [[taylor#lemma-8-2]], [[taylor]], [[missing-target]], and $\\mathbb{{Z}}_p[[T]]$.\n"
            ),
        )
        .unwrap();

        // Include a Definition card to ensure static export omits live copy buttons on all kinds,
        // plus a card with a nested compiled TeX proof PDF outside `notes/` and one with an uncompiled TeX proof.
        crate::workspace::create_card(dir.path(), "t1", "d1", "Base Def", CardKind::Definition)
            .unwrap();
        fs::create_dir_all(dir.path().join("threads/t1/proofs")).unwrap();
        fs::write(
            dir.path().join("threads/t1/proofs/thm.tex"),
            "\\begin{document}Proof\\end{document}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/proofs/thm.pdf"),
            b"%PDF-1.4\nfake-nested",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/proofs/uncompiled.tex"),
            "\\begin{document}Draft\\end{document}\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/c-pdf.md"),
            "+++\ntitle = \"Nested Proof PDF\"\nproof_file = \"proofs/thm.tex#thm:main\"\n+++\n\n## Statement\n\nStatement.\n\n## Proof\n\nSee PDF.\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/c-nopdf.md"),
            "+++\ntitle = \"Uncompiled Proof\"\nproof_file = \"proofs/uncompiled.tex\"\n+++\n\n## Statement\n\nStatement.\n\n## Proof\n\nSee TeX.\n",
        )
        .unwrap();
        // Shared + thread-overridden convention containing wiki-links to verify exported Ledger JSON.
        crate::workspace::add_shared_convention(
            dir.path(),
            "lap",
            "$\\mathcal{L}$",
            "Shared Laplacian referencing [[c1]] and [[taylor#lemma-8-2]].",
            None,
            Some("Called $L$ in [[taylor]] §2".to_string()),
        )
        .unwrap();
        crate::workspace::add_convention(
            dir.path(),
            "t1",
            "lap",
            "$\\mathcal{L}_G$",
            "Normalized Laplacian used in [[c2]].",
            None,
            Some("See [[taylor#lemma-8-2]]".to_string()),
        )
        .unwrap();

        let stats = export_static_site(dir.path(), out.path(), true).unwrap();
        assert!(stats.pages >= 10);
        assert!(stats.assets >= 25);
        assert_eq!(stats.pdfs, 3);
        assert!(out.path().join("t/t1/pdf/proofs/thm.pdf").is_file());

        let c_pdf_exported =
            fs::read_to_string(out.path().join("t/t1/c/c-pdf/index.html")).unwrap();
        assert!(c_pdf_exported.contains("data-pdf-src=\"../../../../t/t1/pdf/proofs/thm.pdf#"));
        let c_nopdf_exported =
            fs::read_to_string(out.path().join("t/t1/c/c-nopdf/index.html")).unwrap();
        assert!(!c_nopdf_exported.contains("class=\"pdf-drawer\""));

        let ledger_exported =
            fs::read_to_string(out.path().join("t/t1/ledger/index.html")).unwrap();
        let json_marker = r#"<script type="application/json" id="conv-ledger-data">"#;
        let jstart = ledger_exported
            .find(json_marker)
            .expect("conv-ledger-data script missing")
            + json_marker.len();
        let jend = ledger_exported[jstart..]
            .find("</script>")
            .expect("closing script tag missing")
            + jstart;
        let payload: serde_json::Value =
            serde_json::from_str(&ledger_exported[jstart..jend]).unwrap();
        let lap_item = payload["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|it| it["key"].as_str() == Some("lap"))
            .expect("lap convention missing from exported ledger JSON");
        let ledger_dir = out.path().join("t/t1/ledger");
        for html_field in [
            lap_item["definition_html"].as_str().unwrap(),
            lap_item["source_notation_html"].as_str().unwrap(),
            lap_item["shadowed_shared"]["definition_html"]
                .as_str()
                .unwrap(),
            lap_item["shadowed_shared"]["source_notation_html"]
                .as_str()
                .unwrap(),
        ] {
            assert!(
                !html_field.contains("href=\"/"),
                "exported Ledger JSON leaked root-absolute link: {html_field}"
            );
            let mut rest = html_field;
            while let Some(idx) = rest.find("href=\"") {
                let after = &rest[idx + 6..];
                let end = after.find('"').unwrap();
                let rel = after[..end].split(['#', '?']).next().unwrap();
                assert!(
                    ledger_dir.join(rel).exists(),
                    "exported Ledger JSON relative link `{rel}` does not exist on disk"
                );
                rest = &after[end + 1..];
            }
        }

        let c2_exported = fs::read_to_string(out.path().join("t/t1/c/c2/index.html")).unwrap();
        assert!(c2_exported.contains("wikilink-card"));
        assert!(c2_exported.contains(">Main Lemma</a>"));
        assert!(c2_exported.contains(">Main</a>"));
        assert!(c2_exported.contains(">Lemma 8.2</a>"));
        assert!(c2_exported.contains("wikilink-broken"));
        assert!(c2_exported.contains("$\\mathbb{Z}_p[[T]]$"));
        assert!(!c2_exported.contains("/context-prompt"));
        assert!(!c2_exported.contains("/referee-prompt"));

        let d1_exported = fs::read_to_string(out.path().join("t/t1/c/d1/index.html")).unwrap();
        assert!(!d1_exported.contains("/context-prompt"));
        assert!(!d1_exported.contains("/referee-prompt"));

        assert_static_export_valid(out.path());
    }

    #[test]
    fn static_export_handles_pdf_named_thread_typst_notes_no_pdfs() {
        // 0-thread workspace fails cleanly.
        let empty = tempfile::tempdir().unwrap();
        init_workspace(empty.path(), "empty", "t1", VerificationMode::Informal).unwrap();
        fs::remove_dir_all(empty.path().join("threads/t1")).unwrap();
        let empty_out = tempfile::tempdir().unwrap();
        let empty_err = export_static_site(empty.path(), empty_out.path(), false)
            .unwrap_err()
            .to_string();
        assert!(empty_err.contains("no threads"), "got: {empty_err}");

        // 2-thread workspace where one thread is literally named `pdf`, with `.typ` manuscript,
        // compiled `notes/draft.pdf`, and a legacy thread-local external PDF in `sources.toml`.
        let dir = tempfile::tempdir().unwrap();
        init_workspace(dir.path(), "multi", "pdf", VerificationMode::Informal).unwrap();
        crate::workspace::create_thread(
            dir.path(),
            "other",
            "Other",
            "Other research question.",
            VerificationMode::Informal,
        )
        .unwrap();
        crate::workspace::create_card(dir.path(), "pdf", "c1", "PDF Thread Claim", CardKind::Claim)
            .unwrap();
        crate::workspace::create_card(
            dir.path(),
            "other",
            "c2",
            "Cross Thread Claim",
            CardKind::Claim,
        )
        .unwrap();
        let (typ_fname, _) = crate::workspace::create_note(dir.path(), "pdf", "draft.typ").unwrap();
        assert_eq!(typ_fname, "draft.typ");
        fs::write(
            dir.path().join("threads/pdf/notes/draft.pdf"),
            b"%PDF-1.4\ncompiled",
        )
        .unwrap();
        fs::create_dir_all(dir.path().join("threads/pdf/refs")).unwrap();
        fs::write(
            dir.path().join("threads/pdf/refs/external-book.pdf"),
            b"%PDF-1.4\nexternal",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/pdf/sources.toml"),
            "[sources.book]\ncitation = \"External Book\"\nprovenance = \"local_pdf\"\npath = \"refs/external-book.pdf\"\nref_note = \"Ch. 1\"\n",
        )
        .unwrap();
        assert!(
            Workspace::load(dir.path()).unwrap().threads["pdf"]
                .parse_errors
                .is_empty()
        );

        // With `include_pdfs = false`: compiled `notes/draft.pdf` IS exported, legacy external PDF is NOT,
        // thread `pdf` links rewrite to `/index.html`, and every relative link resolves on disk!
        let out_no_pdfs = tempfile::tempdir().unwrap();
        let stats_no = export_static_site(dir.path(), out_no_pdfs.path(), false).unwrap();
        assert_eq!(
            stats_no.pdfs, 1,
            "only compiled notes/draft.pdf should export"
        );
        assert!(
            out_no_pdfs
                .path()
                .join("t/pdf/pdf/notes/draft.pdf")
                .is_file()
        );
        assert!(
            !out_no_pdfs
                .path()
                .join("t/pdf/pdf/refs/external-book.pdf")
                .exists(),
            "legacy external PDF must not leak under include_pdfs = false"
        );
        assert!(
            out_no_pdfs
                .path()
                .join("t/pdf/notes/draft.typ/index.html")
                .is_file()
        );
        assert_static_export_valid(out_no_pdfs.path());

        // With `include_pdfs = true`: BOTH compiled PDF and legacy external PDF export cleanly.
        let out_with_pdfs = tempfile::tempdir().unwrap();
        let stats_yes = export_static_site(dir.path(), out_with_pdfs.path(), true).unwrap();
        assert_eq!(stats_yes.pdfs, 2);
        assert!(
            out_with_pdfs
                .path()
                .join("t/pdf/pdf/refs/external-book.pdf")
                .is_file()
        );
        assert_static_export_valid(out_with_pdfs.path());
    }

    #[test]
    fn static_export_excludes_raw_notes_by_default_and_includes_sandboxed_figures_with_flag() {
        let dir = tempfile::tempdir().unwrap();
        init_workspace(dir.path(), "lab-exp", "t1", VerificationMode::Informal).unwrap();
        create_card(dir.path(), "t1", "c1", "Promoted Claim", CardKind::Claim).unwrap();
        let c1_path = dir.path().join("threads/t1/cards/c1.md");
        let mut c1_raw = fs::read_to_string(&c1_path).unwrap();
        c1_raw.push_str("\n## Notes\n\nPromoted from `notes/scratch.md`.\n");
        fs::write(&c1_path, c1_raw).unwrap();

        fs::write(
            dir.path().join("threads/t1/notes/scratch.md"),
            "# Private scratch\n\n![Widget](figures/widget.html)\n![Plot](figures/plot.svg)\n",
        )
        .unwrap();
        create_note(dir.path(), "t1", "paper.tex").unwrap();
        fs::write(
            dir.path().join("threads/t1/notes/paper.pdf"),
            b"%PDF-1.4\ncompiled",
        )
        .unwrap();
        let fig_dir = dir.path().join("threads/t1/notes/figures");
        fs::create_dir_all(fig_dir.join("sub")).unwrap();
        fs::write(
            fig_dir.join("widget.html"),
            "<!doctype html><html><body><header><h1>W</h1></header><canvas></canvas></body></html>",
        )
        .unwrap();
        fs::write(
            fig_dir.join("plot.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
        )
        .unwrap();
        fs::write(
            fig_dir.join("sub/nested.svg"),
            "<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
        )
        .unwrap();
        let scripts_dir = dir.path().join("threads/t1/notes/scripts");
        fs::create_dir_all(&scripts_dir).unwrap();
        fs::write(scripts_dir.join("private.py"), "SECRET_MARKER_42 = True\n").unwrap();
        fs::write(
            dir.path().join("threads/t1/notes/explore-a.md"),
            "# Trail A\n\nBody.\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/notes/scratch.md"),
            "# Private scratch\n\n↳ Spawned trail: [explore-a.md](explore-a.md)\n\n![Widget](figures/widget.html)\n![Plot](figures/plot.svg)\n![Nested](figures/sub/nested.svg)\n",
        )
        .unwrap();

        // 1. Default export (`include_notes = false`): omits raw scratch.md, figures, and scripts,
        // keeps compiled paper.pdf + paper.tex, strips promoted note link cleanly.
        let out_default = tempfile::tempdir().unwrap();
        export_static_site_with_opts(dir.path(), out_default.path(), ExportOptions::default())
            .unwrap();
        assert!(
            !out_default
                .path()
                .join("t/t1/notes/scratch.md/index.html")
                .exists(),
            "raw scratch.md must be omitted by default"
        );
        assert!(
            !out_default
                .path()
                .join("t/t1/notes/asset/widget.html")
                .exists(),
            "notes/figures must be omitted by default"
        );
        assert!(
            out_default
                .path()
                .join("t/t1/pdf/notes/paper.pdf")
                .is_file(),
            "compiled notes/paper.pdf must remain exported by default"
        );
        let paper_html =
            fs::read_to_string(out_default.path().join("t/t1/notes/paper.tex/index.html")).unwrap();
        assert!(
            !paper_html.contains("SECRET_MARKER_42"),
            "default static export must not leak notes/scripts/* source into exported manuscript notes"
        );
        assert_static_export_valid(out_default.path());

        // 2. Opt-in `--include-notes`: exports scratch.md, copies nested figures, injects meta CSP
        //    outside `<header>`, and rewrites relative trail links cleanly.
        let out_notes = tempfile::tempdir().unwrap();
        export_static_site_with_opts(
            dir.path(),
            out_notes.path(),
            ExportOptions {
                include_pdfs: false,
                include_notes: true,
                allow_unsafe_html_figures: false,
            },
        )
        .unwrap();
        assert!(
            out_notes
                .path()
                .join("t/t1/notes/scratch.md/index.html")
                .is_file(),
            "scratch.md must export with --include-notes"
        );
        let exported_widget =
            fs::read_to_string(out_notes.path().join("t/t1/notes/asset/widget.html")).unwrap();
        assert!(exported_widget.contains(r#"http-equiv="Content-Security-Policy""#));
        assert!(exported_widget.contains(r#"sandbox="allow-scripts""#));
        assert!(exported_widget.contains(r#"srcdoc=""#));
        assert!(
            !exported_widget.to_ascii_lowercase().contains("<script"),
            "default wrapped figure must not contain unescaped outer <script> tags"
        );
        let notes_page =
            fs::read_to_string(out_notes.path().join("t/t1/notes/index.html")).unwrap();
        assert!(
            !notes_page.contains("lab-fig-open-raw"),
            "static export must omit raw Open link in Lab figure bench"
        );
        assert!(out_notes.path().join("t/t1/notes/asset/plot.svg").is_file());
        assert!(
            out_notes
                .path()
                .join("t/t1/notes/asset/sub/nested.svg")
                .is_file()
        );
        assert_static_export_valid(out_notes.path());

        // 3. Opt-in `--allow-unsafe-html-figures` exports raw unwrapped figure with meta CSP.
        let out_unsafe = tempfile::tempdir().unwrap();
        export_static_site_with_opts(
            dir.path(),
            out_unsafe.path(),
            ExportOptions {
                include_pdfs: false,
                include_notes: true,
                allow_unsafe_html_figures: true,
            },
        )
        .unwrap();
        let raw_widget =
            fs::read_to_string(out_unsafe.path().join("t/t1/notes/asset/widget.html")).unwrap();
        assert!(raw_widget.contains(r#"http-equiv="Content-Security-Policy""#));
        assert!(!raw_widget.contains(r#"srcdoc=""#));
        assert!(
            !raw_widget.contains("<header>\n<meta http-equiv=\"Content-Security-Policy\""),
            "meta CSP must not be injected inside <body><header>"
        );
    }

    #[test]
    fn inject_figure_meta_csp_ignores_comments_body_tags_and_quoted_gt() {
        let with_comment = "<!doctype html><!-- <head> --><html><head data-x=\">\"><title>T</title></head><body></body></html>";
        let injected = inject_figure_meta_csp(with_comment);
        let head_end = injected.find(r#"data-x=">">"#).unwrap() + r#"data-x=">">"#.len();
        let meta_pos = injected
            .find(r#"<meta http-equiv="Content-Security-Policy""#)
            .unwrap();
        assert!(
            meta_pos >= head_end,
            "meta CSP must land after real <head data-x=\">\">, got: {injected}"
        );
        assert!(
            !injected[..injected.find("-->").unwrap()].contains("Content-Security-Policy"),
            "must not inject inside HTML comment: {injected}"
        );

        let before_head_img = "<!doctype html><img src=\"https://evil.example/leak\"><head></head>";
        let injected2 = inject_figure_meta_csp(before_head_img);
        assert!(
            injected2.find("Content-Security-Policy").unwrap() < injected2.find("<img").unwrap(),
            "meta CSP must precede pre-<head> markup: {injected2}"
        );

        let title_head = "<title><head></title><p>hi</p>";
        let injected3 = inject_figure_meta_csp(title_head);
        assert!(
            injected3
                .trim_start()
                .starts_with(r#"<meta http-equiv="Content-Security-Policy""#),
            "must not inject inside <title><head>, got: {injected3}"
        );

        // HTML5 abruptly-closed (`<!-->`) and bang-closed (`--!>`) comments must not trick
        // the prologue scanner into injecting meta CSP after an implicit `<body>`.
        for tricky in [
            r#"<!doctype html><!--><img src="x"><!-- --><html><head></head></html>"#,
            r#"<!doctype html><!-- a --!><img src="x"><!-- --><html><head></head></html>"#,
        ] {
            let out = inject_figure_meta_csp(tricky);
            assert!(
                out.find("Content-Security-Policy").unwrap() < out.find("<img").unwrap(),
                "meta CSP must land before tricky HTML5 comment payload: {out}"
            );
        }
    }

    #[test]
    fn static_export_skips_unsafe_svg_blocked_html_and_non_pdf_files() {
        let dir = tempfile::tempdir().unwrap();
        init_workspace(dir.path(), "safety-exp", "t1", VerificationMode::Informal).unwrap();
        create_card(dir.path(), "t1", "c1", "Claim", CardKind::Claim).unwrap();
        let fig_dir = dir.path().join("threads/t1/notes/figures");
        fs::create_dir_all(&fig_dir).unwrap();
        fs::write(
            fig_dir.join("clean.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg"><rect width="5" height="5"/></svg>"#,
        )
        .unwrap();
        fs::write(
            fig_dir.join("xss.svg"),
            r#"<svg xmlns="http://www.w3.org/2000/svg" onload="alert(1)"></svg>"#,
        )
        .unwrap();
        fs::write(
            fig_dir.join("cdn.html"),
            r#"<!doctype html><html><body><script src="https://evil.example/a.js"></script></body></html>"#,
        )
        .unwrap();
        create_note(dir.path(), "t1", "draft.tex").unwrap();
        // Not a real PDF (missing %PDF- magic header)
        fs::write(
            dir.path().join("threads/t1/notes/draft.pdf"),
            b"<html>not pdf</html>",
        )
        .unwrap();

        let out = tempfile::tempdir().unwrap();
        let stats = export_static_site_with_opts(
            dir.path(),
            out.path(),
            ExportOptions {
                include_pdfs: false,
                include_notes: true,
                allow_unsafe_html_figures: false,
            },
        )
        .unwrap();
        assert_eq!(stats.pdfs, 0, "non-%PDF- file must not be exported as PDF");
        assert!(!out.path().join("t/t1/pdf/notes/draft.pdf").exists());
        assert!(out.path().join("t/t1/notes/asset/clean.svg").is_file());
        assert!(
            !out.path().join("t/t1/notes/asset/xss.svg").exists(),
            "unsafe SVG with inline event handler must be skipped"
        );
        assert!(
            !out.path().join("t/t1/notes/asset/cdn.html").exists(),
            "HTML figure with external script must be skipped"
        );
    }
}
