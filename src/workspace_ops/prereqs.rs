use crate::fsutil::safe_join;
use crate::identifiers::{CardKey, parse_card_ref};
use crate::model::*;
use crate::workspace::{
    ThreadData, Workspace, git_path_in_head, git_rev_parse_head, normalize_repo_rel_path,
    repo_rel_for_abs_path,
};
use std::collections::{BTreeSet, VecDeque};
use std::process::Command;

/// Policy knobs for `collect_card_prereq_paths`, keeping each caller's prerequisite semantics explicit.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct PrereqPathOptions {
    pub include_global_configs: bool,
    pub include_thread_configs: bool,
    pub include_formal_thread_configs: bool,
    pub include_evidence: bool,
    pub include_routes: bool,
    pub include_check_dirs: bool,
    pub include_transcripts: bool,
    pub skip_dead_end_expansion: bool,
    pub only_existing_deps: bool,
    pub skip_audited_excerpt: bool,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct CardPrereqPaths {
    pub cards: BTreeSet<CardKey>,
    pub threads: BTreeSet<String>,
    pub paths: BTreeSet<String>,
}

/// Expand all repo-relative artifact files owned by a single card (`proof_file` + transitive
/// TeX/Typst includes, `lean_file` + local Lean imports, and bound `checks` + local Lean imports).
pub(crate) fn collect_card_artifact_paths(
    ws: &Workspace,
    td: &ThreadData,
    doc: &ClaimDoc,
    include_formal_thread_configs: bool,
    out: &mut BTreeSet<String>,
) {
    if let Some(ref pf) = doc.frontmatter.proof_file {
        let pf_phys = crate::proof_file::proof_file_path_str(Some(&td.dir), pf);
        if let Some(rel) = normalize_repo_rel_path(&ws.root, &td.dir, pf_phys) {
            out.insert(rel);
        }
        if let Ok(resolved) = crate::proof_file::resolve_proof_file(&td.dir, pf) {
            for inc in &resolved.included_paths {
                if let Some(rel) = repo_rel_for_abs_path(&ws.root, inc) {
                    out.insert(rel);
                }
            }
        }
    }
    if let Some(ref lf) = doc.frontmatter.lean_file {
        if let Some(rel) = normalize_repo_rel_path(&ws.root, &td.dir, lf) {
            out.insert(rel);
        }
        if let Ok(abs) = safe_join(&td.dir, lf) {
            let cl = crate::lean::resolve_local_lean_imports(&ws.root, &td.dir, &abs, None);
            for imp_rel in cl.imports.keys() {
                out.insert(imp_rel.clone());
            }
        }
    }
    if let Some(ref pdf) = doc.frontmatter.pdf_file
        && let Some(rel) = normalize_repo_rel_path(&ws.root, &td.dir, pdf)
    {
        out.insert(rel);
    }
    for spec in &doc.frontmatter.checks {
        if let Some(rel) = normalize_repo_rel_path(&ws.root, &td.dir, &spec.path) {
            out.insert(rel);
        }
        if spec.kind == CheckKind::FormalProof
            && let Ok(abs) = safe_join(&td.dir, &spec.path)
        {
            let cl = crate::lean::resolve_local_lean_imports(
                &ws.root,
                &td.dir,
                &abs,
                spec.module.as_deref(),
            );
            for imp_rel in cl.imports.keys() {
                out.insert(imp_rel.clone());
            }
            if include_formal_thread_configs {
                for cfg_rel in crate::lean::collect_lean_config_rel_paths(&ws.root, &td.dir, &abs) {
                    out.insert(cfg_rel);
                }
            }
        }
    }
}

/// Walk the transitive prerequisite card, artifact, excerpt, and optional evidence/transcript paths
/// starting from `seeds` according to `opts`.
pub(crate) fn collect_card_prereq_paths(
    ws: &Workspace,
    seeds: impl IntoIterator<Item = CardKey>,
    opts: PrereqPathOptions,
) -> CardPrereqPaths {
    let mut result = CardPrereqPaths::default();
    if opts.include_global_configs {
        for global in [
            "project.toml",
            "conventions.toml",
            "library/index.toml",
            "lakefile.toml",
            "lakefile.lean",
            "lean-toolchain",
        ] {
            result.paths.insert(global.to_string());
        }
    }

    let mut queue: std::collections::VecDeque<CardKey> = seeds.into_iter().collect();
    let mut visited_excerpts: BTreeSet<(String, String)> = BTreeSet::new();

    while let Some(key) = queue.pop_front() {
        if !result.cards.insert(key.clone()) {
            continue;
        }
        let t = &key.thread;
        let c = &key.card;
        result.threads.insert(t.clone());

        if opts.include_thread_configs {
            for cfg in [
                "thread.toml",
                "conventions.toml",
                "sources.toml",
                "lakefile.toml",
                "lakefile.lean",
                "lean-toolchain",
            ] {
                result.paths.insert(format!("threads/{t}/{cfg}"));
            }
        }
        if opts.include_routes {
            result.paths.insert(format!("threads/{t}/routes.toml"));
        }
        result.paths.insert(format!("threads/{t}/cards/{c}.md"));
        if opts.include_evidence {
            result.paths.insert(format!(".evidence/{t}/{c}.json"));
        }
        if opts.include_check_dirs {
            result.paths.insert(format!("threads/{t}/checks"));
            result.paths.insert(format!("threads/{t}/formal"));
        }

        let Some(td) = ws.threads.get(t) else {
            continue;
        };
        let Some(doc) = td.claims.get(c) else {
            continue;
        };

        collect_card_artifact_paths(
            ws,
            td,
            doc,
            opts.include_formal_thread_configs,
            &mut result.paths,
        );

        let skip_expansion =
            opts.skip_dead_end_expansion && doc.frontmatter.kind == CardKind::DeadEnd;
        if !skip_expansion {
            expand_card_refs(
                ws,
                t,
                doc,
                opts,
                &mut queue,
                &mut visited_excerpts,
                &mut result.paths,
            );
        }
    }

    result
}

fn expand_card_refs(
    ws: &Workspace,
    t: &str,
    doc: &ClaimDoc,
    opts: PrereqPathOptions,
    queue: &mut VecDeque<CardKey>,
    visited_excerpts: &mut BTreeSet<(String, String)>,
    paths: &mut BTreeSet<String>,
) {
    let mut record_spool_mount = |mount: &str| {
        paths.insert("spools.toml".to_string());
        if opts.include_evidence {
            paths.insert(format!(".evidence/_spools/{mount}.json"));
        }
    };
    for raw_dep in &doc.frontmatter.deps {
        if let Some((mount, _)) = crate::identifiers::parse_spool_ref(raw_dep) {
            record_spool_mount(mount);
            continue;
        }
        let (dt, dc) = parse_card_ref(t, raw_dep);
        if !opts.only_existing_deps || ws.card(dt, dc).is_some() {
            queue.push_back(CardKey::new(dt, dc));
        }
    }

    let mut cited_sids: BTreeSet<String> = BTreeSet::new();
    let skip_ae = if opts.skip_audited_excerpt {
        doc.frontmatter.audited_excerpt.as_deref().and_then(|ae| {
            let (ae_sid, ae_ex) = crate::library::parse_source_ref(ae);
            cited_sids.insert(ae_sid.to_string());
            ae_ex.map(|ae_slug| (ae_sid, ae_slug))
        })
    } else {
        None
    };
    let mut ex_seeds: Vec<(String, String)> = Vec::new();
    for raw_src in &doc.frontmatter.sources {
        if let Some((mount, _)) = crate::identifiers::parse_spool_ref(raw_src) {
            record_spool_mount(mount);
            continue;
        }
        let (src_id, ex_opt) = crate::library::parse_source_ref(raw_src);
        cited_sids.insert(src_id.to_string());
        if let Some(ex_slug) = ex_opt {
            ex_seeds.push((src_id.to_string(), ex_slug.to_string()));
        }
    }
    for v in ws.library.walk_excerpt_bfs(ex_seeds, skip_ae) {
        cited_sids.insert(v.source_id.clone());
        if visited_excerpts.insert((v.source_id.clone(), v.excerpt_slug.clone())) {
            paths.insert(format!(
                "library/excerpts/{}/{}.md",
                v.source_id, v.excerpt_slug
            ));
            if opts.include_evidence {
                paths.insert(format!(
                    ".evidence/_excerpts/{}/{}.json",
                    v.source_id, v.excerpt_slug
                ));
            }
        }
    }
    if opts.include_transcripts {
        for sid in cited_sids {
            let default_rel = format!("transcripts/{sid}.md");
            let tr_rel = ws
                .library
                .index
                .sources
                .get(&sid)
                .and_then(|s| s.transcript.as_deref())
                .unwrap_or(&default_rel);
            let tr_norm = tr_rel.trim().trim_start_matches("./");
            if !tr_norm.is_empty() && !tr_norm.contains("..") {
                let rel_path = format!("library/{tr_norm}");
                if ws.root.join(&rel_path).is_file()
                    || ws
                        .library
                        .index
                        .sources
                        .get(&sid)
                        .is_some_and(|s| s.transcript.is_some())
                {
                    paths.insert(rel_path);
                }
            }
        }
    }
}

/// Returns `Some(HEAD_sha)` when `threads/<thread>/cards/<card_id>.md` is tracked in `HEAD`
/// and every math-relevant path in its transitive prerequisite/excerpt/check set (excluding
/// `.evidence/` and `routes.toml`) has zero uncommitted or untracked changes.
pub fn git_head_if_card_prereqs_clean(
    ws: &Workspace,
    thread: &str,
    card_id: &str,
) -> Option<String> {
    let head = git_rev_parse_head(&ws.root)?;
    let card_rel = format!("threads/{thread}/cards/{card_id}.md");
    if !git_path_in_head(&ws.root, &card_rel) {
        return None;
    }

    let prereqs = collect_card_prereq_paths(
        ws,
        [CardKey::new(thread, card_id)],
        PrereqPathOptions {
            include_global_configs: true,
            include_thread_configs: true,
            include_check_dirs: true,
            ..PrereqPathOptions::default()
        },
    );

    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(&ws.root)
        .args(["status", "--porcelain=v1", "--untracked-files=all", "--"]);
    for p in &prereqs.paths {
        cmd.arg(p);
    }
    let status = cmd.output().ok()?;
    if status.status.success() && status.stdout.is_empty() {
        Some(head)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{create_card, init_workspace};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn collect_card_prereq_paths_tracks_spool_refs_without_bogus_threads() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "sp-prereq", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "c1", "Main", CardKind::Claim).unwrap();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Main\"\ndeps = [\"@stacks/01V8\"]\nsources = [\"@nlab/sheaf\"]\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();
        let ws = Workspace::load(root).unwrap();
        let res = collect_card_prereq_paths(
            &ws,
            [CardKey::new("t1", "c1")],
            PrereqPathOptions {
                include_global_configs: true,
                include_evidence: true,
                ..Default::default()
            },
        );
        assert!(res.paths.contains("spools.toml"));
        assert!(res.paths.contains(".evidence/_spools/stacks.json"));
        assert!(res.paths.contains(".evidence/_spools/nlab.json"));
        assert!(!res.paths.iter().any(|p| p.contains("@stacks")));
        assert!(!res.threads.contains("@stacks"));
    }
}
