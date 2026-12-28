mod actions;
mod add;
mod inspect;

use crate::cli::resolve_root;
use crate::frontier::source_citation_dependents;
use crate::library::{
    CreateExcerptOpts, EditSourceOpts, EffectiveExcerptStatus, attach_local_pdf, attach_transcript,
    attach_transcript_append, clear_source_scan_flags, create_excerpt_with_meta,
    edit_library_source, extract_tex_env_by_selector, load_library, render_pdf_pages,
    set_excerpt_erratum, set_excerpt_suspect_with_reason,
};
use crate::model::{ExcerptStatus, LibrarySource, SourceKind};
use crate::workspace::Workspace;
use crate::workspace_ops::rename_source;
use actions::{
    SourceFetchArgs, SourceSearchArgs, SourceVerifyArgs, run_source_fetch, run_source_search,
    run_source_verify_excerpt,
};
use add::{SourceAddArgs, run_source_add};
use anyhow::{Result, anyhow, bail};
use clap::Subcommand;
use inspect::{
    SourceEditExcerptArgs, SourceListArgs, SourceShowArgs, run_source_edit_excerpt,
    run_source_list, run_source_merge, run_source_remove, run_source_show,
};
use std::io::Read;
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
        /// Preview target classification and deduplication without modifying library/
        #[arg(long)]
        dry_run: bool,
        /// Emit machine-readable JSON output
        #[arg(long)]
        json: bool,
    },
    /// Render PDF page(s) to PNG via `pdftoppm` for visual inspection of dense notation (max 40 pages per call)
    RenderPage {
        /// Library source slug
        source: String,
        /// Page number, range, or list (1-indexed; comma- or space-separated, e.g. `83`, `76-84`, `1,4,12-16`, or `8-14 17-22`; max 40 pages per call)
        #[arg(required = true, num_args = 1..)]
        pages: Vec<String>,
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
        /// Optional explicit excerpt slug (defaults to slugified title)
        #[arg(long)]
        slug: Option<String>,
        #[arg(long)]
        pages: Option<String>,
        #[arg(long)]
        page: Option<u32>,
        /// Generalized non-page locator (e.g. `"Tag 004Z"`, `"Ch. II, §5"`, `"Nat.prime_def_lt"`, `"14:30"`)
        #[arg(long)]
        locator: Option<String>,
        #[arg(long)]
        ocr: bool,
        /// Inline excerpt statement body (mutually exclusive with --stdin and --from-tex)
        #[arg(long, conflicts_with_all = ["stdin", "from_tex"])]
        body: Option<String>,
        /// Read excerpt statement body from stdin
        #[arg(long, conflicts_with = "from_tex")]
        stdin: bool,
        /// Extract body directly from an unpacked arXiv `.tex` theorem env by `\label` or 1-based index
        #[arg(long = "from-tex")]
        from_tex: Option<String>,
        /// Optional initial unhashed `## Notes` entry on this excerpt
        #[arg(long)]
        note: Option<String>,
        /// Linked context excerpt(s) in `library/` (`<slug>` or `<other-source>#<slug>`, repeatable)
        #[arg(long = "context")]
        context: Vec<String>,
        /// Workspace-root shared convention key(s) from root `conventions.toml` (repeatable)
        #[arg(long = "conv")]
        conventions: Vec<String>,
        /// Optional inline standing assumptions scoped to this excerpt (hashed into verification receipt)
        #[arg(long = "standing-assumptions")]
        standing_assumptions: Option<String>,
        /// Optional inline convention default (`key=value`, repeatable; hashed into verification receipt)
        #[arg(long = "default")]
        defaults: Vec<String>,
    },
    /// Edit metadata, links, notes, or verbatim statement on an existing excerpt
    EditExcerpt(SourceEditExcerptArgs),
    /// Inspect a library source (`<id>`) or excerpt (`<id>#<slug>`) with optional TeX envs, diff, digest, or context
    Show(SourceShowArgs),
    /// Remove a source (`<id>`) or single excerpt (`<id>#<slug>`), refusing live citers unless `--force`
    Remove {
        /// Source slug (`<id>`) or excerpt reference (`<id>#<slug>`)
        target: String,
        /// Preview affected references without deleting files
        #[arg(long)]
        dry_run: bool,
        /// Delete even when active cards or excerpts still reference this target
        #[arg(long)]
        force: bool,
    },
    /// Merge duplicate source `<src>` into `<dst>`, moving excerpts/receipts and rewiring citations
    Merge {
        /// Duplicate source slug to absorb and remove
        src: String,
        /// Canonical destination source slug
        dst: String,
        /// Preview moved excerpts and rewritten files without mutating disk
        #[arg(long)]
        dry_run: bool,
        /// Emit machine-readable JSON summary
        #[arg(long)]
        json: bool,
    },
    /// Mark one excerpt (or `--all` pending excerpts) as human-verified against the source PDF
    VerifyExcerpt(SourceVerifyArgs),
    /// Flag (or --clear, human-only) a library `SRC` excerpt as suspect (pauses dependent Frontier and Cook runs)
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
    /// Fast deterministic search across metadata, excerpts, arXiv .tex sources, transcripts, and PDF caches
    Search(SourceSearchArgs),
    /// Re-fetch missing arXiv/URL sources and optionally match local PDFs by SHA-256 from `--from <dir>`
    Fetch(SourceFetchArgs),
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
    /// Attach (or `--append`) a UTF-8 Markdown or plain text transcript (`<= 5 MB`) into tracked `library/transcripts/<id>.md`
    AttachTranscript {
        /// Existing source ID from `library/index.toml`
        id: String,
        /// Path to Markdown or plain text transcript file
        path: PathBuf,
        /// Append onto the existing transcript instead of overwriting
        #[arg(long)]
        append: bool,
        /// Optional page label (e.g. `11-15`) injected as `=== PAGE <label> ===` when appending
        #[arg(long)]
        pages: Option<String>,
    },
    /// Edit bibliographic metadata or rename an existing library source without replacing blobs or provenance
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
        /// Rename this source slug and rewire all cards, excerpts, and receipts
        #[arg(long)]
        rename: Option<String>,
        /// Preview `--rename` impact without modifying files
        #[arg(long)]
        dry_run: bool,
        /// Confirm changing `citation` even when citing cards already hold current receipts
        #[arg(long)]
        force: bool,
        /// Dismiss soft import scan flags on this source (human-only interactive TTY)
        #[arg(long)]
        clear_flags: bool,
    },
    /// List registered library sources and excerpts (with filtering and `text` / `json` / `bibtex` formats)
    List(SourceListArgs),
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
        crate::cli::require_human_tty("source suspect --clear")?;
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
            "Flagged excerpt `{source}#{excerpt}` as suspect (dependent Frontier and Cook runs paused){note_suffix}"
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
        crate::cli::require_human_tty("source erratum --clear")?;
        set_excerpt_erratum(root, source, excerpt, None, None)?;
        println!("Cleared erratum on excerpt `{source}#{excerpt}`");
        return Ok(());
    }
    let clean_note = note
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow::anyhow!(
                "erratum `--note` cannot be empty; pass `--clear` to remove an existing erratum"
            )
        })?;
    let currently_suspect = load_library(root)
        .excerpts
        .get(source)
        .and_then(|m| m.get(excerpt))
        .is_some_and(|d| d.frontmatter.suspect);
    if currently_suspect {
        crate::cli::require_human_tty("source erratum (clears suspect)")?;
    }
    set_excerpt_erratum(root, source, excerpt, Some(clean_note), superseded_by)?;
    let sup_suffix = superseded_by
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!(" (superseded by `{s}`)"))
        .unwrap_or_default();
    println!("Recorded erratum on excerpt `{source}#{excerpt}`{sup_suffix}");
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
    rename: Option<String>,
    dry_run: bool,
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
        rename,
        dry_run,
        force,
        clear_flags,
    } = args;
    let has_meta_edits = citation.is_some()
        || kind.is_some()
        || doi.is_some()
        || url.is_some()
        || identifier.is_some()
        || note.is_some();
    if !has_meta_edits && !clear_flags && rename.is_none() {
        bail!(
            "no metadata fields specified; pass at least one of --citation, --kind, --doi, --url, --identifier, --note, --rename, --clear-flags"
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
    let mut dep_note: Option<(usize, usize)> = None;
    if let Some(ref new_cit) = citation {
        let lib = load_library(root);
        if let Some(existing) = lib.index.sources.get(&id)
            && crate::merkle::canonicalize_text(&existing.citation)
                != crate::merkle::canonicalize_text(new_cit.trim())
            && let Ok(ws) = Workspace::load(root)
        {
            let (direct, total, has_receipts) = source_citation_dependents(&ws, &id);
            if has_receipts && !force {
                bail!(
                    "editing `citation` on `{id}` changes Merkle hashes for {total} card(s) ({direct} direct) with existing receipts; re-run with `--force` to confirm"
                );
            }
            if total > 0 {
                dep_note = Some((direct, total));
            }
        }
    }
    let mut active_id = id.clone();
    if let Some(ref new_id) = rename {
        let summary = rename_source(root, &id, new_id, dry_run)?;
        if dry_run {
            println!(
                "[dry-run] Would rename `{}` -> `{}` ({} excerpt(s), {} file(s) to rewire).",
                summary.from, summary.to, summary.moved_excerpts, summary.rewritten_files
            );
            return Ok(());
        }
        println!(
            "Renamed source `{}` -> `{}` ({} excerpt(s), {} receipt(s) moved, {} file(s) rewired).",
            summary.from,
            summary.to,
            summary.moved_excerpts,
            summary.moved_receipts,
            summary.rewritten_files
        );
        active_id = new_id.clone();
    }
    if has_meta_edits {
        let (updated, citation_changed) = edit_library_source(
            root,
            &active_id,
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
            "Updated `{active_id}` [{}]: {}",
            updated.provenance.label(),
            updated.citation
        );
        if citation_changed && let Some((direct, total)) = dep_note {
            eprintln!(
                "[note] `citation` changed on `{active_id}`; {total} citing card(s) ({direct} direct) will recompute Merkle hashes."
            );
        }
    }
    if clear_flags {
        let cleared = clear_source_scan_flags(root, &active_id)?;
        if cleared > 0 {
            println!("Cleared {cleared} import scan flag(s) on `{active_id}`.");
        } else {
            println!("No import scan flags to clear on `{active_id}`.");
        }
    }
    Ok(())
}

struct SourceAddExcerptArgs {
    source: String,
    title: String,
    slug: Option<String>,
    pages: Option<String>,
    page: Option<u32>,
    locator: Option<String>,
    ocr: bool,
    body: Option<String>,
    stdin: bool,
    from_tex: Option<String>,
    note: Option<String>,
    context: Vec<String>,
    conventions: Vec<String>,
    standing_assumptions: Option<String>,
    defaults: Vec<String>,
}

pub(super) fn parse_cli_default_pairs(raw: &[String]) -> Result<Vec<(String, String)>> {
    let mut out = Vec::with_capacity(raw.len());
    for entry in raw {
        let Some((k, v)) = entry.split_once('=') else {
            bail!("invalid `--default` `{entry}` (expected `key=value`)");
        };
        let kt = k.trim();
        let vt = v.trim();
        crate::conventions::validate_default_assignment(kt, vt, true)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        out.push((kt.to_string(), vt.to_string()));
    }
    Ok(out)
}

fn run_source_add_excerpt(root: &Path, args: SourceAddExcerptArgs) -> Result<()> {
    let st = if args.ocr {
        ExcerptStatus::OcrUnverified
    } else {
        ExcerptStatus::Draft
    };
    let parsed_defaults = parse_cli_default_pairs(&args.defaults)?;
    let content_body = if let Some(ref sel) = args.from_tex {
        let env = extract_tex_env_by_selector(root, &args.source, sel)?;
        Some(env.full_block)
    } else if args.stdin {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        Some(buf)
    } else {
        args.body
    };
    let (created_slug, path) = create_excerpt_with_meta(
        root,
        &args.source,
        &args.title,
        CreateExcerptOpts {
            slug: args.slug.as_deref(),
            pages: args.pages.as_deref(),
            page_start: args.page,
            locator: args.locator.as_deref(),
            initial_status: st,
            body: content_body.as_deref(),
            note: args.note.as_deref(),
            context: &args.context,
            conventions: &args.conventions,
            standing_assumptions: args.standing_assumptions.as_deref(),
            defaults: &parsed_defaults,
        },
    )?;
    let lib = load_library(root);
    let eff = lib.effective_excerpt_status(&args.source, &created_slug);
    let tag = match eff {
        EffectiveExcerptStatus::Verified => "verified: OpenedTexExact",
        _ => eff.prompt_tag(),
    };
    println!(
        "Created excerpt `{}#{created_slug}` [{tag}] at {}",
        args.source,
        path.display()
    );
    Ok(())
}

pub(crate) async fn run_source_command(
    cli_root: Option<PathBuf>,
    action: SourceAction,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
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
            dry_run,
            json,
        } => {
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
                    dry_run,
                    json,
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
            let joined_pages = pages
                .iter()
                .flat_map(|s| s.split_whitespace())
                .collect::<Vec<_>>()
                .join(",");
            let files =
                render_pdf_pages(&root, &source, &joined_pages, out.as_deref(), dpi).await?;
            if files.is_empty() {
                println!("No pages rendered for `{source}` ({joined_pages}).");
            } else {
                for f in files {
                    println!("{}", f.display());
                }
            }
        }
        SourceAction::AddExcerpt {
            source,
            title,
            slug,
            pages,
            page,
            locator,
            ocr,
            body,
            stdin,
            from_tex,
            note,
            context,
            conventions,
            standing_assumptions,
            defaults,
        } => {
            run_source_add_excerpt(
                &root,
                SourceAddExcerptArgs {
                    source,
                    title,
                    slug,
                    pages,
                    page,
                    locator,
                    ocr,
                    body,
                    stdin,
                    from_tex,
                    note,
                    context,
                    conventions,
                    standing_assumptions,
                    defaults,
                },
            )?;
        }
        SourceAction::EditExcerpt(args) => run_source_edit_excerpt(&root, args)?,
        SourceAction::Show(args) => run_source_show(&root, args)?,
        SourceAction::Remove {
            target,
            dry_run,
            force,
        } => run_source_remove(&root, &target, force, dry_run)?,
        SourceAction::Merge {
            src,
            dst,
            dry_run,
            json,
        } => run_source_merge(&root, &src, &dst, dry_run, json)?,
        SourceAction::VerifyExcerpt(args) => run_source_verify_excerpt(&root, args)?,
        SourceAction::Suspect {
            source,
            excerpt,
            clear,
            reason,
        } => run_source_suspect(&root, &source, &excerpt, clear, reason.as_deref())?,
        SourceAction::Erratum {
            source,
            excerpt,
            note,
            superseded_by,
            clear,
        } => run_source_erratum(
            &root,
            &source,
            &excerpt,
            note.as_deref(),
            superseded_by.as_deref(),
            clear,
        )?,
        SourceAction::Search(args) => run_source_search(&root, args)?,
        SourceAction::Fetch(args) => run_source_fetch(&root, args).await?,
        SourceAction::Attach {
            id,
            path,
            symlink,
            force,
            scanned,
        } => {
            if force {
                crate::cli::require_human_tty("source attach --force")?;
            }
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
        SourceAction::AttachTranscript {
            id,
            path,
            append,
            pages,
        } => {
            let dest = if append {
                attach_transcript_append(&root, &id, &path, pages.as_deref())?
            } else {
                attach_transcript(&root, &id, &path)?
            };
            let verb = if append { "Appended" } else { "Attached" };
            println!("{verb} transcript for `{id}` at {}", dest.display());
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
            rename,
            dry_run,
            force,
            clear_flags,
        } => {
            if clear_flags {
                crate::cli::require_human_tty("source edit --clear-flags")?;
            }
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
                    rename,
                    dry_run,
                    force,
                    clear_flags,
                },
            )?;
        }
        SourceAction::List(args) => run_source_list(&root, args)?,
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
    fn run_source_edit_validates_args_and_guards_citation_dependents_with_force() {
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
                rename: None,
                dry_run: false,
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
                rename: None,
                dry_run: false,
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
                rename: None,
                dry_run: false,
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
                eval_runs: Vec::new(),
                provenance: None,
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
                rename: None,
                dry_run: false,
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
                rename: None,
                dry_run: false,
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
