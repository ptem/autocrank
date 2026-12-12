use crate::SourceAction;
use crate::cli::resolve_root;
use crate::library::{
    CreateExcerptOpts, EditSourceOpts, ManualSourceOpts, PdfAddOptions, add_arxiv_source,
    add_doi_source, add_grouped_reference_excerpt, add_local_pdf_with_options,
    add_reference_source, add_url_pdf_with_options, attach_local_pdf, attach_transcript,
    check_human_excerpt_verify_gate, check_human_only_gate, collect_pdf_files,
    create_excerpt_with_meta, edit_library_source, hydrate_local_pdfs_from_paths,
    hydrate_remote_sources, import_bibtex_str, load_library, load_library_index_strict,
    normalize_arxiv_id, normalize_doi, parse_grouped_ref_target, render_pdf_pages,
    save_library_index, search_library_detailed, set_excerpt_status,
    set_excerpt_suspect_with_reason, verify_all_source_excerpts,
};
use crate::merkle::source_citation_blast_radius;
use crate::model::{ExcerptDoc, ExcerptStatus, LibrarySource, SourceKind, SourceProvenance};
use crate::workspace::Workspace;
use anyhow::{Result, anyhow, bail};
use std::collections::BTreeMap;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

fn apply_source_metadata_overrides(
    root: &Path,
    slug: &str,
    url: Option<&str>,
    identifier: Option<&str>,
    note: Option<&str>,
) -> Result<Option<LibrarySource>> {
    if url.is_none() && identifier.is_none() && note.is_none() {
        return Ok(None);
    }
    let (updated, _) = edit_library_source(
        root,
        slug,
        &EditSourceOpts {
            citation: None,
            kind: None,
            doi: None,
            url,
            identifier,
            ref_note: note,
        },
    )?;
    Ok(Some(updated))
}

struct SourceAddArgs {
    targets: Vec<String>,
    id: Option<String>,
    kind: Option<String>,
    citation: Option<String>,
    title: Option<String>,
    doi: Option<String>,
    url: Option<String>,
    identifier: Option<String>,
    note: Option<String>,
    transcript: Option<PathBuf>,
    symlink: bool,
    scanned: bool,
    unrefereed: bool,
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
            if let Some(ref tr) = args.transcript {
                attach_transcript(root, slug, tr)?;
            }
            println!(
                "Added BibTeX source `{slug}` [{}, {}] — {}",
                entry.effective_kind().label(),
                entry.provenance.label(),
                entry.citation
            );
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
    }
    Ok(())
}

fn run_source_verify_excerpt(
    root: &Path,
    source: &str,
    excerpt: Option<String>,
    all: bool,
) -> Result<()> {
    check_human_excerpt_verify_gate(std::io::stdin().is_terminal(), |k| std::env::var(k).ok())?;
    let lib = load_library(root);
    let verify_target = if lib
        .index
        .sources
        .get(source)
        .is_some_and(|s| s.expects_pdf_blob())
    {
        "source PDF"
    } else {
        "source"
    };
    if all {
        let ex_map = lib
            .excerpts
            .get(source)
            .ok_or_else(|| anyhow!("no excerpts found for source `{source}`"))?;
        let pending: Vec<(&String, &ExcerptDoc)> = ex_map
            .iter()
            .filter(|(slug, _)| !lib.is_excerpt_verified(source, slug))
            .collect();
        if pending.is_empty() {
            println!("All excerpts on `{source}` are already verified.");
        } else {
            println!("Unverified excerpts on `{source}` ({}):", pending.len());
            for (slug, d) in &pending {
                println!(
                    "  - `{source}#{slug}` [{}] — {} ({})",
                    d.frontmatter.status.label(),
                    d.frontmatter.title,
                    d.frontmatter
                        .display_locator()
                        .unwrap_or_else(|| "location unspecified".to_string())
                );
            }
            print!(
                "Confirm you visually checked these {} excerpt(s) against the {verify_target} [y/N]: ",
                pending.len()
            );
            std::io::stdout().flush()?;
            let mut answer = String::new();
            std::io::stdin().read_line(&mut answer)?;
            let ans = answer.trim().to_ascii_lowercase();
            if !matches!(ans.as_str(), "y" | "yes" | "verify") {
                bail!("Aborted: no excerpts on `{source}` were marked verified.");
            }
            let (n_ex, n_restamp) = verify_all_source_excerpts(root, source)?;
            println!(
                "Verified {n_ex} excerpt(s) on `{source}` (re-stamped {n_restamp} legacy card receipt(s), zero staling)."
            );
        }
    } else {
        let excerpt = excerpt.ok_or_else(|| {
            anyhow!(
                "provide an `<EXCERPT>` slug or pass `--all` to verify all draft excerpts on `{source}`"
            )
        })?;
        let ex = lib
            .excerpts
            .get(source)
            .and_then(|m| m.get(&excerpt))
            .ok_or_else(|| anyhow!("unknown excerpt `{source}#{excerpt}`"))?;
        println!(
            "Excerpt: `{source}#{excerpt}` — {} (status: {}, {})",
            ex.frontmatter.title,
            ex.frontmatter.status.label(),
            ex.frontmatter
                .display_locator()
                .unwrap_or_else(|| "location unspecified".to_string())
        );
        let preview: String = ex.body.trim().chars().take(600).collect();
        println!("---\n{preview}\n---");
        print!("Confirm you visually checked this excerpt against the {verify_target} [y/N]: ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        let ans = answer.trim().to_ascii_lowercase();
        if !matches!(ans.as_str(), "y" | "yes" | "verify") {
            bail!("Aborted: excerpt `{source}#{excerpt}` was NOT marked verified.");
        }
        set_excerpt_status(root, source, &excerpt, ExcerptStatus::Verified)?;
        println!("Verified excerpt `{source}#{excerpt}`");
    }
    Ok(())
}

struct SourceEditArgs {
    id: String,
    citation: Option<String>,
    kind: Option<String>,
    doi: Option<String>,
    url: Option<String>,
    identifier: Option<String>,
    note: Option<String>,
    force: bool,
}

fn run_source_edit(root: &Path, args: SourceEditArgs) -> Result<()> {
    let SourceEditArgs {
        id,
        citation,
        kind,
        doi,
        url,
        identifier,
        note,
        force,
    } = args;
    if citation.is_none()
        && kind.is_none()
        && doi.is_none()
        && url.is_none()
        && identifier.is_none()
        && note.is_none()
    {
        bail!(
            "no metadata fields specified; pass at least one of --citation, --kind, --doi, --url, --identifier, --note"
        );
    }
    let parsed_kind = match kind.as_deref() {
        Some(raw_k) => Some(SourceKind::parse(raw_k).ok_or_else(|| {
            anyhow!(
                "invalid source kind `{raw_k}` (expected book | paper | notes | formal | reference | pdf | arxiv)"
            )
        })?),
        None => None,
    };
    let mut blast_note: Option<(usize, usize)> = None;
    if let Some(ref new_cit) = citation {
        let lib = load_library(root);
        if let Some(existing) = lib.index.sources.get(&id)
            && crate::merkle::canonicalize_text(&existing.citation)
                != crate::merkle::canonicalize_text(new_cit.trim())
            && let Ok(ws) = Workspace::load(root)
        {
            let (direct, total, has_receipts) = source_citation_blast_radius(&ws, &id);
            if has_receipts && !force {
                bail!(
                    "editing `citation` on `{id}` changes Merkle hashes for {total} card(s) ({direct} direct) with existing receipts; re-run with `--force` to confirm"
                );
            }
            if total > 0 {
                blast_note = Some((direct, total));
            }
        }
    }
    let (updated, citation_changed) = edit_library_source(
        root,
        &id,
        &EditSourceOpts {
            citation: citation.as_deref(),
            kind: parsed_kind,
            doi: doi.as_deref(),
            url: url.as_deref(),
            identifier: identifier.as_deref(),
            ref_note: note.as_deref(),
        },
    )?;
    println!(
        "Updated `{id}` [{}] — {}",
        updated.provenance.label(),
        updated.citation
    );
    if citation_changed && let Some((direct, total)) = blast_note {
        eprintln!(
            "[note] `citation` changed on `{id}`; {total} citing card(s) ({direct} direct) will recompute Merkle hashes."
        );
    }
    Ok(())
}

async fn run_source_add(root: &Path, args: SourceAddArgs) -> Result<()> {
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
            }
            println!(
                "Added DOI source `{slug}` [{}, {}] — {}",
                entry.effective_kind().label(),
                entry.provenance.label(),
                entry.citation
            );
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
            }
            println!(
                "Added arXiv source `{slug}` [{}] — {}",
                entry.provenance.label(),
                entry.citation
            );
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
            }
            println!(
                "Added DOI source `{slug}` [{}, {}] — {}",
                entry.effective_kind().label(),
                entry.provenance.label(),
                entry.citation
            );
        } else if target.trim().starts_with("https://") || target.trim().starts_with("http://") {
            let (slug, entry) = add_url_pdf_with_options(
                root,
                target,
                &PdfAddOptions {
                    citation: args.citation.as_deref(),
                    explicit_id: args.id.as_deref(),
                    kind: parsed_kind,
                    doi: args.doi.as_deref(),
                    identifier: args.identifier.as_deref(),
                    ref_note: args.note.as_deref(),
                    scanned: args.scanned,
                    unrefereed: args.unrefereed,
                    ..Default::default()
                },
            )
            .await?;
            if let Some(ref tr) = args.transcript {
                attach_transcript(root, &slug, tr)?;
            }
            println!(
                "Added URL PDF `{slug}` [{}] — {}",
                entry.provenance.label(),
                entry.citation
            );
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
        }
    }
    Ok(())
}

pub(crate) async fn run_source_command(
    cli_root: Option<PathBuf>,
    action: SourceAction,
) -> Result<()> {
    match action {
        SourceAction::Add {
            targets,
            id,
            kind,
            citation,
            title,
            doi,
            url,
            identifier,
            note,
            transcript,
            symlink,
            scanned,
            unrefereed,
        } => {
            let root = resolve_root(cli_root)?;
            run_source_add(
                &root,
                SourceAddArgs {
                    targets,
                    id,
                    kind,
                    citation,
                    title,
                    doi,
                    url,
                    identifier,
                    note,
                    transcript,
                    symlink,
                    scanned,
                    unrefereed,
                },
            )
            .await?;
        }
        SourceAction::RenderPage {
            source,
            pages,
            out,
            dpi,
        } => {
            let root = resolve_root(cli_root)?;
            let files = render_pdf_pages(&root, &source, &pages, out.as_deref(), dpi).await?;
            if files.is_empty() {
                println!("No pages rendered for `{source}` ({pages}).");
            } else {
                for f in files {
                    println!("{}", f.display());
                }
            }
        }
        SourceAction::AddExcerpt {
            source,
            title,
            pages,
            page,
            locator,
            ocr,
            body,
            stdin,
            context,
            conventions,
        } => {
            let root = resolve_root(cli_root)?;
            let st = if ocr {
                ExcerptStatus::OcrUnverified
            } else {
                ExcerptStatus::Draft
            };
            let content_body = if stdin {
                let mut buf = String::new();
                std::io::stdin().read_to_string(&mut buf)?;
                Some(buf)
            } else {
                body
            };
            let (slug, path) = create_excerpt_with_meta(
                &root,
                &source,
                &title,
                CreateExcerptOpts {
                    pages: pages.as_deref(),
                    page_start: page,
                    locator: locator.as_deref(),
                    initial_status: st,
                    body: content_body.as_deref(),
                    context: &context,
                    conventions: &conventions,
                },
            )?;
            println!("Created excerpt `{source}#{slug}` at {}", path.display());
        }
        SourceAction::VerifyExcerpt {
            source,
            excerpt,
            all,
        } => {
            let root = resolve_root(cli_root)?;
            run_source_verify_excerpt(&root, &source, excerpt, all)?;
        }
        SourceAction::Suspect {
            source,
            excerpt,
            clear,
            reason,
        } => {
            if clear {
                check_human_only_gate(
                    "source suspect --clear",
                    std::io::stdin().is_terminal(),
                    |k| std::env::var(k).ok(),
                )?;
            }
            let root = resolve_root(cli_root)?;
            set_excerpt_suspect_with_reason(&root, &source, &excerpt, !clear, reason.as_deref())?;
            let note_suffix = if reason.as_deref().is_some_and(|r| !r.trim().is_empty()) {
                " (reason appended to ## Notes)"
            } else {
                ""
            };
            if clear {
                println!("Cleared suspect flag on excerpt `{source}#{excerpt}`{note_suffix}");
            } else {
                println!(
                    "Flagged excerpt `{source}#{excerpt}` as suspect (downstream Frontier/Swarm paused){note_suffix}"
                );
            }
        }
        SourceAction::Search {
            query,
            source,
            limit,
        } => {
            let root = resolve_root(cli_root)?;
            if let Some(ref sf) = source {
                let lib = load_library(&root);
                if !lib.index.sources.contains_key(sf) {
                    bail!("unknown source `{sf}`");
                }
            }
            let report = search_library_detailed(&root, &query, source.as_deref(), limit);
            if report.total_matches == 0 {
                println!("No matches for `{query}`.");
            } else {
                for h in &report.hits {
                    println!(
                        "[{}] {} ({})  {}",
                        h.tier, h.source_id, h.location, h.snippet
                    );
                }
                if let Some(summary) = report.format_summary() {
                    if report.hits.len() < report.total_matches {
                        println!("\n{summary}. Pass `--limit <N>` or `--source <id>` to see more.");
                    } else {
                        println!("\n{summary}.");
                    }
                }
            }
        }
        SourceAction::Fetch { from, symlink } => {
            let root = resolve_root(cli_root)?;
            let mut fetched = 0usize;
            if !from.is_empty() {
                let matched = hydrate_local_pdfs_from_paths(&root, &from, symlink).await?;
                for (slug, path) in matched {
                    println!("Attached `{slug}` (SHA-256 match) <- {}", path.display());
                    fetched += 1;
                }
            }
            let rep = hydrate_remote_sources(&root).await;
            for (slug, origin) in &rep.hydrated {
                println!("Fetched `{slug}` ({origin})");
                fetched += 1;
            }
            for w in &rep.warnings {
                eprintln!("[warn] {w}");
            }
            let failed = rep.failed_count;
            let still_missing = rep.missing_local_pdfs;
            if !still_missing.is_empty() {
                println!("\nMissing local-only PDF(s) (not downloadable automatically):");
                for (slug, cit, sha) in &still_missing {
                    let sha_short = sha.as_deref().map_or("unknown", |h| &h[..12.min(h.len())]);
                    println!("  - `{slug}` (sha256 {sha_short}) — {cit}");
                }
                println!(
                    "Run `autocrank source fetch --from <dir>` (matches by SHA-256 regardless of filename) or `autocrank source attach <id> <file.pdf>`."
                );
            }
            println!(
                "Done ({fetched} source(s) fetched/attached, {failed} download failure(s), {} local PDF(s) still missing).",
                still_missing.len()
            );
            if failed > 0 {
                bail!("{failed} source download(s) failed");
            }
        }
        SourceAction::Attach {
            id,
            path,
            symlink,
            force,
            scanned,
        } => {
            let root = resolve_root(cli_root)?;
            let (updated, hash_matched) =
                attach_local_pdf(&root, &id, &path, symlink, force, scanned).await?;
            let note = if hash_matched {
                "SHA-256 verified"
            } else {
                "SHA-256 updated via --force"
            };
            println!(
                "Attached `{id}` [{}, {note}] <- {}",
                updated.provenance.label(),
                path.display()
            );
        }
        SourceAction::AttachTranscript { id, path } => {
            let root = resolve_root(cli_root)?;
            let dest = attach_transcript(&root, &id, &path)?;
            println!("Attached transcript for `{id}` at {}", dest.display());
        }
        SourceAction::Edit {
            id,
            citation,
            kind,
            doi,
            url,
            identifier,
            note,
            force,
        } => {
            let root = resolve_root(cli_root)?;
            run_source_edit(
                &root,
                SourceEditArgs {
                    id,
                    citation,
                    kind,
                    doi,
                    url,
                    identifier,
                    note,
                    force,
                },
            )?;
        }
        SourceAction::List => {
            let root = resolve_root(cli_root)?;
            let lib = load_library(&root);
            if lib.index.sources.is_empty() {
                println!("Library is empty. Run `autocrank source add <arxiv-id|pdf>`.");
            } else {
                for (slug, src) in &lib.index.sources {
                    let ex_count = lib.excerpts.get(slug).map_or(0, |m| m.len());
                    println!(
                        "  {:<26} {:<20} ({} excerpt(s))  {}",
                        slug,
                        src.provenance.label(),
                        ex_count,
                        src.citation
                    );
                }
            }
        }
    }
    Ok(())
}
