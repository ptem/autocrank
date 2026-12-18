use crate::cli::resolve_root;
use crate::model::{CardKind, Lifecycle};
use crate::workspace::{
    CardLinkField, ExtractCardOptions, Workspace, extract_card, format_extract_summary,
    update_claim_link,
};
use anyhow::{Context, Result, anyhow, bail};
use clap::Args;
use std::io::Read;
use std::path::PathBuf;

#[derive(Args)]
pub(crate) struct ExtractCardArgs {
    /// Thread slug containing `<source-card>`
    pub thread: String,
    /// Existing card slug to extract a helper lemma or definition from
    pub source_card: String,
    /// Prose title for the newly extracted card
    pub title: String,
    /// Optional custom slug for the new card (defaults to unique slug derived from title)
    #[arg(long)]
    pub slug: Option<String>,
    /// Extracted card kind: `claim` (default) or `definition`
    #[arg(long, default_value = "claim")]
    pub kind: String,
    /// Inline statement (or definition) text for the extracted card
    #[arg(long, conflicts_with_all = ["statement_file", "stdin"])]
    pub statement: Option<String>,
    /// Read statement (or definition) text from a UTF-8 file
    #[arg(long, conflicts_with_all = ["statement", "stdin"])]
    pub statement_file: Option<PathBuf>,
    /// Read statement (or definition) text from stdin (recommended for TeX heredocs)
    #[arg(long, conflicts_with_all = ["statement", "statement_file"])]
    pub stdin: bool,
    /// Inline proof text (for `claim` cards)
    #[arg(long, conflicts_with = "proof_file")]
    pub proof: Option<String>,
    /// Read proof text from a UTF-8 file (for `claim` cards)
    #[arg(long, conflicts_with = "proof")]
    pub proof_file: Option<PathBuf>,
    /// Do not copy the source card's `conventions` onto the extracted card
    #[arg(long)]
    pub no_copy_conventions: bool,
    /// Additional convention key(s) to link on the extracted card (repeatable)
    #[arg(long = "conv")]
    pub extra_conventions: Vec<String>,
    /// Also copy the source card's `sources` onto the extracted card
    #[arg(long)]
    pub copy_sources: bool,
    /// Additional source/excerpt ref(s) to link on the extracted card (repeatable)
    #[arg(long = "source")]
    pub extra_sources: Vec<String>,
    /// Upstream dependency ref(s) to attach to the extracted card (repeatable)
    #[arg(long = "dep")]
    pub deps: Vec<String>,
    /// Emit machine-readable JSON output
    #[arg(long)]
    pub json: bool,
}

pub(crate) fn run_extract_card_command(
    cli_root: Option<PathBuf>,
    args: ExtractCardArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let kind = match args.kind.trim().to_ascii_lowercase().as_str() {
        "claim" => CardKind::Claim,
        "definition" | "def" => CardKind::Definition,
        other => bail!("invalid `--kind {other}` (expected `claim` or `definition`)"),
    };
    if kind == CardKind::Definition && (args.proof.is_some() || args.proof_file.is_some()) {
        bail!("`--proof` and `--proof-file` cannot be used with `--kind definition`");
    }
    let statement = if args.stdin {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        Some(buf)
    } else if let Some(ref p) = args.statement_file {
        Some(
            std::fs::read_to_string(p)
                .with_context(|| format!("failed reading --statement-file {}", p.display()))?,
        )
    } else {
        args.statement
    };
    let proof = if let Some(ref p) = args.proof_file {
        Some(
            std::fs::read_to_string(p)
                .with_context(|| format!("failed reading --proof-file {}", p.display()))?,
        )
    } else {
        args.proof
    };

    let out = extract_card(
        &root,
        ExtractCardOptions {
            thread: args.thread,
            source_card: args.source_card,
            title: args.title,
            explicit_slug: args.slug,
            kind,
            statement,
            proof,
            copy_conventions: !args.no_copy_conventions,
            extra_conventions: args.extra_conventions,
            copy_sources: args.copy_sources,
            extra_sources: args.extra_sources,
            deps: args.deps,
        },
    )?;

    if args.json {
        println!("{}", serde_json::to_string_pretty(&out)?);
    } else {
        println!("{}", format_extract_summary(&out));
    }
    Ok(())
}

#[derive(Args)]
pub(crate) struct RewireExcerptArgs {
    /// Audited card reference (`<thread>/<card>`) whose `audited_excerpt` should replace direct citations
    pub target: String,
    /// Preview affected active citers without modifying card frontmatter
    #[arg(long)]
    pub dry_run: bool,
}

pub(crate) fn run_rewire_excerpt_command(
    cli_root: Option<PathBuf>,
    args: RewireExcerptArgs,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let (thread, card_slug) = args
        .target
        .split_once('/')
        .map(|(t, c)| (t.trim(), c.trim()))
        .ok_or_else(|| anyhow!("expected `<thread>/<card>` target, got `{}`", args.target))?;
    let ws = Workspace::load(&root)?;
    let card = ws
        .threads
        .get(thread)
        .and_then(|td| td.claims.get(card_slug))
        .ok_or_else(|| anyhow!("unknown card `{thread}/{card_slug}`"))?;
    let audited = card
        .frontmatter
        .audited_excerpt
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            anyhow!(
                "`{thread}/{card_slug}` does not have `audited_excerpt` set (only cards created via `card from-excerpt` can rewire citers)"
            )
        })?
        .to_string();

    let mut citers: Vec<(String, String)> = Vec::new();
    for (t_slug, td) in &ws.threads {
        for (c_slug, c_doc) in &td.claims {
            if t_slug == thread && c_slug == card_slug {
                continue;
            }
            if c_doc.frontmatter.lifecycle != Lifecycle::Active {
                continue;
            }
            if c_doc
                .frontmatter
                .sources
                .iter()
                .any(|s| s.trim() == audited)
            {
                citers.push((t_slug.clone(), c_slug.clone()));
            }
        }
    }

    if citers.is_empty() {
        println!("No active cards directly cite `{audited}`.");
        return Ok(());
    }
    if args.dry_run {
        println!(
            "[dry-run] Would rewire {} active card(s) from `{audited}` -> `{thread}/{card_slug}`:",
            citers.len()
        );
        for (ct, cc) in &citers {
            println!("  - {ct}/{cc}");
        }
        return Ok(());
    }
    for (ct, cc) in &citers {
        let dep_ref = if ct == thread {
            card_slug.to_string()
        } else {
            format!("{thread}/{card_slug}")
        };
        update_claim_link(&root, ct, cc, CardLinkField::Deps, &dep_ref, true)?;
        update_claim_link(&root, ct, cc, CardLinkField::Sources, &audited, false)?;
    }
    println!(
        "Rewired {} active card(s) from `{audited}` -> `{thread}/{card_slug}`: {}",
        citers.len(),
        citers
            .iter()
            .map(|(t, c)| format!("{t}/{c}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    Ok(())
}
