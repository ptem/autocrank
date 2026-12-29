use super::model::{PaperManifest, manuscript_dir};
use super::render::escape_tex_title_preserving_math;
use crate::library::parse_source_ref;
use crate::model::{ClaimDoc, LibrarySource};
use crate::workspace::{Workspace, atomic_write_bytes};
use anyhow::Result;
use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;

fn escape_bib_text(raw: &str) -> String {
    let escaped = escape_tex_title_preserving_math(raw, false);
    crate::bibtex::balance_bibtex_braces(&escaped)
        .trim()
        .to_string()
}

fn escape_bib_raw(raw: &str) -> String {
    // BibTeX counts literal `{` and `}` even when preceded by `\`, so percent-encode them
    // inside URL/DOI/arXiv values instead of writing `\{` / `\}`.
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '{' => out.push_str("%7B"),
            '}' => out.push_str("%7D"),
            '\r' | '\n' => out.push(' '),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out.trim().to_string()
}

fn sanitize_parsed_bib_entry(raw: &str, reject_unsafe_tex: bool) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let entries = crate::bibtex::parse_bibtex(trimmed).ok()?;
    let entry = entries.first()?;
    if reject_unsafe_tex
        && entry
            .fields
            .values()
            .any(|v| crate::tex_scan::find_unsafe_tex_macro_primitive(v).is_some())
    {
        return None;
    }
    Some(crate::bibtex::format_bibtex_entry_safe(
        &entry.entry_type,
        &entry.cite_key,
        &entry.fields,
    ))
}

fn synthesize_bibtex_entry(sid: &str, src: &LibrarySource) -> String {
    let mut lines = Vec::new();
    let entry_type = match src.kind {
        Some(crate::model::SourceKind::Book) => "book",
        Some(crate::model::SourceKind::Paper) => "article",
        _ => "misc",
    };
    lines.push(format!("@{entry_type}{{{sid},"));
    let title = if src.citation.trim().is_empty() {
        escape_bib_text(sid)
    } else {
        escape_bib_text(&src.citation)
    };
    lines.push(format!("  title = {{{title}}},"));
    if let Some(ref doi) = src.doi
        && !doi.trim().is_empty()
    {
        lines.push(format!("  doi = {{{}}},", escape_bib_raw(doi)));
    }
    if let Some(ref arxiv) = src.arxiv_id
        && !arxiv.trim().is_empty()
    {
        lines.push(format!("  eprint = {{{}}},", escape_bib_raw(arxiv)));
        lines.push("  archivePrefix = {arXiv},".to_string());
    }
    if let Some(ref url) = src.url
        && !url.trim().is_empty()
    {
        lines.push(format!(
            "  howpublished = {{\\url{{{}}}}},",
            escape_bib_raw(url)
        ));
    }
    lines.push("}".to_string());
    lines.join("\n")
}

fn render_spool_bib_entry(ws: &Workspace, mount: &str) -> Option<String> {
    let m = ws.spools.get_mount(mount)?;
    if let Ok(Some(reader)) = crate::spool::open_mounted_spool(&ws.spools, mount) {
        let mf = reader.manifest();
        if let Some(ref bib) = mf.bibtex
            && let Some(safe) = sanitize_parsed_bib_entry(bib, true)
        {
            return Some(safe);
        }
        let key = mf.effective_cite_key();
        let title = mf
            .citation
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .filter(|s| crate::tex_scan::find_unsafe_tex_macro_primitive(s).is_none())
            .map(escape_bib_text)
            .unwrap_or_else(|| escape_bib_text(&format!("{} ({})", m.pack_name, m.version)));
        let mut lines = vec![format!("@misc{{{key},"), format!("  title = {{{title}}},")];
        if let Some(url) = m
            .sources
            .first()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            lines.push(format!(
                "  howpublished = {{\\url{{{}}}}},",
                escape_bib_raw(url)
            ));
        }
        lines.push("}".to_string());
        return Some(lines.join("\n"));
    }
    let key = format!("spool-{}", m.pack_name);
    let title = escape_bib_text(&format!("{} ({})", m.pack_name, m.version));
    Some(format!("@misc{{{key},\n  title = {{{title}}},\n}}"))
}

pub(crate) fn render_bib_for_sources_and_spools(
    ws: &Workspace,
    source_ids: &BTreeSet<String>,
    spool_mounts: &BTreeSet<String>,
) -> (String, usize) {
    let mut chunks: Vec<String> = Vec::new();
    for sid in source_ids {
        let Some(src) = ws.library.index.sources.get(sid) else {
            continue;
        };
        if let Some(ref bib) = src.bibtex
            && !bib.trim().is_empty()
        {
            let has_preamble = crate::bibtex::bibtex_has_preamble_directive(bib);
            let parsed_ok = !has_preamble
                && crate::tex_scan::find_unsafe_tex_macro_primitive(bib).is_none()
                && crate::bibtex::parse_bibtex(bib)
                    .ok()
                    .filter(|v| v.len() == 1)
                    .and_then(|v| v.into_iter().next())
                    .is_some_and(|e| {
                        e.fields
                            .values()
                            .all(|val| crate::bibtex::balance_bibtex_braces(val) == *val)
                    });
            if parsed_ok {
                chunks.push(bib.trim().to_string());
            } else if let Some(safe) = sanitize_parsed_bib_entry(bib, true) {
                chunks.push(safe);
            } else {
                chunks.push(synthesize_bibtex_entry(sid, src));
            }
        } else {
            chunks.push(synthesize_bibtex_entry(sid, src));
        }
    }
    for mount in spool_mounts {
        if let Some(entry) = render_spool_bib_entry(ws, mount) {
            chunks.push(entry);
        }
    }
    let mut content = String::from(
        "% Auto-generated by autocrank from library/index.toml and spools.toml. Do not edit by hand.\n",
    );
    if !chunks.is_empty() {
        content.push('\n');
        content.push_str(&chunks.join("\n\n"));
        content.push('\n');
    }
    (content, chunks.len())
}

pub(super) fn collect_card_bib_sources(
    ws: &Workspace,
    card: &ClaimDoc,
    source_ids: &mut BTreeSet<String>,
    spool_mounts: &mut BTreeSet<String>,
) {
    for raw_dep in &card.frontmatter.deps {
        if let Some((mount, _)) = crate::identifiers::parse_spool_ref(raw_dep)
            && ws.spools.get_mount(mount).is_some()
        {
            spool_mounts.insert(mount.to_string());
        }
    }
    for raw_src in &card.frontmatter.sources {
        if let Some((mount, _)) = crate::identifiers::parse_spool_ref(raw_src) {
            if ws.spools.get_mount(mount).is_some() {
                spool_mounts.insert(mount.to_string());
            }
            continue;
        }
        let (sid, _) = parse_source_ref(raw_src);
        if ws.library.index.sources.contains_key(sid) {
            source_ids.insert(sid.to_string());
        }
    }
    if let Some(ref ae) = card.frontmatter.audited_excerpt {
        let (sid, _) = parse_source_ref(ae);
        if ws.library.index.sources.contains_key(sid) {
            source_ids.insert(sid.to_string());
        }
    }
}

pub(super) fn collect_cited_bib_sources(
    ws: &Workspace,
    cited_low: &BTreeSet<String>,
    source_ids: &mut BTreeSet<String>,
    spool_mounts: &mut BTreeSet<String>,
) {
    if cited_low.is_empty() {
        return;
    }
    let lib_key_map = super::citations::build_library_cite_key_map(ws);
    for key_low in cited_low {
        if let Some(sids) = lib_key_map.get(key_low) {
            source_ids.extend(sids.iter().cloned());
        }
    }
    let (spool_key_map, _) = super::citations::build_spool_cite_key_map(ws);
    for key_low in cited_low {
        if let Some(mounts) = spool_key_map.get(key_low) {
            spool_mounts.extend(mounts.iter().cloned());
        }
    }
}

/// Export deterministic `manuscripts/<slug>/references.bib` from `library/index.toml` for all
/// sources cited by placed cards or referenced in `paper.tex` / `paper.typ`.
pub fn export_manuscript_bib(
    ws: &Workspace,
    slug: &str,
    manifest: &PaperManifest,
) -> Result<(PathBuf, usize)> {
    let dir = manuscript_dir(&ws.root, slug)?;
    let mut source_ids: BTreeSet<String> = BTreeSet::new();
    let mut spool_mounts: BTreeSet<String> = BTreeSet::new();

    // 1. Collect sources and spools linked by placed cards and any attached `backing` helper cards.
    let mut card_refs: Vec<String> = manifest
        .placed_cards()
        .into_iter()
        .map(|(c, _, _, _)| c)
        .collect();
    card_refs.extend(manifest.backing_cards());
    for card_ref in card_refs {
        if let Some((th, cid)) = card_ref.split_once('/')
            && let Some(td) = ws.threads.get(th)
            && let Some(card) = td.claims.get(cid)
        {
            collect_card_bib_sources(ws, card, &mut source_ids, &mut spool_mounts);
        }
    }

    // 2. Also include any library source or spool parsed from `\cite{...}` / `@key` commands.
    let src_path = dir.join(manifest.engine.source_filename());
    if let Ok(raw_doc) = fs::read_to_string(&src_path) {
        let is_typst = manifest.engine == super::model::ManuscriptEngine::Typst;
        let parsed_keys: BTreeSet<String> =
            super::citations::extract_document_cite_keys(&raw_doc, is_typst)
                .into_iter()
                .map(|(_, k)| k.to_ascii_lowercase())
                .collect();
        collect_cited_bib_sources(ws, &parsed_keys, &mut source_ids, &mut spool_mounts);
    }

    let (content, count) = render_bib_for_sources_and_spools(ws, &source_ids, &spool_mounts);
    let bib_path = dir.join("references.bib");
    atomic_write_bytes(&bib_path, content.as_bytes())?;
    Ok((bib_path, count))
}
