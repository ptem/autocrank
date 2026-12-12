use crate::drivers::DriversFile;
use crate::graph::GraphScope;
use crate::markdown::escape_html;
use crate::merkle::evaluate_workspace;
use crate::web::assets;
use crate::web::views::{
    PageChrome, render_claim_workbench, render_graph_page, render_ledger_page, render_library_page,
    render_notes_workbench,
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

fn note_file_slug(note_slug: &str) -> String {
    note_slug.replace(['/', '\\'], "__")
}

/// Export a self-contained static read-only HTML bundle that works both directly via
/// `file://.../index.html` and when hosted under any HTTP subpath (e.g. GitHub Pages).
pub fn export_static_site(root: &Path, out_dir: &Path, include_pdfs: bool) -> Result<ExportStats> {
    let ws = Workspace::load(root)?;
    let Some((first_slug, active_thread)) = ws.threads.iter().next() else {
        bail!("workspace has no threads to export");
    };

    fs::create_dir_all(out_dir)?;
    let mut stats = ExportStats::default();
    let chrome = PageChrome::static_export(include_pdfs);
    let drivers = DriversFile::default();

    // 1. Write bundled offline CSS/JS/brand/KaTeX fonts
    write_assets(out_dir, &mut stats)?;

    // 2. Render every thread (workbench index, every card, routes, ledger, notes)
    let ws_eval = evaluate_workspace(&ws);
    for (slug, td) in &ws.threads {
        let first_claim = td.default_card_id();

        let index_html = render_claim_workbench(
            &ws,
            td,
            &ws_eval,
            &drivers,
            first_claim,
            "all",
            false,
            None,
            None,
            None,
            chrome,
        );
        write_page(out_dir, &format!("t/{slug}"), &index_html, &mut stats)?;

        for cid in td.claims.keys() {
            let html = render_claim_workbench(
                &ws,
                td,
                &ws_eval,
                &drivers,
                Some(cid.as_str()),
                "all",
                false,
                None,
                None,
                None,
                chrome,
            );
            write_page(out_dir, &format!("t/{slug}/c/{cid}"), &html, &mut stats)?;
        }

        let graph_html =
            render_graph_page(&ws, td, &ws_eval, GraphScope::Thread(slug), None, chrome);
        write_page(out_dir, &format!("t/{slug}/graph"), &graph_html, &mut stats)?;

        let ledger_html = render_ledger_page(&ws, td, None, None, chrome);
        write_page(
            out_dir,
            &format!("t/{slug}/ledger"),
            &ledger_html,
            &mut stats,
        )?;

        let notes_default_html =
            render_notes_workbench(&ws, td, &ws_eval, &drivers, None, None, None, None, chrome);
        write_page(
            out_dir,
            &format!("t/{slug}/notes"),
            &notes_default_html,
            &mut stats,
        )?;

        for n in &td.notes {
            let nh = render_notes_workbench(
                &ws,
                td,
                &ws_eval,
                &drivers,
                Some(&n.slug),
                None,
                None,
                None,
                chrome,
            );
            let ns = note_file_slug(&n.slug);
            write_page(out_dir, &format!("t/{slug}/notes/{ns}"), &nh, &mut stats)?;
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
        chrome,
    );
    write_page(out_dir, "graph", &ws_graph_html, &mut stats)?;

    let lib_index_html = render_library_page(
        &ws,
        active_thread,
        None,
        None,
        None,
        None,
        None,
        None,
        chrome,
    );
    write_page(out_dir, "library", &lib_index_html, &mut stats)?;

    for (sid, src) in &ws.library.index.sources {
        if !crate::workspace::is_valid_slug(sid) {
            bail!("refusing to export invalid library source id `{sid}`");
        }
        let src_html = render_library_page(
            &ws,
            active_thread,
            Some(sid.as_str()),
            None,
            None,
            None,
            None,
            None,
            chrome,
        );
        write_page(out_dir, &format!("library/{sid}"), &src_html, &mut stats)?;

        if let Some(ex_map) = ws.library.excerpts.get(sid) {
            for ex_slug in ex_map.keys() {
                let ex_html = render_library_page(
                    &ws,
                    active_thread,
                    Some(sid.as_str()),
                    Some(ex_slug.as_str()),
                    None,
                    None,
                    None,
                    None,
                    chrome,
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

    // 4. Write root index.html redirecting to the first thread
    let target_raw = format!("t/{first_slug}/index.html");
    let target = escape_html(&target_raw);
    let target_js = crate::web::json_for_script(&target_raw);
    let root_html = format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <meta http-equiv="refresh" content="0; url={target}" />
  <title>{name} — autocrank</title>
  <link rel="stylesheet" href="assets/app.css" />
</head>
<body style="padding:36px">
  <p>Opening <a href="{target}">{name}</a>&hellip;</p>
  <script>location.replace({target_js});</script>
</body>
</html>
"#,
        name = escape_html(&ws.config.name),
    );
    fs::write(out_dir.join("index.html"), root_html)?;
    stats.pages += 1;

    Ok(stats)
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
        ("assets/wordmark.svg", assets::WORDMARK_SVG),
        ("assets/icon.svg", assets::ICON_SVG),
        ("assets/babel.jpg", assets::BABEL_JPG),
        ("assets/app.css", assets::APP_CSS.as_bytes()),
        ("assets/htmx.min.js", assets::HTMX_JS),
        ("assets/katex.min.js", assets::KATEX_JS),
        ("assets/katex.min.css", assets::KATEX_CSS),
        ("assets/auto-render.min.js", assets::KATEX_AUTORENDER_JS),
    ];
    for (rel, bytes) in files {
        fs::write(out_dir.join(rel), bytes)?;
        stats.assets += 1;
    }
    for (name, src) in assets::APP_JS_FILES {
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
            .filter(|p| p.is_file())
            .or_else(|| safe_join(ws_root, &clean).ok().filter(|p| p.is_file()));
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

fn write_page(
    out_dir: &Path,
    rel_dir: &str,
    raw_html: &str,
    stats: &mut ExportStats,
) -> Result<()> {
    let clean_dir = rel_dir.trim_matches('/');
    let depth = if clean_dir.is_empty() {
        0
    } else {
        clean_dir.split('/').count()
    };
    let rewritten = rewrite_html_links(raw_html, depth);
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

fn map_static_url(raw_url: &str, prefix: &str) -> Option<String> {
    if !raw_url.starts_with('/') || raw_url.starts_with("//") {
        return None;
    }
    let (before_frag, frag) = match raw_url.split_once('#') {
        Some((a, b)) => (a, format!("#{b}")),
        None => (raw_url, String::new()),
    };
    let (path, query) = match before_frag.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (before_frag, None),
    };

    if path.starts_with("/assets/") || path == "/favicon.svg" || path == "/apple-touch-icon.png" {
        return Some(format!("{prefix}{}{frag}", &path[1..]));
    }
    if path
        .strip_prefix("/t/")
        .and_then(|r| r.split_once('/'))
        .is_some_and(|(_, rest)| rest.starts_with("pdf/"))
    {
        return Some(format!("{prefix}{}{frag}", &path[1..]));
    }
    if let Some(sid) = path.strip_prefix("/library/pdf/") {
        return Some(format!("{prefix}library/pdf/{sid}.pdf{frag}"));
    }
    if path.starts_with("/t/") && path.ends_with("/notes") {
        if let Some(q) = query {
            for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
                if k == "file" && !v.is_empty() {
                    let ns = note_file_slug(&v);
                    return Some(format!("{prefix}{}/{ns}/index.html{frag}", &path[1..]));
                }
            }
        }
        return Some(format!("{prefix}{}/index.html{frag}", &path[1..]));
    }
    if path == "/" {
        return Some(format!("{prefix}index.html{frag}"));
    }
    let trimmed = path.trim_matches('/');
    Some(format!("{prefix}{trimmed}/index.html{frag}"))
}

/// Rewrite root-absolute `/...` links and the topbar thread selector into relative paths.
pub fn rewrite_html_links(html: &str, depth: usize) -> String {
    let prefix = "../".repeat(depth);
    let step1 = html.replace(
        r#"data-static-prefix="""#,
        &format!(r#"data-static-prefix="{prefix}""#),
    );

    let mut out = String::with_capacity(step1.len() + 256);
    let bytes = step1.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let matched = if step1[i..].starts_with("href=\"/") {
            Some("href=\"")
        } else if step1[i..].starts_with("src=\"/") {
            Some("src=\"")
        } else if step1[i..].starts_with("data-pdf-src=\"/") {
            Some("data-pdf-src=\"")
        } else {
            None
        };

        if let Some(attr) = matched {
            let val_start = i + attr.len();
            if let Some(rel_end) = step1[val_start..].find('"') {
                let val_end = val_start + rel_end;
                let raw_url = &step1[val_start..val_end];
                out.push_str(attr);
                if let Some(mapped) = map_static_url(raw_url, &prefix) {
                    out.push_str(&mapped);
                } else {
                    out.push_str(raw_url);
                }
                out.push('"');
                i = val_end + 1;
                continue;
            }
        }

        let Some(ch) = step1[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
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
    fn static_export_handles_pdf_named_thread_typst_notes_no_pdfs_and_map_static_url_edges() {
        // Direct unit tests for `map_static_url` edge cases (including thread literally named `pdf`).
        assert_eq!(
            map_static_url("/t/pdf/c/c1", "../../"),
            Some("../../t/pdf/c/c1/index.html".into())
        );
        assert_eq!(
            map_static_url("/t/pdf/graph", "../../"),
            Some("../../t/pdf/graph/index.html".into())
        );
        assert_eq!(
            map_static_url("/t/pdf/pdf/notes/paper.pdf#page=4", "../../"),
            Some("../../t/pdf/pdf/notes/paper.pdf#page=4".into())
        );
        assert_eq!(map_static_url("//cdn.example.com/app.js", "../"), None);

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
}
