use crate::fsutil::{
    atomic_write_bytes, is_valid_slug, serialize_toml_frontmatter, unique_slug_in,
};
use crate::identifiers::{CardKey, parse_card_ref, parse_source_ref};
use crate::model::*;
use crate::workspace::{
    ThreadData, Workspace, demote_h2_outside_fences, split_frontmatter, write_new_file_exclusive,
};
use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct FromExcerptOutcome {
    pub slug: String,
    pub path: PathBuf,
    pub audited_excerpt: String,
    pub conventions: Vec<String>,
    pub sources: Vec<String>,
    pub warnings: Vec<String>,
    pub direct_citers: Vec<String>,
    pub transitive_citers: Vec<String>,
    pub rewired_citers: Vec<String>,
    pub locked: bool,
}

/// Options for promoting a library excerpt into an audit `claim` card.
#[derive(Debug, Clone, Copy, Default)]
pub struct FromExcerptOptions<'a> {
    pub explicit_slug: Option<&'a str>,
    pub explicit_title: Option<&'a str>,
    pub lock: bool,
    pub force: bool,
    pub rewire: bool,
}

/// Return all active, non-`DeadEnd` cards across the workspace whose `audited_excerpt` points
/// to `<source_id>#<excerpt_slug>`.
pub fn find_active_audit_cards(
    ws: &Workspace,
    source_id: &str,
    excerpt_slug: &str,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (ot_slug, otd) in &ws.threads {
        for (oc_id, ocdoc) in &otd.claims {
            if !ocdoc.is_active_work_card() {
                continue;
            }
            if ocdoc
                .frontmatter
                .audited_excerpt
                .as_deref()
                .is_some_and(|raw| {
                    let (s, e) = parse_source_ref(raw);
                    s == source_id && e == Some(excerpt_slug)
                })
            {
                out.push((ot_slug.clone(), oc_id.clone()));
            }
        }
    }
    out
}

fn collect_excerpt_prereqs_and_conventions(
    ws: &Workspace,
    td: &ThreadData,
    source_id: &str,
    ex_slug: &str,
    ex_doc: &ExcerptDoc,
    canonical_ae: &str,
    warnings: &mut Vec<String>,
) -> (Vec<String>, Vec<String>) {
    let thread = td.slug.as_str();
    let mut sources_set: BTreeSet<String> = BTreeSet::new();
    for raw_ctx in &ex_doc.frontmatter.context {
        let (csid, cex) = crate::library::resolve_excerpt_context_ref(source_id, raw_ctx);
        if csid == source_id && cex == ex_slug {
            continue;
        }
        if ws
            .library
            .excerpts
            .get(csid)
            .and_then(|m| m.get(cex))
            .is_none()
        {
            warnings.push(format!(
                "prerequisite context excerpt `{csid}#{cex}` referenced by `{canonical_ae}` does not exist in `library/excerpts/`"
            ));
        }
        sources_set.insert(format!("{csid}#{cex}"));
    }

    let mut conv_set: BTreeSet<String> = BTreeSet::new();
    for v in ws
        .library
        .walk_excerpt_bfs([(source_id.to_string(), ex_slug.to_string())], None)
    {
        if let Some(cur_ex) = ws
            .library
            .excerpts
            .get(&v.source_id)
            .and_then(|m| m.get(&v.excerpt_slug))
        {
            for ck in &cur_ex.frontmatter.conventions {
                conv_set.insert(ck.clone());
            }
        }
    }

    for ck in &conv_set {
        let in_root = ws.conventions.symbols.contains_key(ck);
        let in_thread = td.conventions.symbols.contains_key(ck);
        if in_root && in_thread {
            warnings.push(format!(
                "convention `{ck}` is shadowed in `threads/{thread}/conventions.toml`; verify notation matches `{canonical_ae}`"
            ));
        } else if !in_root && in_thread {
            warnings.push(format!(
                "convention `{ck}` referenced by `{canonical_ae}` (or its context) is only defined in `threads/{thread}/conventions.toml`; library excerpts require workspace-root `conventions.toml`"
            ));
        } else if !in_root && !in_thread {
            warnings.push(format!(
                "convention `{ck}` referenced by `{canonical_ae}` (or its context) is not defined in `conventions.toml`"
            ));
        }
    }

    (
        sources_set.into_iter().collect(),
        conv_set.into_iter().collect(),
    )
}

fn collect_excerpt_citers(
    ws: &Workspace,
    source_id: &str,
    ex_slug: &str,
) -> (Vec<String>, Vec<String>) {
    let mut direct_set: BTreeSet<CardKey> = BTreeSet::new();
    let mut trans_set: BTreeSet<CardKey> = BTreeSet::new();
    for (ot_slug, otd) in &ws.threads {
        for (oc_id, ocdoc) in &otd.claims {
            if !ocdoc.is_active_work_card() {
                continue;
            }
            let seeds: Vec<(String, String)> = ocdoc
                .frontmatter
                .sources
                .iter()
                .filter_map(|raw| {
                    let (s, e) = parse_source_ref(raw);
                    e.map(|ex| (s.to_string(), ex.to_string()))
                })
                .collect();
            let direct = seeds.iter().any(|(s, e)| s == source_id && e == ex_slug);
            if direct {
                direct_set.insert(CardKey::new(ot_slug, oc_id));
                continue;
            }
            if ws
                .library
                .walk_excerpt_bfs(seeds, None)
                .iter()
                .any(|v| v.source_id == source_id && v.excerpt_slug == ex_slug)
            {
                trans_set.insert(CardKey::new(ot_slug, oc_id));
            }
        }
    }
    let rev_adj = crate::frontier::build_reverse_adjacency(ws);
    let seed_citers: Vec<CardKey> = direct_set.iter().chain(trans_set.iter()).cloned().collect();
    for dk in crate::frontier::collect_dependent_cards(&rev_adj, seed_citers) {
        if ws
            .card(&dk.thread, &dk.card)
            .is_some_and(|d| d.is_active_work_card())
            && !direct_set.contains(&dk)
        {
            trans_set.insert(dk);
        }
    }
    (
        direct_set.into_iter().map(|k| k.to_string()).collect(),
        trans_set.into_iter().map(|k| k.to_string()).collect(),
    )
}

struct PreparedCiterRewire {
    path: PathBuf,
    citer: String,
    dep_ref: String,
    serialized: String,
}

fn prepare_citer_rewires(
    ws: &Workspace,
    thread: &str,
    slug: &str,
    source_id: &str,
    ex_slug: &str,
    direct_citers: &[String],
) -> Result<Vec<PreparedCiterRewire>> {
    let mut prepared = Vec::new();
    for citer in direct_citers {
        let Some((ct, cc)) = citer.split_once('/') else {
            continue;
        };
        if ct == thread && cc == slug {
            continue;
        }
        let Some(ctd) = ws.threads.get(ct) else {
            bail!("rewire target thread `{ct}` not found");
        };
        let citer_path = ctd.dir.join("cards").join(format!("{cc}.md"));
        let raw = fs::read_to_string(&citer_path)
            .with_context(|| format!("read rewire citer {}", citer_path.display()))?;
        let (mut cfm, cbody) = split_frontmatter(&raw)
            .with_context(|| format!("parse frontmatter of rewire citer `{citer}`"))?;
        cfm.sources
            .retain(|x| parse_source_ref(x) != (source_id, Some(ex_slug)));
        let dep_ref = if ct == thread {
            slug.to_string()
        } else {
            format!("{thread}/{slug}")
        };
        if !cfm
            .deps
            .iter()
            .any(|x| parse_card_ref(ct, x) == (thread, slug))
        {
            cfm.deps.push(dep_ref.clone());
        }
        let serialized = serialize_toml_frontmatter(&cfm, &cbody)?;
        prepared.push(PreparedCiterRewire {
            path: citer_path,
            citer: citer.clone(),
            dep_ref,
            serialized,
        });
    }
    Ok(prepared)
}

/// Create a new `claim` card auditing an ingested `library/excerpts/<source>/<slug>.md` theorem.
/// Records `audited_excerpt` (separate from `sources` to avoid circular citations and `suspect`
/// deadlocks), seeds `## Statement` from `ex.verbatim_body`, copies root + transitive context
/// `conventions` (warning on thread-local shadows), links canonicalized prerequisite `context`
/// excerpts (excluding the audited excerpt itself) in `sources`, and when `opts.rewire` is set,
/// rewrites every direct active non-`DeadEnd` citer from `sources` to `deps`.
pub fn create_card_from_excerpt(
    root: &Path,
    thread: &str,
    excerpt_ref: &str,
    opts: FromExcerptOptions<'_>,
) -> Result<FromExcerptOutcome> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    let _locks = crate::fsutil::acquire_domain_locks(
        root,
        &[
            crate::fsutil::LockDomain::Cards,
            crate::fsutil::LockDomain::Evidence,
            crate::fsutil::LockDomain::Conventions,
            crate::fsutil::LockDomain::LibraryIndex,
        ],
    )?;
    let ws = Workspace::load(root)?;
    let Some(td) = ws.threads.get(thread) else {
        bail!("unknown thread `{thread}`");
    };

    let (source_id, ex_opt) = parse_source_ref(excerpt_ref);
    let Some(ex_slug) = ex_opt else {
        bail!("expected `<source>#<excerpt>` reference, got `{excerpt_ref}`");
    };
    let Some(ex_doc) = ws
        .library
        .excerpts
        .get(source_id)
        .and_then(|m| m.get(ex_slug))
    else {
        bail!("unknown library excerpt `{source_id}#{ex_slug}`");
    };

    if crate::library::is_stub_excerpt(ex_doc) {
        bail!(
            "excerpt `{source_id}#{ex_slug}` is empty or still contains the untranscribed starter stub; transcribe the statement before creating an audit card"
        );
    }
    let verbatim = ex_doc.verbatim_body.trim();

    let canonical_ae = format!("{source_id}#{ex_slug}");

    if !opts.force {
        let existing_audits: Vec<String> = find_active_audit_cards(&ws, source_id, ex_slug)
            .into_iter()
            .map(|(t, c)| format!("{t}/{c}"))
            .collect();
        if !existing_audits.is_empty() {
            bail!(
                "excerpt `{canonical_ae}` is already audited by active card(s): {} (pass `--force` to create an additional audit card)",
                existing_audits.join(", ")
            );
        }
    }

    let mut warnings = Vec::new();
    let eff_status = ws.library.effective_excerpt_status(source_id, ex_slug);
    if !eff_status.is_verified() {
        if opts.lock {
            warnings.push(format!(
                "locking statement seeded from unverified (`{}`) excerpt `{canonical_ae}`; confirm the transcription against the source before relying on the lock",
                eff_status.prompt_tag()
            ));
        } else {
            warnings.push(format!(
                "excerpt `{canonical_ae}` is currently `{}` (not yet human-verified against the source)",
                eff_status.prompt_tag()
            ));
        }
    }
    if ex_doc.frontmatter.suspect {
        warnings.push(format!(
            "excerpt `{canonical_ae}` is flagged `suspect`; inspect its `## Notes` and confirm exact hypotheses before finalizing"
        ));
    }
    if let Some(err_note) = ex_doc.frontmatter.erratum_note() {
        let sup = ex_doc
            .frontmatter
            .superseded_by_card()
            .map(|c| format!(" (superseded by `{c}`)"))
            .unwrap_or_default();
        warnings.push(format!(
            "excerpt `{canonical_ae}` has a recorded erratum{sup}: {err_note}"
        ));
    }

    let (sources, conventions) = collect_excerpt_prereqs_and_conventions(
        &ws,
        td,
        source_id,
        ex_slug,
        ex_doc,
        &canonical_ae,
        &mut warnings,
    );
    let (direct_citers, transitive_citers) = collect_excerpt_citers(&ws, source_id, ex_slug);

    let title = opts
        .explicit_title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ex_doc.frontmatter.title.as_str())
        .to_string();

    let cards_dir = td.dir.join("cards");
    fs::create_dir_all(&cards_dir)?;
    let slug = match opts.explicit_slug.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            if !is_valid_slug(s) {
                bail!("invalid card slug `{s}`");
            }
            s.to_string()
        }
        None => unique_slug_in(&cards_dir, ex_slug, ".md"),
    };
    let card_path = cards_dir.join(format!("{slug}.md"));
    if card_path.exists() {
        bail!("card `{thread}/{slug}` already exists");
    }

    let fm = ClaimFrontmatter {
        title,
        kind: CardKind::Claim,
        lifecycle: Lifecycle::Active,
        priority: crate::model::CardPriority::Normal,
        superseded_by: None,
        deps: Vec::new(),
        targets: Vec::new(),
        revisit_when: None,
        conventions: conventions.clone(),
        sources: sources.clone(),
        audited_excerpt: Some(canonical_ae.clone()),
        proof_file: None,
        pdf_file: None,
        lean_file: None,
        lean_decls: Vec::new(),
        checks: Vec::new(),
    };

    let seeded_stmt = demote_h2_outside_fences(verbatim);
    let pages_note = ex_doc
        .frontmatter
        .display_locator()
        .map(|loc| format!(" ({loc})"))
        .unwrap_or_default();
    let mut notes_body = format!(
        "Auditing ingested excerpt `{canonical_ae}`{pages_note} (`library/excerpts/{source_id}/{ex_slug}.md`)."
    );
    if let Some(err_note) = ex_doc.frontmatter.erratum_note() {
        let sup = ex_doc
            .frontmatter
            .superseded_by_card()
            .map(|c| format!(" (superseded by `{c}`)"))
            .unwrap_or_default();
        notes_body.push_str(&format!("\n\n### Excerpt erratum{sup}\n\n{err_note}"));
    }
    if let Some(sa) = ex_doc
        .frontmatter
        .standing_assumptions
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        notes_body.push_str(&format!(
            "\n\n### Excerpt standing assumptions\n\n{}",
            demote_h2_outside_fences(sa)
        ));
    }
    if !ex_doc.frontmatter.defaults.is_empty() {
        notes_body.push_str("\n\n### Excerpt ambient defaults\n");
        for (k, v) in &ex_doc.frontmatter.defaults {
            notes_body.push_str(&format!("\n- `{k} = {v}`"));
        }
    }
    let raw_ex_notes = ex_doc.notes_section.trim();
    if !raw_ex_notes.is_empty() {
        let safe_ex_notes = demote_h2_outside_fences(raw_ex_notes);
        notes_body.push_str(&format!("\n\n### Notes from excerpt\n\n{safe_ex_notes}"));
    }

    let prepared_rewires = if opts.rewire {
        prepare_citer_rewires(&ws, thread, &slug, source_id, ex_slug, &direct_citers)?
    } else {
        Vec::new()
    };
    let rewired_citers: Vec<String> = prepared_rewires.iter().map(|r| r.citer.clone()).collect();

    if opts.rewire && !prepared_rewires.is_empty() {
        notes_body.push_str("\n\n### Rewired direct citers\n");
        for r in &prepared_rewires {
            notes_body.push_str(&format!(
                "\n- `{}` (swapped `{canonical_ae}` -> `{}`)",
                r.citer, r.dep_ref
            ));
        }
    } else if !direct_citers.is_empty() {
        notes_body.push_str("\n\n### Direct citers to rewire after audit\n");
        for citer in &direct_citers {
            if let Some((ct, cc)) = citer.split_once('/') {
                let dep_ref = if ct == thread {
                    slug.clone()
                } else {
                    format!("{thread}/{slug}")
                };
                notes_body.push_str(&format!(
                    "\n- `{citer}`: `autocrank link {ct} {cc} --dep {dep_ref} && autocrank link {ct} {cc} --source {canonical_ae} --unlink`"
                ));
            } else {
                notes_body.push_str(&format!("\n- `{citer}`"));
            }
        }
    }
    notes_body.push_str("\n\nEdits under `## Notes` do not invalidate the Merkle hash.\n");
    let body = format!(
        "\n## Statement\n\n{seeded_stmt}\n\n\
         ## Proof\n\n\
         Write the proof here (or set `proof_file = \"notes/{slug}.tex\"` in frontmatter for a full LaTeX proof).\n\n\
         ## Notes\n\n\
         {notes_body}"
    );
    let content = serialize_toml_frontmatter(&fm, &body)?;
    write_new_file_exclusive(&card_path, content.as_bytes())?;
    for r in &prepared_rewires {
        atomic_write_bytes(&r.path, r.serialized.as_bytes())
            .with_context(|| format!("write rewired citer {}", r.path.display()))?;
    }

    let mut locked = false;
    if opts.lock {
        let ws2 = Workspace::load(root)?;
        super::lock_card_statement(&ws2, thread, &slug, false)?;
        locked = true;
    }

    Ok(FromExcerptOutcome {
        slug,
        path: card_path,
        audited_excerpt: canonical_ae,
        conventions,
        sources,
        warnings,
        direct_citers,
        transitive_citers,
        rewired_citers,
        locked,
    })
}
