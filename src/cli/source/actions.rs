use crate::library::{
    SearchOptions, SearchTier, check_human_excerpt_verify_gate, hydrate_local_pdfs_from_paths,
    hydrate_remote_sources_filtered, load_library, search_library_with_options,
};
use crate::model::{ExcerptDoc, ExcerptStatus};
use crate::workspace_ops::{
    set_excerpt_status_and_restamp, verify_all_source_excerpts_and_restamp,
};
use anyhow::{Result, anyhow, bail};
use clap::Args;
use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

#[derive(Args)]
pub(crate) struct SourceVerifyArgs {
    /// Library source slug (optional when `--all` or `--print-urls` is passed)
    pub source: Option<String>,
    #[arg(conflicts_with = "all")]
    pub excerpt: Option<String>,
    /// Verify every clean unverified (`draft`/`ocr_unverified`) excerpt after confirmation
    #[arg(long)]
    pub all: bool,
    /// Include `erratum` excerpts when verifying with `--all` (suspect excerpts are always blocked)
    #[arg(long)]
    pub include_flagged: bool,
    /// Print clickable `autocrank serve` Verify deep links for pending excerpts instead of prompting
    #[arg(long)]
    pub print_urls: bool,
}

pub(super) fn run_source_verify_excerpt(root: &Path, args: SourceVerifyArgs) -> Result<()> {
    let lib = load_library(root);
    if args.print_urls {
        let mut urls = Vec::new();
        for (sid, ex_map) in &lib.excerpts {
            if let Some(ref only_src) = args.source
                && sid != only_src
            {
                continue;
            }
            for (ex_slug, doc) in ex_map {
                if let Some(ref only_ex) = args.excerpt
                    && ex_slug != only_ex
                {
                    continue;
                }
                if lib.is_excerpt_verified(sid, ex_slug) {
                    continue;
                }
                if doc.frontmatter.suspect
                    || (!args.include_flagged && doc.frontmatter.has_erratum())
                {
                    continue;
                }
                urls.push(format!(
                    "http://127.0.0.1:8765/library/{sid}/e/{ex_slug}?tab=verify  ({sid}#{ex_slug}: {})",
                    doc.frontmatter.title
                ));
            }
        }
        if urls.is_empty() {
            println!("No pending excerpts to verify.");
        } else {
            for u in urls {
                println!("{u}");
            }
        }
        return Ok(());
    }

    check_human_excerpt_verify_gate(std::io::stdin().is_terminal(), |k| std::env::var(k).ok())?;
    let source = match args.source {
        Some(s) => s,
        None if args.all => {
            let sources: Vec<String> = lib
                .excerpts
                .iter()
                .filter(|(sid, m)| {
                    m.iter().any(|(ex, d)| {
                        !lib.is_excerpt_verified(sid, ex)
                            && !d.frontmatter.suspect
                            && (args.include_flagged || !d.frontmatter.has_erratum())
                    })
                })
                .map(|(sid, _)| sid.clone())
                .collect();
            if sources.is_empty() {
                println!("All clean excerpts across the library are already verified.");
                return Ok(());
            }
            for sid in sources {
                run_source_verify_excerpt(
                    root,
                    SourceVerifyArgs {
                        source: Some(sid),
                        excerpt: None,
                        all: true,
                        include_flagged: args.include_flagged,
                        print_urls: false,
                    },
                )?;
            }
            return Ok(());
        }
        None => {
            bail!(
                "provide a `<SOURCE>` slug (or pass `--all` / `--print-urls` to process all sources)"
            );
        }
    };

    let verify_target = if lib
        .index
        .sources
        .get(&source)
        .is_some_and(|s| s.expects_pdf_blob())
    {
        "source PDF"
    } else {
        "source"
    };
    if args.all {
        let ex_map = lib
            .excerpts
            .get(&source)
            .ok_or_else(|| anyhow!("no excerpts found for source `{source}`"))?;
        let mut skipped_suspect = 0usize;
        let mut skipped_erratum = 0usize;
        let pending: Vec<(&String, &ExcerptDoc)> = ex_map
            .iter()
            .filter(|(slug, d)| {
                if lib.is_excerpt_verified(&source, slug) {
                    return false;
                }
                if d.frontmatter.suspect {
                    skipped_suspect += 1;
                    return false;
                }
                if !args.include_flagged && d.frontmatter.has_erratum() {
                    skipped_erratum += 1;
                    return false;
                }
                true
            })
            .collect();
        if pending.is_empty() {
            if skipped_suspect > 0 || skipped_erratum > 0 {
                println!(
                    "No clean unverified excerpts on `{source}` ({skipped_suspect} suspect blocked, {skipped_erratum} erratum skipped; clear suspect first or pass `--include-flagged` for erratum excerpts)."
                );
            } else {
                println!("All excerpts on `{source}` are already verified.");
            }
            return Ok(());
        }
        if skipped_suspect > 0 || skipped_erratum > 0 {
            println!(
                "Skipping {skipped_suspect} suspect excerpt(s) (cannot sign while suspect) and {skipped_erratum} erratum excerpt(s) on `{source}`."
            );
        }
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
        if !matches!(
            answer.trim().to_ascii_lowercase().as_str(),
            "y" | "yes" | "verify"
        ) {
            bail!("Aborted: no excerpts on `{source}` were marked verified.");
        }
        let (n_ex, n_restamp) =
            verify_all_source_excerpts_and_restamp(root, &source, args.include_flagged)?;
        println!(
            "Verified {n_ex} excerpt(s) on `{source}` (re-stamped {n_restamp} legacy card receipt(s), zero staling)."
        );
        return Ok(());
    }

    let excerpt = args.excerpt.ok_or_else(|| {
        anyhow!(
            "provide an `<EXCERPT>` slug or pass `--all` to verify all draft excerpts on `{source}`"
        )
    })?;
    let ex = lib
        .excerpts
        .get(&source)
        .and_then(|m| m.get(&excerpt))
        .ok_or_else(|| anyhow!("unknown excerpt `{source}#{excerpt}`"))?;
    if ex.frontmatter.suspect {
        bail!(
            "Cannot verify suspect excerpt `{source}#{excerpt}`; clear suspect flag with a reason or escalate via `autocrank card from-excerpt`."
        );
    }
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
    if !matches!(
        answer.trim().to_ascii_lowercase().as_str(),
        "y" | "yes" | "verify"
    ) {
        bail!("Aborted: excerpt `{source}#{excerpt}` was NOT marked verified.");
    }
    set_excerpt_status_and_restamp(root, &source, &excerpt, ExcerptStatus::Verified)?;
    println!("Verified excerpt `{source}#{excerpt}`");
    Ok(())
}

#[derive(Args)]
pub(crate) struct SourceSearchArgs {
    pub query: String,
    /// Filter to specific source slug(s) (repeatable)
    #[arg(long = "source")]
    pub sources: Vec<String>,
    /// Restrict search to a single tier: meta | excerpt | tex | transcript | pdf-cache
    #[arg(long)]
    pub tier: Option<String>,
    /// Maximum hits returned per source
    #[arg(long)]
    pub per_source: Option<usize>,
    /// Skip the first N ranked hits (for pagination)
    #[arg(long, default_value_t = 0)]
    pub offset: usize,
    #[arg(long, default_value_t = 25)]
    pub limit: usize,
    /// Emit machine-readable JSON search report
    #[arg(long)]
    pub json: bool,
}

pub(super) fn run_source_search(root: &Path, args: SourceSearchArgs) -> Result<()> {
    if !args.sources.is_empty() {
        let lib = load_library(root);
        for sf in &args.sources {
            if !lib.index.sources.contains_key(sf) {
                bail!("unknown source `{sf}`");
            }
        }
    }
    let tier = match args.tier.as_deref() {
        Some(raw) => Some(SearchTier::parse(raw).ok_or_else(|| {
            anyhow!(
                "invalid --tier `{raw}` (expected meta | excerpt | tex | transcript | pdf-cache)"
            )
        })?),
        None => None,
    };
    let report = search_library_with_options(
        root,
        &args.query,
        &SearchOptions {
            sources: args.sources,
            tier,
            per_source: args.per_source,
            offset: args.offset,
            max_hits: args.limit,
        },
    );
    if args.json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    if report.total_matches == 0 {
        println!("No matches for `{}`.", args.query);
        return Ok(());
    }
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
    Ok(())
}

#[derive(Args)]
pub(crate) struct SourceFetchArgs {
    /// Optional specific source slug(s) to fetch or rescan
    pub slugs: Vec<String>,
    /// Local directory or PDF file to scan for missing local PDFs (matched by SHA-256, repeatable)
    #[arg(long = "from")]
    pub from: Vec<PathBuf>,
    /// Symlink matched local PDFs into library/blobs/ instead of copying
    #[arg(long)]
    pub symlink: bool,
    /// Restrict remote hydration: arxiv | url | missing
    #[arg(long)]
    pub only: Option<String>,
    /// Re-run artifact security scans on already-hydrated local PDFs
    #[arg(long)]
    pub rescan: bool,
    /// Emit machine-readable JSON report
    #[arg(long)]
    pub json: bool,
}

pub(super) async fn run_source_fetch(root: &Path, args: SourceFetchArgs) -> Result<()> {
    if let Some(ref only) = args.only
        && !matches!(only.as_str(), "arxiv" | "url" | "missing")
    {
        bail!("invalid --only `{only}` (expected arxiv | url | missing)");
    }
    let mut fetched = 0usize;
    let mut attached_local = Vec::new();
    if !args.from.is_empty() {
        let matched = hydrate_local_pdfs_from_paths(root, &args.from, args.symlink).await?;
        for (slug, path) in matched {
            if !args.json {
                println!("Attached `{slug}` (SHA-256 match) <- {}", path.display());
            }
            attached_local.push((slug, path.display().to_string()));
            fetched += 1;
        }
    }
    let rep =
        hydrate_remote_sources_filtered(root, &args.slugs, args.only.as_deref(), args.rescan).await;
    fetched += rep.hydrated.len();
    if args.json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "attached_local": attached_local,
                "hydrated": rep.hydrated,
                "warnings": rep.warnings,
                "failed_count": rep.failed_count,
                "missing_local_pdfs": rep.missing_local_pdfs,
            }))?
        );
        if rep.failed_count > 0 {
            bail!("{} source download(s) failed", rep.failed_count);
        }
        return Ok(());
    }
    for (slug, origin) in &rep.hydrated {
        println!("Fetched `{slug}` ({origin})");
    }
    for w in &rep.warnings {
        eprintln!("[warn] {w}");
    }
    if !rep.missing_local_pdfs.is_empty() {
        println!("\nMissing local-only PDF(s) (not downloadable automatically):");
        for (slug, cit, sha) in &rep.missing_local_pdfs {
            let sha_short = sha.as_deref().map_or("unknown", |h| &h[..12.min(h.len())]);
            println!("  - `{slug}` (sha256 {sha_short}) — {cit}");
        }
        println!(
            "Run `autocrank source fetch --from <dir>` (matches by SHA-256 regardless of filename) or `autocrank source attach <id> <file.pdf>`."
        );
    }
    println!(
        "Done ({fetched} source(s) fetched/attached, {} download failure(s), {} local PDF(s) still missing).",
        rep.failed_count,
        rep.missing_local_pdfs.len()
    );
    if rep.failed_count > 0 {
        bail!("{} source download(s) failed", rep.failed_count);
    }
    Ok(())
}
