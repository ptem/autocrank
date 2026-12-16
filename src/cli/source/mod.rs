mod add;

use crate::cli::resolve_root;
use crate::frontier::source_citation_blast_radius;
use crate::library::{
    CreateExcerptOpts, EditSourceOpts, attach_local_pdf, attach_transcript,
    check_human_excerpt_verify_gate, check_human_only_gate, clear_source_scan_flags,
    create_excerpt_with_meta, edit_library_source, hydrate_local_pdfs_from_paths,
    hydrate_remote_sources, load_library, render_pdf_pages, search_library_detailed,
    set_excerpt_erratum, set_excerpt_status, set_excerpt_suspect_with_reason,
    verify_all_source_excerpts,
};
use crate::model::{ExcerptDoc, ExcerptStatus, LibrarySource, SourceKind};
use crate::workspace::Workspace;
use add::{SourceAddArgs, run_source_add};
use anyhow::{Result, anyhow, bail};
use clap::Subcommand;
use std::io::{IsTerminal, Read, Write};
use std::path::{Path, PathBuf};

#[derive(Subcommand)]
pub(crate) enum SourceAction {
    /// Add one or more arXiv IDs/URLs, DOIs, `.bib` files, Stacks/Kerodon/Mathlib refs, PDF URLs, local PDFs, or manual references
    Add {
        /// Optional targets: arXiv ID/URL, DOI, `.bib` file, `stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`, PDF URL, local PDF, or folder
        targets: Vec<String>,
        #[arg(long)]
        id: Option<String>,
        /// Document category: book | paper | notes | formal | reference | pdf | arxiv
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        citation: Option<String>,
        /// Optional excerpt title when adding `stacks:<TAG>`, `kerodon:<TAG>`, or `mathlib:<Decl>`
        #[arg(long)]
        title: Option<String>,
        /// DOI for reference registration (e.g. `10.1007/978-1-4757-3849-0`)
        #[arg(long)]
        doi: Option<String>,
        /// Canonical reference URL (`https://...`)
        #[arg(long)]
        url: Option<String>,
        /// Structured identifier (e.g. ISBN, tag, declaration)
        #[arg(long)]
        identifier: Option<String>,
        /// Short reference note recorded in `library/index.toml`
        #[arg(long)]
        note: Option<String>,
        /// Attach a UTF-8 Markdown/text transcript into tracked `library/transcripts/<id>.md`
        #[arg(long)]
        transcript: Option<PathBuf>,
        /// Symlink local PDF(s) into library/blobs/ instead of copying
        #[arg(long)]
        symlink: bool,
        /// Force `scanned_pdf` provenance and skip `pdftotext` extraction (for scanned/handwritten PDFs with noisy OCR)
        #[arg(long)]
        scanned: bool,
        /// Mark provenance as `unrefereed_preprint` instead of `external_ref` / `local_pdf`
        #[arg(long)]
        unrefereed: bool,
    },
    /// Render PDF page(s) to PNG via `pdftoppm` for visual inspection of dense notation
    RenderPage {
        /// Library source slug
        source: String,
        /// Page number or range (1-indexed, e.g. `83` or `76-84`)
        pages: String,
        /// Output directory (defaults to `library/cache/pages/<source>`)
        #[arg(long)]
        out: Option<PathBuf>,
        /// Render resolution in DPI (72..400)
        #[arg(long, default_value_t = 180)]
        dpi: u32,
    },
    /// Create a curated theorem/lemma excerpt under library/excerpts/<source>/<slug>.md
    AddExcerpt {
        source: String,
        title: String,
        #[arg(long)]
        pages: Option<String>,
        #[arg(long)]
        page: Option<u32>,
        /// Generalized non-page locator (e.g. `"Tag 004Z"`, `"Ch. II, §5"`, `"Nat.prime_def_lt"`, `"14:30"`)
        #[arg(long)]
        locator: Option<String>,
        #[arg(long)]
        ocr: bool,
        /// Inline excerpt statement body (mutually exclusive with --stdin)
        #[arg(long, conflicts_with = "stdin")]
        body: Option<String>,
        /// Read excerpt statement body from stdin
        #[arg(long)]
        stdin: bool,
        /// Linked context excerpt(s) in `library/` (`<slug>` or `<other-source>#<slug>`, repeatable)
        #[arg(long = "context")]
        context: Vec<String>,
        /// Workspace-root shared convention key(s) from root `conventions.toml` (repeatable)
        #[arg(long = "conv")]
        conventions: Vec<String>,
    },
    /// Mark one excerpt (or `--all` draft excerpts on a source) as human-verified against the source PDF
    VerifyExcerpt {
        source: String,
        #[arg(conflicts_with = "all")]
        excerpt: Option<String>,
        /// Verify every unverified (`draft`/`ocr_unverified`) excerpt under this source after confirmation
        #[arg(long)]
        all: bool,
    },
    /// Flag (or --clear, human-only) a library `SRC` excerpt as suspect (pauses downstream Frontier/Swarm)
    Suspect {
        source: String,
        excerpt: String,
        /// Clear the suspect flag (human-only interactive TTY gate)
        #[arg(long)]
        clear: bool,
        /// Optional reason appended to the excerpt's unhashed `## Notes` section
        #[arg(long)]
        reason: Option<String>,
    },
    /// Record (or --clear) a confirmed erratum on a library `SRC` excerpt
    Erratum {
        source: String,
        excerpt: String,
        /// Short summary of the confirmed published error
        #[arg(long, conflicts_with = "clear", required_unless_present = "clear")]
        note: Option<String>,
        /// Optional audited replacement card (`<thread>/<card>`) superseding this excerpt
        #[arg(long, conflicts_with = "clear")]
        superseded_by: Option<String>,
        /// Clear the erratum and superseded_by metadata from this excerpt
        #[arg(long)]
        clear: bool,
    },
    /// Fast deterministic search across excerpts, arXiv .tex sources, and PDF page caches
    Search {
        query: String,
        #[arg(long)]
        source: Option<String>,
        #[arg(long, default_value_t = 25)]
        limit: usize,
    },
    /// Re-fetch missing arXiv/URL sources and optionally match local PDFs by SHA-256 from `--from <dir>`
    Fetch {
        /// Local directory or PDF file to scan for missing local PDFs (matched by SHA-256, repeatable)
        #[arg(long = "from")]
        from: Vec<PathBuf>,
        /// Symlink matched local PDFs into library/blobs/ instead of copying
        #[arg(long)]
        symlink: bool,
    },
    /// Attach a local PDF file to an existing registered library source ID (verifies SHA-256)
    Attach {
        /// Existing source ID from `library/index.toml`
        id: String,
        /// Path to local PDF file
        path: PathBuf,
        /// Symlink local PDF into library/blobs/ instead of copying
        #[arg(long)]
        symlink: bool,
        /// Attach even if SHA-256 differs from `library/index.toml` (updates the recorded hash)
        #[arg(long)]
        force: bool,
        /// Force `scanned_pdf` provenance and skip/remove `pdftotext` cache (for scans with noisy OCR)
        #[arg(long)]
        scanned: bool,
    },
    /// Attach a UTF-8 Markdown or plain-text transcript (`<= 5 MB`) into tracked `library/transcripts/<id>.md`
    AttachTranscript {
        /// Existing source ID from `library/index.toml`
        id: String,
        /// Path to Markdown or plain-text transcript file
        path: PathBuf,
    },
    /// Edit bibliographic metadata on an existing library source without replacing blobs or provenance
    Edit {
        /// Existing source ID from `library/index.toml`
        id: String,
        /// Updated citation string (merkle-hashed into citing cards; requires `--force` if receipts exist)
        #[arg(long)]
        citation: Option<String>,
        /// Document category: book | paper | notes | formal | reference | pdf | arxiv
        #[arg(long)]
        kind: Option<String>,
        /// DOI (empty string clears)
        #[arg(long)]
        doi: Option<String>,
        /// Canonical reference URL (`https://...`; empty string clears except on canonical hosts)
        #[arg(long)]
        url: Option<String>,
        /// Structured identifier such as ISBN or tag (empty string clears)
        #[arg(long)]
        identifier: Option<String>,
        /// Unhashed reference note in `library/index.toml` (empty string clears)
        #[arg(long)]
        note: Option<String>,
        /// Confirm changing `citation` even when citing cards already hold current receipts
        #[arg(long)]
        force: bool,
        /// Dismiss soft import scan flags on this source (human-only interactive TTY)
        #[arg(long)]
        clear_flags: bool,
    },
    /// List registered library sources and excerpts
    List,
}

pub(super) fn apply_source_metadata_overrides(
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

fn run_source_suspect(
    root: &Path,
    source: &str,
    excerpt: &str,
    clear: bool,
    reason: Option<&str>,
) -> Result<()> {
    if clear {
        check_human_only_gate(
            "source suspect --clear",
            std::io::stdin().is_terminal(),
            |k| std::env::var(k).ok(),
        )?;
    }
    set_excerpt_suspect_with_reason(root, source, excerpt, !clear, reason)?;
    let note_suffix = if reason.is_some_and(|r| !r.trim().is_empty()) {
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
    Ok(())
}

fn run_source_erratum(
    root: &Path,
    source: &str,
    excerpt: &str,
    note: Option<&str>,
    superseded_by: Option<&str>,
    clear: bool,
) -> Result<()> {
    if clear {
        set_excerpt_erratum(root, source, excerpt, None, None)?;
        println!("Cleared erratum on excerpt `{source}#{excerpt}`");
        return Ok(());
    }
    set_excerpt_erratum(root, source, excerpt, note, superseded_by)?;
    let sup_suffix = superseded_by
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!(" (superseded by `{s}`)"))
        .unwrap_or_default();
    println!("Recorded erratum on excerpt `{source}#{excerpt}`{sup_suffix}");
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

pub(super) fn print_source_scan_warnings(slug: &str, flags: &[String]) {
    for flag in flags {
        eprintln!("[WARN] library/{slug}: {flag}");
    }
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
    clear_flags: bool,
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
        clear_flags,
    } = args;
    let has_meta_edits = citation.is_some()
        || kind.is_some()
        || doi.is_some()
        || url.is_some()
        || identifier.is_some()
        || note.is_some();
    if !has_meta_edits && !clear_flags {
        bail!(
            "no metadata fields specified; pass at least one of --citation, --kind, --doi, --url, --identifier, --note, --clear-flags"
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
    if has_meta_edits {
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
    }
    if clear_flags {
        let cleared = clear_source_scan_flags(root, &id)?;
        if cleared > 0 {
            println!("Cleared {cleared} import scan flag(s) on `{id}`.");
        } else {
            println!("No import scan flags to clear on `{id}`.");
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
            let root = resolve_root(cli_root)?;
            run_source_suspect(&root, &source, &excerpt, clear, reason.as_deref())?;
        }
        SourceAction::Erratum {
            source,
            excerpt,
            note,
            superseded_by,
            clear,
        } => {
            let root = resolve_root(cli_root)?;
            run_source_erratum(
                &root,
                &source,
                &excerpt,
                note.as_deref(),
                superseded_by.as_deref(),
                clear,
            )?;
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
            print_source_scan_warnings(&id, &updated.scan_flags);
        }
        SourceAction::AttachTranscript { id, path } => {
            let root = resolve_root(cli_root)?;
            let dest = attach_transcript(&root, &id, &path)?;
            println!("Attached transcript for `{id}` at {}", dest.display());
            if let Some(src) = load_library(&root).index.sources.get(&id) {
                print_source_scan_warnings(&id, &src.scan_flags);
            }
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
            clear_flags,
        } => {
            if clear_flags {
                check_human_only_gate(
                    "source edit --clear-flags",
                    std::io::stdin().is_terminal(),
                    |k| std::env::var(k).ok(),
                )?;
            }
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
                    clear_flags,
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
                    let flag_suffix = if src.scan_flags.is_empty() {
                        String::new()
                    } else {
                        format!("  [{} flag(s)]", src.scan_flags.len())
                    };
                    println!(
                        "  {:<26} {:<20} ({} excerpt(s))  {}{}",
                        slug,
                        src.provenance.label(),
                        ex_count,
                        src.citation,
                        flag_suffix
                    );
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{ManualSourceOpts, add_reference_source};
    use crate::model::{CardKind, EvidenceFile, RefereeRecord, RefereeVerdict, VerificationMode};
    use crate::workspace::{
        CardLinkField, create_card_with_seed, init_workspace, update_claim_link,
    };
    use chrono::Utc;
    use std::collections::BTreeMap;
    use std::fs;

    fn seed_source_workspace() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        init_workspace(dir.path(), "demo", "main", VerificationMode::Informal).unwrap();
        let (slug, _) = add_reference_source(
            dir.path(),
            &ManualSourceOpts {
                id: Some("hartshorne"),
                kind: SourceKind::Book,
                citation: "Hartshorne, Algebraic Geometry (1977)",
                doi: None,
                url: None,
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap();
        (dir, slug)
    }

    #[test]
    fn apply_source_metadata_overrides_noops_when_empty_and_updates_fields() {
        let (dir, slug) = seed_source_workspace();

        assert!(
            apply_source_metadata_overrides(dir.path(), &slug, None, None, None)
                .unwrap()
                .is_none()
        );

        let updated = apply_source_metadata_overrides(
            dir.path(),
            &slug,
            Some("https://example.org/hartshorne"),
            Some("ISBN 978-0-387-90244-9"),
            Some("Chapter II reference"),
        )
        .unwrap()
        .expect("expected updated LibrarySource");
        assert_eq!(
            updated.url.as_deref(),
            Some("https://example.org/hartshorne")
        );
        assert_eq!(
            updated.identifier.as_deref(),
            Some("ISBN 978-0-387-90244-9")
        );
        assert_eq!(updated.ref_note, "Chapter II reference");
    }

    #[test]
    fn run_source_edit_validates_args_and_guards_citation_blast_radius_with_force() {
        let (dir, slug) = seed_source_workspace();

        // 1. Missing all metadata fields must fail.
        let empty_err = run_source_edit(
            dir.path(),
            SourceEditArgs {
                id: slug.clone(),
                citation: None,
                kind: None,
                doi: None,
                url: None,
                identifier: None,
                note: None,
                force: false,
                clear_flags: false,
            },
        )
        .unwrap_err();
        assert!(
            empty_err
                .to_string()
                .contains("no metadata fields specified")
        );

        // 2. Invalid --kind must fail.
        let kind_err = run_source_edit(
            dir.path(),
            SourceEditArgs {
                id: slug.clone(),
                citation: None,
                kind: Some("magazine".into()),
                doi: None,
                url: None,
                identifier: None,
                note: None,
                force: false,
                clear_flags: false,
            },
        )
        .unwrap_err();
        assert!(kind_err.to_string().contains("invalid source kind"));

        // 3. Non-citation edit succeeds without --force.
        run_source_edit(
            dir.path(),
            SourceEditArgs {
                id: slug.clone(),
                citation: None,
                kind: None,
                doi: None,
                url: None,
                identifier: Some("GTM 52".into()),
                note: Some("Standard edition".into()),
                force: false,
                clear_flags: false,
            },
        )
        .unwrap();
        let lib = load_library(dir.path());
        assert_eq!(
            lib.index.sources[&slug].identifier.as_deref(),
            Some("GTM 52")
        );

        // 4. Create a citing card with an existing receipt: changing citation requires --force.
        let (card_id, _) = create_card_with_seed(
            dir.path(),
            "main",
            "Cohomology vanishing",
            CardKind::Claim,
            Some("vanishing"),
            None,
            None,
        )
        .unwrap();
        update_claim_link(
            dir.path(),
            "main",
            &card_id,
            CardLinkField::Sources,
            &slug,
            true,
        )
        .unwrap();
        let ev_dir = dir.path().join(".evidence/main");
        fs::create_dir_all(&ev_dir).unwrap();
        let ev = EvidenceFile {
            referee: Some(RefereeRecord {
                verdict: RefereeVerdict::Pass,
                claim_hash: "H1".into(),
                reviewer: "rev".into(),
                driver: None,
                model: None,
                model_family: None,
                effort: None,
                notes: "ok".into(),
                recorded_at: Utc::now(),
                check_file_hashes: BTreeMap::new(),
                unanchored_quote: false,
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
            }),
            ..EvidenceFile::default()
        };
        fs::write(
            ev_dir.join(format!("{card_id}.json")),
            serde_json::to_string_pretty(&ev).unwrap(),
        )
        .unwrap();

        let guard_err = run_source_edit(
            dir.path(),
            SourceEditArgs {
                id: slug.clone(),
                citation: Some("R. Hartshorne, Algebraic Geometry, GTM 52".into()),
                kind: None,
                doi: None,
                url: None,
                identifier: None,
                note: None,
                force: false,
                clear_flags: false,
            },
        )
        .unwrap_err();
        assert!(guard_err.to_string().contains("--force"));

        // 5. Re-running with --force updates citation cleanly.
        run_source_edit(
            dir.path(),
            SourceEditArgs {
                id: slug.clone(),
                citation: Some("R. Hartshorne, Algebraic Geometry, GTM 52".into()),
                kind: None,
                doi: None,
                url: None,
                identifier: None,
                note: None,
                force: true,
                clear_flags: false,
            },
        )
        .unwrap();
        let lib_after = load_library(dir.path());
        assert_eq!(
            lib_after.index.sources[&slug].citation,
            "R. Hartshorne, Algebraic Geometry, GTM 52"
        );
    }
}
