use super::{apply_source_metadata_overrides, print_source_scan_warnings};
use crate::identifiers::{normalize_arxiv_id, normalize_doi};
use crate::library::{
    ManualSourceOpts, PdfAddOptions, add_arxiv_source, add_doi_source,
    add_grouped_reference_excerpt, add_local_pdf_with_options, add_reference_source,
    add_url_pdf_with_options, attach_transcript, collect_pdf_files, import_bibtex_str,
    load_library, load_library_index_strict, parse_grouped_ref_target, save_library_index,
};
use crate::model::{SourceKind, SourceProvenance};
use anyhow::{Result, anyhow, bail};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub(super) struct SourceAddArgs {
    pub targets: Vec<String>,
    pub id: Option<String>,
    pub kind: Option<String>,
    pub citation: Option<String>,
    pub title: Option<String>,
    pub doi: Option<String>,
    pub url: Option<String>,
    pub identifier: Option<String>,
    pub note: Option<String>,
    pub transcript: Option<PathBuf>,
    pub symlink: bool,
    pub scanned: bool,
    pub unrefereed: bool,
}

async fn run_source_add_local_path(
    root: &Path,
    local_path: &Path,
    parsed_kind: Option<SourceKind>,
    args: &SourceAddArgs,
) -> Result<()> {
    if local_path.is_dir() {
        let pdfs = collect_pdf_files(&[local_path.to_path_buf()]);
        if pdfs.is_empty() {
            println!("No .pdf files found under {}", local_path.display());
            return Ok(());
        }
        let mut existing_shas: BTreeMap<String, String> = load_library(root)
            .index
            .sources
            .into_iter()
            .filter_map(|(s, src)| src.sha256.map(|h| (h, s)))
            .collect();
        for f in pdfs {
            if let Ok(bytes) = std::fs::read(&f) {
                let sha = crate::merkle::sha256_bytes(&bytes);
                if let Some(existing_slug) = existing_shas.get(&sha) {
                    println!(
                        "Skipped {} (already registered as `{existing_slug}`)",
                        f.display()
                    );
                    continue;
                }
                let (slug, entry) = add_local_pdf_with_options(
                    root,
                    &f,
                    &PdfAddOptions {
                        kind: parsed_kind,
                        use_symlink: args.symlink,
                        scanned: args.scanned,
                        unrefereed: args.unrefereed,
                        ..Default::default()
                    },
                )
                .await?;
                existing_shas.insert(sha, slug.clone());
                println!(
                    "Added local PDF `{slug}` [{}] — {}",
                    entry.provenance.label(),
                    entry.citation
                );
                print_source_scan_warnings(&slug, &entry.scan_flags);
            }
        }
    } else if local_path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("bib"))
    {
        let raw_bib = std::fs::read_to_string(local_path)?;
        if args.transcript.is_some()
            && crate::bibtex::parse_bibtex(&raw_bib).is_ok_and(|entries| entries.len() > 1)
        {
            bail!(
                "`--transcript` can only be used with a single-entry `.bib` file (attach transcripts individually via `autocrank source attach-transcript <id> <file>`)"
            );
        }
        let rep = import_bibtex_str(
            root,
            &raw_bib,
            args.id.as_deref(),
            args.citation.as_deref(),
            parsed_kind,
            args.unrefereed,
        )?;
        for (slug, entry) in &rep.added {
            let mut flags = entry.scan_flags.clone();
            if let Some(ref tr) = args.transcript {
                attach_transcript(root, slug, tr)?;
                if let Some(reloaded) = load_library(root).index.sources.get(slug) {
                    flags = reloaded.scan_flags.clone();
                }
            }
            println!(
                "Added BibTeX source `{slug}` [{}, {}] — {}",
                entry.effective_kind().label(),
                entry.provenance.label(),
                entry.citation
            );
            print_source_scan_warnings(slug, &flags);
        }
        for (key, reason) in &rep.skipped {
            println!("Skipped `{key}` ({reason})");
        }
    } else {
        let (slug, entry) = add_local_pdf_with_options(
            root,
            local_path,
            &PdfAddOptions {
                citation: args.citation.as_deref(),
                explicit_id: args.id.as_deref(),
                kind: parsed_kind,
                doi: args.doi.as_deref(),
                url: args.url.as_deref(),
                identifier: args.identifier.as_deref(),
                ref_note: args.note.as_deref(),
                use_symlink: args.symlink,
                scanned: args.scanned,
                unrefereed: args.unrefereed,
                transcript: args.transcript.as_deref(),
            },
        )
        .await?;
        println!(
            "Added local PDF `{slug}` [{}] — {}",
            entry.provenance.label(),
            entry.citation
        );
        print_source_scan_warnings(&slug, &entry.scan_flags);
    }
    Ok(())
}

pub(super) async fn run_source_add(root: &Path, args: SourceAddArgs) -> Result<()> {
    let parsed_kind = match args.kind.as_deref() {
        Some(raw) => Some(SourceKind::parse(raw).ok_or_else(|| {
            anyhow!(
                "unknown source kind `{raw}` (expected book, paper, notes, formal, reference, pdf, or arxiv)"
            )
        })?),
        None => None,
    };
    if args.targets.is_empty() {
        if let Some(ref cit) = args.citation {
            let (slug, entry) = add_reference_source(
                root,
                &ManualSourceOpts {
                    id: args.id.as_deref(),
                    kind: parsed_kind.unwrap_or(SourceKind::Reference),
                    citation: cit,
                    doi: args.doi.as_deref(),
                    url: args.url.as_deref(),
                    identifier: args.identifier.as_deref(),
                    ref_note: args.note.as_deref(),
                    bibtex: None,
                    unrefereed: args.unrefereed,
                    transcript: args.transcript.as_deref(),
                },
            )?;
            println!(
                "Added reference `{slug}` [{}, {}] — {}",
                entry.effective_kind().label(),
                entry.provenance.label(),
                entry.citation
            );
            print_source_scan_warnings(&slug, &entry.scan_flags);
        } else if let Some(ref raw_doi) = args.doi {
            let (slug, mut entry) = add_doi_source(
                root,
                raw_doi,
                args.id.as_deref(),
                None,
                parsed_kind,
                args.unrefereed,
            )
            .await?;
            if let Some(updated) = apply_source_metadata_overrides(
                root,
                &slug,
                args.url.as_deref(),
                args.identifier.as_deref(),
                args.note.as_deref(),
            )? {
                entry = updated;
            }
            if let Some(ref tr) = args.transcript {
                attach_transcript(root, &slug, tr)?;
                if let Some(reloaded) = load_library(root).index.sources.get(&slug).cloned() {
                    entry = reloaded;
                }
            }
            println!(
                "Added DOI source `{slug}` [{}, {}] — {}",
                entry.effective_kind().label(),
                entry.provenance.label(),
                entry.citation
            );
            print_source_scan_warnings(&slug, &entry.scan_flags);
        } else {
            bail!(
                "provide one or more targets (arXiv ID, DOI, `.bib`, `stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`, PDF path/URL) or pass `--citation \"...\"` / `--doi \"...\"`"
            );
        }
        return Ok(());
    }

    let has_dir = args.targets.iter().any(|t| PathBuf::from(t).is_dir());
    if (args.targets.len() > 1 || has_dir)
        && (args.id.is_some() || args.citation.is_some() || args.transcript.is_some())
    {
        bail!(
            "`--id`, `--citation`, and `--transcript` can only be used when adding a single source (not multiple targets or a directory)"
        );
    }
    for target in &args.targets {
        let local_path = PathBuf::from(target);
        if local_path.exists() {
            run_source_add_local_path(root, &local_path, parsed_kind, &args).await?;
        } else if let Some(arxiv_id) = normalize_arxiv_id(target) {
            let (slug, mut entry) = add_arxiv_source(root, &arxiv_id, args.id.as_deref()).await?;
            let arxiv_doi =
                normalize_doi(target).or_else(|| args.doi.as_deref().and_then(normalize_doi));
            if arxiv_doi.is_some()
                || args.citation.is_some()
                || parsed_kind.is_some()
                || args.unrefereed
            {
                let mut idx = load_library_index_strict(root)?;
                if let Some(saved) = idx.sources.get_mut(&slug) {
                    if let Some(d) = arxiv_doi {
                        saved.doi = Some(d);
                    }
                    if let Some(ref cit) = args.citation {
                        saved.citation = cit.trim().to_string();
                    }
                    if let Some(k) = parsed_kind {
                        saved.kind = Some(k);
                    }
                    if args.unrefereed {
                        saved.provenance = SourceProvenance::UnrefereedPreprint;
                    }
                    entry = saved.clone();
                    save_library_index(root, &idx)?;
                }
            }
            if let Some(updated) = apply_source_metadata_overrides(
                root,
                &slug,
                args.url.as_deref(),
                args.identifier.as_deref(),
                args.note.as_deref(),
            )? {
                entry = updated;
            }
            if let Some(ref tr) = args.transcript {
                attach_transcript(root, &slug, tr)?;
                if let Some(reloaded) = load_library(root).index.sources.get(&slug).cloned() {
                    entry = reloaded;
                }
            }
            println!(
                "Added arXiv source `{slug}` [{}] — {}",
                entry.provenance.label(),
                entry.citation
            );
            print_source_scan_warnings(&slug, &entry.scan_flags);
        } else if let Some((grouped, label, loc)) = parse_grouped_ref_target(target) {
            let mut out = add_grouped_reference_excerpt(
                root,
                &grouped,
                args.id.as_deref(),
                args.title.as_deref(),
                args.citation.as_deref(),
            )?;
            if let Some(updated) = apply_source_metadata_overrides(
                root,
                &out.source_id,
                args.url.as_deref(),
                args.identifier.as_deref(),
                args.note.as_deref(),
            )? {
                out.source = updated;
            }
            if let Some(ex) = out.excerpt_slug {
                let verb = if out.reused_excerpt {
                    "Reused"
                } else {
                    "Added"
                };
                println!("{verb} {label} excerpt `{}#{ex}` ({loc})", out.source_id);
            } else {
                println!(
                    "Added {label} source `{}` [{}] — {}",
                    out.source_id,
                    out.source.provenance.label(),
                    out.source.citation
                );
            }
        } else if normalize_doi(target).is_some() {
            let (slug, mut entry) = add_doi_source(
                root,
                target,
                args.id.as_deref(),
                args.citation.as_deref(),
                parsed_kind,
                args.unrefereed,
            )
            .await?;
            if let Some(updated) = apply_source_metadata_overrides(
                root,
                &slug,
                args.url.as_deref(),
                args.identifier.as_deref(),
                args.note.as_deref(),
            )? {
                entry = updated;
            }
            if let Some(ref tr) = args.transcript {
                attach_transcript(root, &slug, tr)?;
                if let Some(reloaded) = load_library(root).index.sources.get(&slug).cloned() {
                    entry = reloaded;
                }
            }
            println!(
                "Added DOI source `{slug}` [{}, {}] — {}",
                entry.effective_kind().label(),
                entry.provenance.label(),
                entry.citation
            );
            print_source_scan_warnings(&slug, &entry.scan_flags);
        } else if target.trim().starts_with("https://") || target.trim().starts_with("http://") {
            let (slug, entry) = add_url_pdf_with_options(
                root,
                target,
                &PdfAddOptions {
                    citation: args.citation.as_deref(),
                    explicit_id: args.id.as_deref(),
                    kind: parsed_kind,
                    doi: args.doi.as_deref(),
                    url: args.url.as_deref(),
                    identifier: args.identifier.as_deref(),
                    ref_note: args.note.as_deref(),
                    transcript: args.transcript.as_deref(),
                    scanned: args.scanned,
                    unrefereed: args.unrefereed,
                    ..Default::default()
                },
            )
            .await?;
            println!(
                "Added URL PDF `{slug}` [{}] — {}",
                entry.provenance.label(),
                entry.citation
            );
            print_source_scan_warnings(&slug, &entry.scan_flags);
        } else {
            let (slug, entry) = add_local_pdf_with_options(
                root,
                &local_path,
                &PdfAddOptions {
                    citation: args.citation.as_deref(),
                    explicit_id: args.id.as_deref(),
                    kind: parsed_kind,
                    doi: args.doi.as_deref(),
                    url: args.url.as_deref(),
                    identifier: args.identifier.as_deref(),
                    ref_note: args.note.as_deref(),
                    use_symlink: args.symlink,
                    scanned: args.scanned,
                    unrefereed: args.unrefereed,
                    transcript: args.transcript.as_deref(),
                },
            )
            .await?;
            println!(
                "Added local PDF `{slug}` [{}] — {}",
                entry.provenance.label(),
                entry.citation
            );
            print_source_scan_warnings(&slug, &entry.scan_flags);
        }
    }
    Ok(())
}
