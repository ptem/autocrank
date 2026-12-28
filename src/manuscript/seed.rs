use super::model::{
    CardEnvKind, CardRenderMode, ManuscriptEngine, ManuscriptFormatConfig, ManuscriptStartPreset,
    PaperItem, PaperManifest, PaperPreset, PaperSection, load_paper_manifest, manuscript_dir,
    save_paper_manifest, validate_manuscript_slug,
};
use super::sync::{CardSyncAction, sync_manuscript_files};
use crate::merkle::{CardKey, WorkspaceEvaluation, parse_card_ref};
use crate::model::CardKind;
use crate::workspace::Workspace;
use crate::workspace_ops::{PrereqPathOptions, collect_card_prereq_paths};
use anyhow::{Result, anyhow, bail};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub enum SeedTarget {
    Thread(String),
    Prereqs { thread: String, card: String },
}

#[derive(Debug, Clone)]
pub struct CreateManuscriptOptions {
    pub slug: String,
    pub title: String,
    pub authors: Vec<String>,
    pub engine: ManuscriptEngine,
    pub preset: ManuscriptStartPreset,
    pub abstract_text: Option<String>,
    pub seed: Option<SeedTarget>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SeedOutcome {
    pub slug: String,
    pub added_cards: Vec<String>,
    pub skipped_existing: usize,
    pub section_count: usize,
}

fn kind_sort_rank(kind: CardKind) -> u8 {
    match kind {
        CardKind::Definition => 0,
        CardKind::Claim => 1,
        CardKind::Example => 2,
        CardKind::DeadEnd => 3,
    }
}

/// Topologically sort canonical `thread/card` keys (dependencies before dependents), breaking ties
/// cleanly by card kind (`Definition` < `Claim` < `Example`) then canonical key.
fn topo_sort_card_refs(ws: &Workspace, refs: &[String]) -> Vec<String> {
    let mut deps: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for card_ref in refs {
        let Some((th, cid)) = card_ref.split_once('/') else {
            continue;
        };
        let Some(doc) = ws.card(th, cid) else {
            continue;
        };
        let entry = deps.entry(card_ref.clone()).or_default();
        for raw_dep in &doc.frontmatter.deps {
            let (dt, dc) = parse_card_ref(th, raw_dep);
            entry.insert(format!("{dt}/{dc}"));
        }
    }
    crate::dag::kahn_topo_sort_by_key(refs, &deps, |r| {
        r.split_once('/')
            .and_then(|(t, c)| ws.card(t, c))
            .map(|d| kind_sort_rank(d.frontmatter.kind))
            .unwrap_or(2)
    })
}

/// Create a new manuscript using a creation-time preset (`Notes` or `Paper`) and optional initial
/// card seed (`--thread` or `--for`). Presets only configure initial files and are never persisted
/// as a runtime mode flag.
pub fn create_manuscript_with_options(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    opts: CreateManuscriptOptions,
) -> Result<PathBuf> {
    validate_manuscript_slug(&opts.slug)?;
    let _ms_lock =
        crate::fsutil::acquire_domain_lock(&ws.root, crate::fsutil::LockDomain::Manuscript)?;
    let dir = manuscript_dir(&ws.root, &opts.slug)?;
    if dir.join("paper.toml").exists() {
        bail!("manuscript `{}` already exists", opts.slug);
    }
    let clean_title = opts.title.trim();
    if clean_title.is_empty() {
        bail!("manuscript title cannot be empty");
    }

    let (format, abstract_prose) = match opts.preset {
        ManuscriptStartPreset::Notes => (
            Some(ManuscriptFormatConfig {
                preset: Some(PaperPreset::Article),
                ..Default::default()
            }),
            opts.abstract_text
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|_| "abstract".to_string()),
        ),
        ManuscriptStartPreset::Paper => (None, Some("abstract".to_string())),
    };

    fs::create_dir_all(&dir)?;
    let intro_text = match opts.preset {
        ManuscriptStartPreset::Notes => "Working notes and proof outline.".to_string(),
        ManuscriptStartPreset::Paper => {
            "State the main result and outline the structure of the paper here.".to_string()
        }
    };

    let manifest = PaperManifest {
        title: clean_title.to_string(),
        authors: opts.authors,
        engine: opts.engine,
        format,
        notation: None,
        abstract_prose: abstract_prose.clone(),
        sections: vec![PaperSection {
            id: "sec-1".to_string(),
            title: "Introduction".to_string(),
            level: 1,
            appendix: false,
            items: vec![PaperItem::Prose {
                prose: "prose-intro".to_string(),
                label: Some("Introduction".to_string()),
                setup: false,
                extra: BTreeMap::new(),
            }],
            subsections: Vec::new(),
            extra: BTreeMap::new(),
        }],
        extra: BTreeMap::new(),
    };
    if let Some(ref seed_target) = opts.seed {
        validate_seed_target(ws, seed_target)?;
    }

    save_paper_manifest(&ws.root, &opts.slug, &manifest)?;

    let mut prose_init = BTreeMap::new();
    prose_init.insert("prose-intro".to_string(), intro_text);
    if let Some(abs_id) = abstract_prose {
        let abs_body = opts
            .abstract_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Summarize the main results of this manuscript.")
            .to_string();
        prose_init.insert(abs_id, abs_body);
    }

    let src_path = sync_manuscript_files(
        ws,
        ws_eval,
        &opts.slug,
        &CardSyncAction::PreserveExisting,
        &prose_init,
    )
    .map_err(|e| anyhow!("failed initializing manuscript `{}`: {e}", opts.slug))?;

    if let Some(seed_target) = opts.seed {
        seed_manuscript(ws, ws_eval, &opts.slug, seed_target)?;
    }

    Ok(src_path)
}

fn validate_seed_target(ws: &Workspace, target: &SeedTarget) -> Result<()> {
    match target {
        SeedTarget::Thread(th) => {
            let td = ws
                .threads
                .get(th)
                .ok_or_else(|| anyhow!("unknown thread `{th}`"))?;
            if !td.parse_errors.is_empty() {
                bail!(
                    "cannot seed thread `{th}` because {} card(s) failed to parse: {}",
                    td.parse_errors.len(),
                    td.parse_errors.join("; ")
                );
            }
        }
        SeedTarget::Prereqs { thread, card } => {
            let td = ws
                .threads
                .get(thread)
                .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
            if !td.parse_errors.is_empty() {
                bail!(
                    "cannot seed prerequisites of `{thread}/{card}` because {} card(s) in `{thread}` failed to parse: {}",
                    td.parse_errors.len(),
                    td.parse_errors.join("; ")
                );
            }
            if !td.claims.contains_key(card) {
                bail!("unknown card `{thread}/{card}`");
            }
        }
    }
    Ok(())
}

/// Seed active non-dead-end cards from a thread or a card's prerequisites into an existing
/// manuscript in topological dependency order, skipping cards already placed.
pub fn seed_manuscript(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    target: SeedTarget,
) -> Result<SeedOutcome> {
    validate_seed_target(ws, &target)?;
    let mut manifest = load_paper_manifest(&ws.root, slug)?;

    let (section_title, raw_refs): (String, Vec<String>) = match &target {
        SeedTarget::Thread(th) => {
            let td = ws
                .threads
                .get(th)
                .ok_or_else(|| anyhow!("unknown thread `{th}`"))?;
            let refs: Vec<String> = td
                .claims
                .iter()
                .filter(|(_, d)| d.is_active_work_card())
                .map(|(cid, _)| format!("{th}/{cid}"))
                .collect();
            (td.config.title.clone(), refs)
        }
        SeedTarget::Prereqs { thread, card } => {
            let td = ws
                .threads
                .get(thread)
                .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
            let root_doc = td
                .claims
                .get(card)
                .ok_or_else(|| anyhow!("unknown card `{thread}/{card}`"))?;
            let prereqs = collect_card_prereq_paths(
                ws,
                [CardKey::new(thread, card)],
                PrereqPathOptions {
                    include_global_configs: false,
                    include_thread_configs: false,
                    include_formal_thread_configs: false,
                    include_evidence: false,
                    include_routes: false,
                    include_check_dirs: false,
                    include_transcripts: false,
                    only_existing_deps: true,
                    skip_dead_end_expansion: true,
                    skip_audited_excerpt: false,
                },
            );
            let refs: Vec<String> = prereqs
                .cards
                .into_iter()
                .filter_map(|k| {
                    let doc = ws.card(&k.thread, &k.card)?;
                    (doc.is_active_work_card()).then(|| format!("{}/{}", k.thread, k.card))
                })
                .collect();
            (root_doc.frontmatter.title.clone(), refs)
        }
    };

    let ordered = topo_sort_card_refs(ws, &raw_refs);
    let already_placed: BTreeSet<String> = manifest
        .placed_cards()
        .into_iter()
        .map(|(c, _, _, _)| c)
        .collect();
    let mut defs_to_add = Vec::new();
    let mut main_to_add = Vec::new();
    let mut skipped_existing = 0usize;

    for r in ordered {
        if already_placed.contains(&r) {
            skipped_existing += 1;
            continue;
        }
        let is_def = r
            .split_once('/')
            .and_then(|(t, c)| ws.card(t, c))
            .is_some_and(|d| d.frontmatter.kind == CardKind::Definition);
        if is_def {
            defs_to_add.push(r);
        } else {
            main_to_add.push(r);
        }
    }

    let mut added_cards = Vec::new();
    let make_card_item = |card: String| PaperItem::Card {
        card,
        mode: CardRenderMode::Full,
        env: CardEnvKind::Auto,
        slot: None,
        display_title: None,
        backing: Vec::new(),
        extra: BTreeMap::new(),
    };

    let next_sec_id = |secs: &[PaperSection]| -> String {
        let mut n = secs.len() + 1;
        loop {
            let cand = format!("sec-{n}");
            if !secs.iter().any(|s| s.id == cand) {
                return cand;
            }
            n += 1;
        }
    };

    if !defs_to_add.is_empty() {
        let sec_id = next_sec_id(&manifest.sections);
        let items: Vec<PaperItem> = defs_to_add.iter().cloned().map(make_card_item).collect();
        added_cards.extend(defs_to_add);
        manifest.sections.push(PaperSection {
            id: sec_id,
            title: "Preliminaries and definitions".to_string(),
            level: 1,
            appendix: false,
            items,
            subsections: Vec::new(),
            extra: BTreeMap::new(),
        });
    }
    if !main_to_add.is_empty() {
        let sec_id = next_sec_id(&manifest.sections);
        let items: Vec<PaperItem> = main_to_add.iter().cloned().map(make_card_item).collect();
        added_cards.extend(main_to_add);
        let title = if section_title.trim().is_empty() {
            "Main results".to_string()
        } else {
            section_title
        };
        manifest.sections.push(PaperSection {
            id: sec_id,
            title,
            level: 1,
            appendix: false,
            items,
            subsections: Vec::new(),
            extra: BTreeMap::new(),
        });
    }

    if !added_cards.is_empty() {
        manifest.ensure_unique_slots();
        save_paper_manifest(&ws.root, slug, &manifest)?;
        sync_manuscript_files(
            ws,
            ws_eval,
            slug,
            &CardSyncAction::PreserveExisting,
            &BTreeMap::new(),
        )?;
    }

    Ok(SeedOutcome {
        slug: slug.to_string(),
        added_cards,
        skipped_existing,
        section_count: manifest.sections.len(),
    })
}

/// Create a new workspace-level manuscript under `manuscripts/<slug>/` using the default Paper
/// starting preset (`amsart` + abstract + Introduction section).
#[cfg(test)]
pub fn create_manuscript(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    title: &str,
    authors: Vec<String>,
    engine: ManuscriptEngine,
) -> Result<PathBuf> {
    create_manuscript_with_options(
        ws,
        ws_eval,
        CreateManuscriptOptions {
            slug: slug.to_string(),
            title: title.to_string(),
            authors,
            engine,
            preset: ManuscriptStartPreset::Paper,
            abstract_text: None,
            seed: None,
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merkle::evaluate_workspace;
    use crate::model::{Lifecycle, VerificationMode};
    use crate::workspace::{
        CardLinkField, create_card, init_workspace, set_claim_lifecycle, update_claim_link,
    };
    use tempfile::tempdir;

    #[test]
    fn seed_prereqs_filters_dead_ends_and_parked_cards_and_sorts_topologically() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "seed-test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "def-1", "Base Def", CardKind::Definition).unwrap();
        create_card(root, "t1", "lem-1", "Helper Lemma", CardKind::Claim).unwrap();
        create_card(root, "t1", "dead-1", "Dead Branch", CardKind::DeadEnd).unwrap();
        create_card(root, "t1", "parked-1", "Parked Lemma", CardKind::Claim).unwrap();
        create_card(root, "t1", "thm-1", "Main Theorem", CardKind::Claim).unwrap();
        set_claim_lifecycle(root, "t1", "parked-1", Lifecycle::Parked).unwrap();

        update_claim_link(root, "t1", "lem-1", CardLinkField::Deps, "def-1", true).unwrap();
        update_claim_link(root, "t1", "thm-1", CardLinkField::Deps, "lem-1", true).unwrap();
        update_claim_link(root, "t1", "thm-1", CardLinkField::Deps, "dead-1", true).unwrap();
        update_claim_link(root, "t1", "thm-1", CardLinkField::Deps, "parked-1", true).unwrap();

        let ws = Workspace::load(root).unwrap();
        let ws_eval = evaluate_workspace(&ws);
        create_manuscript_with_options(
            &ws,
            &ws_eval,
            CreateManuscriptOptions {
                slug: "notes-draft".into(),
                title: "Notes Draft".into(),
                authors: vec![],
                engine: ManuscriptEngine::Tex,
                preset: ManuscriptStartPreset::Notes,
                abstract_text: None,
                seed: Some(SeedTarget::Prereqs {
                    thread: "t1".into(),
                    card: "thm-1".into(),
                }),
            },
        )
        .unwrap();

        let manifest = load_paper_manifest(root, "notes-draft").unwrap();
        assert!(manifest.abstract_prose.is_none());
        assert_eq!(
            manifest.format.as_ref().and_then(|f| f.preset),
            Some(PaperPreset::Article)
        );
        let placed: Vec<String> = manifest
            .placed_cards()
            .into_iter()
            .map(|(c, _, _, _)| c)
            .collect();
        assert_eq!(placed, vec!["t1/def-1", "t1/lem-1", "t1/thm-1"]);
    }
}
