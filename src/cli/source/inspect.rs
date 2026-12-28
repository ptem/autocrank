use crate::library::{
    EditExcerptOpts, EffectiveExcerptStatus, LibraryData, closest_tex_env_diff, edit_excerpt,
    format_source_bibtex, list_source_tex_envs, load_library, source_has_local_blob,
    split_excerpt_body, transcript_page_coverage,
};
use crate::model::{LibrarySource, SourceKind};
use crate::workspace::Workspace;
use crate::workspace_ops::build_excerpt_context_prompt;
use crate::workspace_ops::{collect_source_ref_impact, merge_sources, remove_source_or_excerpt};
use anyhow::{Result, anyhow, bail};
use clap::Args;
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

#[derive(Args)]
pub(crate) struct SourceListArgs {
    /// Output format: text | json | bibtex
    #[arg(long, default_value = "text")]
    pub format: String,
    /// Filter sources having excerpts with effective status (verified | draft | ocr_unverified | modified_after_verify | missing_receipt | suspect | erratum | pending)
    #[arg(long)]
    pub status: Option<String>,
    /// Filter by document category: book | paper | notes | formal | reference | pdf | arxiv
    #[arg(long)]
    pub kind: Option<String>,
    /// Filter to sources cited by cards in `<thread>`
    #[arg(long)]
    pub thread: Option<String>,
    /// Built-in subset filter: flagged | missing-blob | unused | pending
    #[arg(long)]
    pub only: Option<String>,
    /// Also list excerpts under each source in text format
    #[arg(long)]
    pub excerpts: bool,
    /// Maximum number of sources to output
    #[arg(long)]
    pub limit: Option<usize>,
    /// Skip the first N matched sources
    #[arg(long, default_value_t = 0)]
    pub offset: usize,
}

#[derive(Serialize)]
struct SourceListExcerptJson {
    slug: String,
    title: String,
    locator: Option<String>,
    effective_status: String,
    suspect: bool,
    erratum: Option<String>,
}

#[derive(Serialize)]
struct SourceListEntryJson {
    id: String,
    citation: String,
    kind: String,
    provenance: String,
    doi: Option<String>,
    arxiv_id: Option<String>,
    url: Option<String>,
    has_local_blob: bool,
    has_transcript: bool,
    scan_flags: Vec<String>,
    excerpt_count: usize,
    pending_count: usize,
    excerpts: Vec<SourceListExcerptJson>,
}

fn matches_status_filter(
    lib: &LibraryData,
    slug: &str,
    ex_slug: &str,
    status_filter: &str,
) -> bool {
    let f = status_filter.trim().to_ascii_lowercase().replace('-', "_");
    let eff = lib.effective_excerpt_status(slug, ex_slug);
    let doc = lib.excerpts.get(slug).and_then(|m| m.get(ex_slug));
    match f.as_str() {
        "suspect" => doc.is_some_and(|d| d.frontmatter.suspect),
        "erratum" => doc.is_some_and(|d| d.frontmatter.has_erratum()),
        "verified" => matches!(eff, EffectiveExcerptStatus::Verified),
        "draft" => matches!(eff, EffectiveExcerptStatus::Draft),
        "ocr_unverified" | "ocr" => matches!(eff, EffectiveExcerptStatus::OcrUnverified),
        "modified_after_verify" | "modified" => {
            matches!(eff, EffectiveExcerptStatus::ModifiedAfterVerify)
        }
        "missing_receipt" => matches!(eff, EffectiveExcerptStatus::MissingReceipt),
        "unreadable_receipt" => matches!(eff, EffectiveExcerptStatus::UnreadableReceipt),
        "pending" | "unverified" => !matches!(eff, EffectiveExcerptStatus::Verified),
        _ => eff.prompt_tag().eq_ignore_ascii_case(&f),
    }
}

fn collect_cited_sources(ws: Option<&Workspace>, thread_filter: Option<&str>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let Some(ws) = ws else {
        return out;
    };
    for (t_slug, td) in &ws.threads {
        if let Some(tf) = thread_filter
            && t_slug != tf
        {
            continue;
        }
        for card in td.claims.values() {
            for s in &card.frontmatter.sources {
                let sid = s.split('#').next().unwrap_or(s).trim();
                if !sid.is_empty() {
                    out.insert(sid.to_string());
                }
            }
            if let Some(ref ae) = card.frontmatter.audited_excerpt {
                let sid = ae.split('#').next().unwrap_or(ae).trim();
                if !sid.is_empty() {
                    out.insert(sid.to_string());
                }
            }
        }
    }
    out
}

pub(super) fn run_source_list(root: &Path, args: SourceListArgs) -> Result<()> {
    let fmt = args.format.trim().to_ascii_lowercase();
    if !matches!(fmt.as_str(), "text" | "json" | "bibtex") {
        bail!("invalid --format `{fmt}` (expected text | json | bibtex)");
    }
    let kind_filter = match args.kind.as_deref() {
        Some(raw) => Some(SourceKind::parse(raw).ok_or_else(|| {
            anyhow!("invalid --kind `{raw}` (expected book | paper | notes | formal | reference | pdf | arxiv)")
        })?),
        None => None,
    };
    let only_filter = match args.only.as_deref() {
        Some(raw) => {
            let norm = raw.trim().to_ascii_lowercase();
            if !matches!(
                norm.as_str(),
                "flagged" | "missing-blob" | "unused" | "pending"
            ) {
                bail!(
                    "invalid --only `{raw}` (expected flagged | missing-blob | unused | pending)"
                );
            }
            Some(norm)
        }
        None => None,
    };

    let needs_ws = args.thread.is_some() || only_filter.as_deref() == Some("unused");
    let ws = if needs_ws {
        Some(Workspace::load(root)?)
    } else {
        Workspace::load(root).ok()
    };
    let lib = load_library(root);
    let thread_cited = args
        .thread
        .as_deref()
        .map(|t| collect_cited_sources(ws.as_ref(), Some(t)));
    let all_cited = if only_filter.as_deref() == Some("unused") {
        Some(collect_cited_sources(ws.as_ref(), None))
    } else {
        None
    };

    let mut matched: Vec<(&String, &LibrarySource)> = Vec::new();
    for (slug, src) in &lib.index.sources {
        if let Some(kf) = kind_filter
            && src.effective_kind() != kf
        {
            continue;
        }
        if let Some(ref tc) = thread_cited
            && !tc.contains(slug)
        {
            continue;
        }
        if let Some(ref sf) = args.status {
            let any_match = lib
                .excerpts
                .get(slug)
                .is_some_and(|m| m.keys().any(|ex| matches_status_filter(&lib, slug, ex, sf)));
            if !any_match {
                continue;
            }
        }
        if let Some(ref only) = only_filter {
            let keep = match only.as_str() {
                "flagged" => {
                    !src.scan_flags.is_empty()
                        || lib.excerpts.get(slug).is_some_and(|m| {
                            m.values()
                                .any(|d| d.frontmatter.suspect || d.frontmatter.has_erratum())
                        })
                }
                "missing-blob" => src.expects_pdf_blob() && !source_has_local_blob(root, slug, src),
                "unused" => all_cited.as_ref().is_none_or(|c| !c.contains(slug)),
                "pending" => lib
                    .excerpts
                    .get(slug)
                    .is_some_and(|m| m.keys().any(|ex| !lib.is_excerpt_verified(slug, ex))),
                _ => true,
            };
            if !keep {
                continue;
            }
        }
        matched.push((slug, src));
    }

    let total = matched.len();
    let sliced: Vec<(&String, &LibrarySource)> = matched
        .into_iter()
        .skip(args.offset)
        .take(args.limit.unwrap_or(usize::MAX))
        .collect();

    if fmt == "bibtex" {
        for (slug, src) in &sliced {
            println!("{}", format_source_bibtex(slug, src));
        }
        return Ok(());
    }

    if fmt == "json" {
        let mut rows = Vec::with_capacity(sliced.len());
        for (slug, src) in &sliced {
            let ex_map = lib.excerpts.get(*slug);
            let mut ex_rows = Vec::new();
            let mut pending = 0usize;
            if let Some(m) = ex_map {
                for (ex_slug, doc) in m {
                    let eff = lib.effective_excerpt_status(slug, ex_slug);
                    if !matches!(eff, EffectiveExcerptStatus::Verified) {
                        pending += 1;
                    }
                    ex_rows.push(SourceListExcerptJson {
                        slug: ex_slug.clone(),
                        title: doc.frontmatter.title.clone(),
                        locator: doc.frontmatter.display_locator(),
                        effective_status: eff.prompt_tag().to_string(),
                        suspect: doc.frontmatter.suspect,
                        erratum: doc.frontmatter.erratum.clone(),
                    });
                }
            }
            rows.push(SourceListEntryJson {
                id: (*slug).clone(),
                citation: src.citation.clone(),
                kind: src.effective_kind().label().to_string(),
                provenance: src.provenance.label().to_string(),
                doi: src.doi.clone(),
                arxiv_id: src.arxiv_id.clone(),
                url: src.url.clone(),
                has_local_blob: source_has_local_blob(root, slug, src),
                has_transcript: src.transcript.is_some(),
                scan_flags: src.scan_flags.clone(),
                excerpt_count: ex_rows.len(),
                pending_count: pending,
                excerpts: ex_rows,
            });
        }
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(());
    }

    if sliced.is_empty() {
        if total == 0 && lib.index.sources.is_empty() {
            println!("Library is empty. Run `autocrank source add <arxiv-id|pdf>`.");
        } else {
            println!("No library sources matched the requested filters ({total} total matched).");
        }
        return Ok(());
    }

    for (slug, src) in &sliced {
        let ex_count = lib.excerpts.get(*slug).map_or(0, |m| m.len());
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
        if args.excerpts
            && let Some(m) = lib.excerpts.get(*slug)
        {
            for (ex_slug, doc) in m {
                let eff = lib.effective_excerpt_status(slug, ex_slug);
                let loc = doc
                    .frontmatter
                    .display_locator()
                    .map(|l| format!(" ({l})"))
                    .unwrap_or_default();
                let warn = if doc.frontmatter.suspect {
                    " [SUSPECT]"
                } else if doc.frontmatter.has_erratum() {
                    " [ERRATUM]"
                } else {
                    ""
                };
                println!(
                    "      #{:<22} [{}] {}{}{}",
                    ex_slug,
                    eff.prompt_tag(),
                    doc.frontmatter.title,
                    loc,
                    warn
                );
            }
        }
    }
    if sliced.len() < total {
        println!(
            "\nShowing {} of {total} matched source(s) (offset {}).",
            sliced.len(),
            args.offset
        );
    }
    Ok(())
}

#[derive(Args)]
pub(crate) struct SourceShowArgs {
    /// Source slug (`<id>`) or excerpt reference (`<id>#<slug>`)
    pub target: String,
    /// Emit machine-readable JSON
    #[arg(long)]
    pub json: bool,
    /// For an excerpt, print the full self-contained context prompt (conventions + transitive context)
    #[arg(long)]
    pub with_context: bool,
    /// For an excerpt, compare its verbatim body against the closest unpacked `.tex` theorem environment
    #[arg(long)]
    pub diff: bool,
    /// For a source with unpacked `.tex`, list all discovered theorem environments with indices and `\label`s
    #[arg(long)]
    pub tex_envs: bool,
    /// Print a short preview of page 1 / transcript text for fast triage
    #[arg(long)]
    pub digest: bool,
}

#[derive(Serialize)]
struct SourceShowJson {
    id: String,
    citation: String,
    kind: String,
    provenance: String,
    doi: Option<String>,
    arxiv_id: Option<String>,
    url: Option<String>,
    identifier: Option<String>,
    ref_note: String,
    has_local_blob: bool,
    blob_bytes: Option<u64>,
    transcript: Option<String>,
    transcript_pages: Vec<String>,
    scan_flags: Vec<String>,
    citing_cards: Vec<String>,
    audited_by_cards: Vec<String>,
    excerpts: Vec<SourceListExcerptJson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tex_envs: Option<Vec<crate::library::TexEnvEntry>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    digest: Option<String>,
}

#[derive(Serialize)]
struct ExcerptShowJson {
    source_id: String,
    excerpt_slug: String,
    title: String,
    locator: Option<String>,
    pages: Option<String>,
    page_start: Option<u32>,
    effective_status: String,
    suspect: bool,
    erratum: Option<String>,
    superseded_by: Option<String>,
    context: Vec<String>,
    conventions: Vec<String>,
    verbatim: String,
    notes: String,
    citing_cards: Vec<String>,
    audited_by_cards: Vec<String>,
}

fn read_source_digest(root: &Path, slug: &str, src: &LibrarySource) -> Option<String> {
    const MAX_DIGEST_BYTES: u64 = 16 * 1024 * 1024;
    if let Some(ref tr) = src.transcript
        && let Ok(tr_sub) = crate::library::validate_library_subpath(tr, "transcripts")
        && let Ok(p) =
            crate::fsutil::safe_join_strict_child_anchored(root, "library/transcripts", &tr_sub)
        && let Ok(bytes) = crate::fsutil::read_regular_file_bounded(&p, MAX_DIGEST_BYTES)
        && let Ok(text) = String::from_utf8(bytes)
    {
        let trimmed: String = text.chars().take(1200).collect();
        return Some(trimmed);
    }
    let default_tc = format!("cache/{slug}.pages.txt");
    let tc = src.text_cache.as_deref().unwrap_or(&default_tc);
    if let Ok(tc_sub) = crate::library::validate_library_subpath(tc, "cache")
        && let Ok(p) =
            crate::fsutil::safe_join_strict_child_anchored(root, "library/cache", &tc_sub)
        && let Ok(bytes) = crate::fsutil::read_regular_file_bounded(&p, MAX_DIGEST_BYTES)
        && let Ok(text) = String::from_utf8(bytes)
    {
        let trimmed: String = text.chars().take(1200).collect();
        return Some(trimmed);
    }
    None
}

fn show_single_excerpt(
    root: &Path,
    source_id: &str,
    ex_slug: &str,
    args: &SourceShowArgs,
) -> Result<()> {
    let lib = load_library(root);
    let doc = lib
        .excerpts
        .get(source_id)
        .and_then(|m| m.get(ex_slug))
        .ok_or_else(|| anyhow!("unknown excerpt `{source_id}#{ex_slug}`"))?;
    let eff = lib.effective_excerpt_status(source_id, ex_slug);
    let (verbatim, notes) = split_excerpt_body(&doc.body);
    let impact = collect_source_ref_impact(root, source_id, Some(ex_slug));

    if args.json {
        let out = ExcerptShowJson {
            source_id: source_id.to_string(),
            excerpt_slug: ex_slug.to_string(),
            title: doc.frontmatter.title.clone(),
            locator: doc.frontmatter.display_locator(),
            pages: doc.frontmatter.pages.clone(),
            page_start: doc.frontmatter.page_start,
            effective_status: eff.prompt_tag().to_string(),
            suspect: doc.frontmatter.suspect,
            erratum: doc.frontmatter.erratum.clone(),
            superseded_by: doc.frontmatter.superseded_by.clone(),
            context: doc.frontmatter.context.clone(),
            conventions: doc.frontmatter.conventions.clone(),
            verbatim: verbatim.trim().to_string(),
            notes: notes.trim().to_string(),
            citing_cards: impact.citing_cards,
            audited_by_cards: impact.audited_by_cards,
        };
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    if args.with_context {
        let ws = Workspace::load(root)?;
        if let Some(prompt) = build_excerpt_context_prompt(&ws, source_id, ex_slug) {
            println!("{prompt}");
            return Ok(());
        }
    }

    println!(
        "{source_id}#{ex_slug} [{}]: {}",
        eff.prompt_tag(),
        doc.frontmatter.title
    );
    if let Some(loc) = doc.frontmatter.display_locator() {
        println!("  Locator: {loc}");
    }
    if doc.frontmatter.suspect {
        println!("  WARNING: flagged SUSPECT (pauses dependent Frontier and Cook runs)");
    }
    if let Some(ref err) = doc.frontmatter.erratum {
        println!("  Erratum: {err}");
    }
    if !doc.frontmatter.context.is_empty() {
        println!("  Context: {}", doc.frontmatter.context.join(", "));
    }
    if !doc.frontmatter.conventions.is_empty() {
        println!("  Conventions: {}", doc.frontmatter.conventions.join(", "));
    }
    if !impact.citing_cards.is_empty() {
        println!("  Cited by: {}", impact.citing_cards.join(", "));
    }
    if !impact.audited_by_cards.is_empty() {
        println!("  Audited by: {}", impact.audited_by_cards.join(", "));
    }
    println!("\n{}\n", verbatim.trim());
    if !notes.trim().is_empty() {
        println!("## Notes\n\n{}\n", notes.trim());
    }

    if args.diff {
        match closest_tex_env_diff(root, source_id, &verbatim) {
            Some((env, true)) => {
                println!(
                    "== TeX diff: EXACT match with env #{} (\\begin{{{}}}{}) ==",
                    env.index,
                    env.env_name,
                    env.label
                        .as_deref()
                        .map(|l| format!(" \\label{{{l}}}"))
                        .unwrap_or_default()
                );
            }
            Some((env, false)) => {
                println!(
                    "== Closest TeX env #{} (\\begin{{{}}}{}) ==",
                    env.index,
                    env.env_name,
                    env.label
                        .as_deref()
                        .map(|l| format!(" \\label{{{l}}}"))
                        .unwrap_or_default()
                );
                println!("{}", env.full_block.trim());
            }
            None => {
                println!("== TeX diff: no unpacked `.tex` theorem environments available ==");
            }
        }
    }
    Ok(())
}

pub(super) fn run_source_show(root: &Path, args: SourceShowArgs) -> Result<()> {
    if let Some((sid, ex)) = args.target.split_once('#') {
        return show_single_excerpt(root, sid.trim(), ex.trim(), &args);
    }
    let source_id = args.target.trim();
    let lib = load_library(root);
    let src = lib
        .index
        .sources
        .get(source_id)
        .ok_or_else(|| anyhow!("unknown library source `{source_id}`"))?;
    let impact = collect_source_ref_impact(root, source_id, None);
    let has_blob = source_has_local_blob(root, source_id, src);
    let blob_bytes = crate::library::resolve_local_pdf_blob(root, source_id, src)
        .ok()
        .and_then(|p| fs::metadata(p).ok().map(|m| m.len()));
    let tr_pages = transcript_page_coverage(root, src);
    let tex_envs = if args.tex_envs {
        Some(list_source_tex_envs(root, source_id)?)
    } else {
        None
    };
    let digest = if args.digest {
        read_source_digest(root, source_id, src)
    } else {
        None
    };

    if args.json {
        let mut ex_rows = Vec::new();
        if let Some(m) = lib.excerpts.get(source_id) {
            for (ex_slug, doc) in m {
                ex_rows.push(SourceListExcerptJson {
                    slug: ex_slug.clone(),
                    title: doc.frontmatter.title.clone(),
                    locator: doc.frontmatter.display_locator(),
                    effective_status: lib
                        .effective_excerpt_status(source_id, ex_slug)
                        .prompt_tag()
                        .to_string(),
                    suspect: doc.frontmatter.suspect,
                    erratum: doc.frontmatter.erratum.clone(),
                });
            }
        }
        let out = SourceShowJson {
            id: source_id.to_string(),
            citation: src.citation.clone(),
            kind: src.effective_kind().label().to_string(),
            provenance: src.provenance.label().to_string(),
            doi: src.doi.clone(),
            arxiv_id: src.arxiv_id.clone(),
            url: src.url.clone(),
            identifier: src.identifier.clone(),
            ref_note: src.ref_note.clone(),
            has_local_blob: has_blob,
            blob_bytes,
            transcript: src.transcript.clone(),
            transcript_pages: tr_pages,
            scan_flags: src.scan_flags.clone(),
            citing_cards: impact.citing_cards,
            audited_by_cards: impact.audited_by_cards,
            excerpts: ex_rows,
            tex_envs,
            digest,
        };
        println!("{}", serde_json::to_string_pretty(&out)?);
        return Ok(());
    }

    println!(
        "{source_id} [{}, {}]: {}",
        src.effective_kind().label(),
        src.provenance.label(),
        src.citation
    );
    if let Some(ref ax) = src.arxiv_id {
        println!("  arXiv: {ax}");
    }
    if let Some(ref d) = src.doi {
        println!("  DOI: {d}");
    }
    if let Some(ref u) = src.url {
        println!("  URL: {u}");
    }
    if let Some(ref id) = src.identifier {
        println!("  Identifier: {id}");
    }
    if !src.ref_note.trim().is_empty() {
        println!("  Note: {}", src.ref_note.trim());
    }
    if src.expects_pdf_blob() {
        if let Some(bytes) = blob_bytes {
            println!("  Local PDF: present ({} KB)", bytes / 1024);
        } else {
            println!("  Local PDF: MISSING (run `autocrank source fetch {source_id}`)");
        }
    }
    if let Some(ref tr) = src.transcript {
        if tr_pages.is_empty() {
            println!("  Transcript: {tr}");
        } else {
            println!("  Transcript: {tr} (pages: {})", tr_pages.join(", "));
        }
    }
    if !src.scan_flags.is_empty() {
        println!("  Scan flags ({}):", src.scan_flags.len());
        for f in &src.scan_flags {
            println!("    - {f}");
        }
    }
    if !impact.citing_cards.is_empty() {
        println!("  Cited by: {}", impact.citing_cards.join(", "));
    }
    if !impact.audited_by_cards.is_empty() {
        println!("  Audited by: {}", impact.audited_by_cards.join(", "));
    }
    if let Some(m) = lib.excerpts.get(source_id) {
        println!("  Excerpts ({}):", m.len());
        for (ex_slug, doc) in m {
            let eff = lib.effective_excerpt_status(source_id, ex_slug);
            let loc = doc
                .frontmatter
                .display_locator()
                .map(|l| format!(" ({l})"))
                .unwrap_or_default();
            println!(
                "    - {source_id}#{ex_slug} [{}] {}{}",
                eff.prompt_tag(),
                doc.frontmatter.title,
                loc
            );
        }
    }
    if let Some(envs) = tex_envs {
        println!(
            "\n== Unpacked .tex theorem environments ({}) ==",
            envs.len()
        );
        for env in envs {
            let lbl = env
                .label
                .as_deref()
                .map(|l| format!(" \\label{{{l}}}"))
                .unwrap_or_default();
            println!(
                "  #{:<3} [{}]{lbl}  {}",
                env.index, env.env_name, env.preview
            );
        }
    }
    if let Some(dig) = digest {
        println!("\n== Digest preview ==\n{dig}");
    }
    Ok(())
}

#[derive(Args)]
pub(crate) struct SourceEditExcerptArgs {
    pub source: String,
    pub excerpt: String,
    #[arg(long)]
    pub title: Option<String>,
    #[arg(long)]
    pub pages: Option<String>,
    #[arg(long)]
    pub page: Option<u32>,
    #[arg(long)]
    pub locator: Option<String>,
    /// Replacement verbatim statement body (mutually exclusive with --stdin)
    #[arg(long, conflicts_with = "stdin")]
    pub body: Option<String>,
    /// Read replacement verbatim statement body from stdin
    #[arg(long)]
    pub stdin: bool,
    /// Add prerequisite context excerpt link(s) (repeatable)
    #[arg(long = "add-context")]
    pub add_context: Vec<String>,
    /// Remove prerequisite context excerpt link(s) (repeatable)
    #[arg(long = "rm-context")]
    pub rm_context: Vec<String>,
    /// Add workspace-root convention key(s) (repeatable)
    #[arg(long = "add-conv")]
    pub add_conv: Vec<String>,
    /// Remove workspace-root convention key(s) (repeatable)
    #[arg(long = "rm-conv")]
    pub rm_conv: Vec<String>,
    /// Append a bullet into unhashed `## Notes` (preserves verification receipts)
    #[arg(long = "append-note")]
    pub append_note: Option<String>,
    /// Set inline standing assumptions on this excerpt (hashed into verification receipt)
    #[arg(
        long = "standing-assumptions",
        conflicts_with = "clear_standing_assumptions"
    )]
    pub standing_assumptions: Option<String>,
    /// Clear inline standing assumptions on this excerpt
    #[arg(long = "clear-standing-assumptions")]
    pub clear_standing_assumptions: bool,
    /// Set inline convention default (`key=value`, repeatable; hashed into verification receipt)
    #[arg(long = "default")]
    pub set_defaults: Vec<String>,
    /// Remove inline convention default key (repeatable)
    #[arg(long = "unset-default")]
    pub unset_defaults: Vec<String>,
}

pub(super) fn run_source_edit_excerpt(root: &Path, mut args: SourceEditExcerptArgs) -> Result<()> {
    if args.stdin {
        use std::io::Read;
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf)?;
        args.body = Some(buf);
    }
    let parsed_defaults = super::parse_cli_default_pairs(&args.set_defaults)?;
    let sa_patch = if args.clear_standing_assumptions {
        Some(None)
    } else {
        args.standing_assumptions.as_deref().map(Some)
    };
    let any_edit = args.title.is_some()
        || args.pages.is_some()
        || args.page.is_some()
        || args.locator.is_some()
        || args.body.is_some()
        || !args.add_context.is_empty()
        || !args.rm_context.is_empty()
        || !args.add_conv.is_empty()
        || !args.rm_conv.is_empty()
        || args.append_note.is_some()
        || sa_patch.is_some()
        || !parsed_defaults.is_empty()
        || !args.unset_defaults.is_empty();
    if !any_edit {
        bail!(
            "no edits specified; pass at least one of --title, --pages, --page, --locator, --body/--stdin, --add-context, --rm-context, --add-conv, --rm-conv, --append-note, --standing-assumptions, --clear-standing-assumptions, --default, --unset-default"
        );
    }
    let out = edit_excerpt(
        root,
        &args.source,
        &args.excerpt,
        &EditExcerptOpts {
            title: args.title.as_deref(),
            pages: args.pages.as_deref(),
            page_start: args.page,
            locator: args.locator.as_deref(),
            body: args.body.as_deref(),
            add_context: &args.add_context,
            rm_context: &args.rm_context,
            add_conv: &args.add_conv,
            rm_conv: &args.rm_conv,
            append_note: args.append_note.as_deref(),
            standing_assumptions: sa_patch,
            set_defaults: &parsed_defaults,
            unset_defaults: &args.unset_defaults,
        },
    )?;
    let status_tag = if out.auto_verified {
        "[verified: OpenedTexExact]".to_string()
    } else {
        format!("[{}]", out.final_status.label())
    };
    let short_hash = &out.body_hash[..7.min(out.body_hash.len())];
    let note = if out.body_changed {
        format!("verbatim body updated, hash {short_hash}")
    } else {
        format!("metadata/notes updated, receipt preserved, hash {short_hash}")
    };
    println!(
        "Updated excerpt `{}#{}` {status_tag} ({note})",
        args.source, args.excerpt
    );
    Ok(())
}

pub(super) fn run_source_remove(
    root: &Path,
    target: &str,
    force: bool,
    dry_run: bool,
) -> Result<()> {
    let impact = remove_source_or_excerpt(root, target, force, dry_run)?;
    if dry_run {
        println!(
            "[dry-run] Would remove `{target}` (citers: {} card(s), {} audit card(s), {} excerpt(s)).",
            impact.citing_cards.len(),
            impact.audited_by_cards.len(),
            impact.context_excerpts.len()
        );
    } else {
        println!("Removed `{target}` from library.");
        if !impact.is_empty() {
            eprintln!(
                "[warn] `{target}` was still referenced by {} card(s) and {} excerpt(s); unlink or rewire stale references.",
                impact.citing_cards.len(),
                impact.context_excerpts.len()
            );
        }
    }
    Ok(())
}

pub(super) fn run_source_merge(
    root: &Path,
    src: &str,
    dst: &str,
    dry_run: bool,
    json: bool,
) -> Result<()> {
    let summary = merge_sources(root, src, dst, dry_run)?;
    if json {
        println!("{}", serde_json::to_string_pretty(&summary)?);
        return Ok(());
    }
    if dry_run {
        println!(
            "[dry-run] Would merge `{}` into `{}`: {} excerpt(s), {} reference file(s) to rewrite.",
            summary.from, summary.to, summary.moved_excerpts, summary.rewritten_files
        );
    } else {
        println!(
            "Merged `{}` into `{}` ({} excerpt(s), {} receipt(s) moved, {} file(s) rewired).",
            summary.from,
            summary.to,
            summary.moved_excerpts,
            summary.moved_receipts,
            summary.rewritten_files
        );
    }
    Ok(())
}
