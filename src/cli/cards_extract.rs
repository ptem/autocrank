use crate::cli::resolve_root;
use crate::model::CardKind;
use crate::workspace::{ExtractCardOptions, extract_card, format_extract_summary};
use anyhow::{Context, Result, bail};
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
