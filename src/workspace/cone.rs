use super::{ThreadData, Workspace, safe_join};
use crate::model::*;
use std::collections::BTreeSet;
use std::path::{Component, Path};
use std::process::Command;

/// Normalize a path relative to `base_dir` into a `/`-separated path relative to `ws_root`,
/// stripping `.` segments and rejecting escapes outside `ws_root`.
pub(crate) fn repo_rel_for_abs_path(ws_root: &Path, abs: &Path) -> Option<String> {
    let canon_root = ws_root
        .canonicalize()
        .unwrap_or_else(|_| ws_root.to_path_buf());
    let stripped = abs
        .strip_prefix(&canon_root)
        .or_else(|_| abs.strip_prefix(ws_root))
        .ok()?;
    let mut parts = Vec::new();
    for comp in stripped.components() {
        match comp {
            Component::Normal(s) => parts.push(s.to_string_lossy().to_string()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

pub fn normalize_repo_rel_path(ws_root: &Path, base_dir: &Path, rel: &str) -> Option<String> {
    let joined = safe_join(base_dir, rel).ok()?;
    repo_rel_for_abs_path(ws_root, &joined)
}

fn git_rev_parse_head(root: &Path) -> Option<String> {
    crate::git::resolve_git_dirs(root)?;
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if sha.is_empty() { None } else { Some(sha) }
}

fn git_path_in_head(root: &Path, rel_path: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["cat-file", "-e", &format!("HEAD:./{rel_path}")])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Returns `Some(HEAD_sha)` when `rel_path` is tracked in `HEAD` and has zero staged, unstaged,
/// or untracked changes relative to `HEAD`.
pub fn git_head_if_file_clean(root: &Path, rel_path: &str) -> Option<String> {
    let head = git_rev_parse_head(root)?;
    if !git_path_in_head(root, rel_path) {
        return None;
    }
    let status = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--",
            rel_path,
        ])
        .output()
        .ok()?;
    if status.status.success() && status.stdout.is_empty() {
        Some(head)
    } else {
        None
    }
}

/// Batched equivalent of `git_head_if_file_clean` for all cards in one thread (`3` git calls
/// total instead of `3 * K`). Returns `Some((HEAD_sha, clean_card_slugs))` when `HEAD` exists.
pub fn git_clean_thread_cards_at_head(
    root: &Path,
    thread: &str,
) -> Option<(String, BTreeSet<String>)> {
    let head = git_rev_parse_head(root)?;
    let cards_prefix = format!("threads/{thread}/cards/");
    let tree_out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["ls-tree", "--name-only", "HEAD", "--", &cards_prefix])
        .output()
        .ok()?;
    if !tree_out.status.success() {
        return Some((head, BTreeSet::new()));
    }
    let mut tracked: BTreeSet<String> = String::from_utf8_lossy(&tree_out.stdout)
        .lines()
        .filter_map(|line| {
            line.strip_prefix(&cards_prefix)
                .and_then(|f| f.strip_suffix(".md"))
                .filter(|s| !s.contains('/'))
                .map(str::to_string)
        })
        .collect();
    if tracked.is_empty() {
        return Some((head, tracked));
    }
    let repo_prefix = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "--show-prefix"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let st_out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--",
            &cards_prefix,
        ])
        .output()
        .ok()?;
    if !st_out.status.success() {
        return None;
    }
    for e in crate::git::parse_porcelain_z(&st_out.stdout) {
        for raw_p in [Some(e.path.as_str()), e.orig_path.as_deref()]
            .into_iter()
            .flatten()
        {
            let ws_rel = if repo_prefix.is_empty() {
                raw_p
            } else {
                raw_p.strip_prefix(&repo_prefix).unwrap_or(raw_p)
            };
            if let Some(slug) = ws_rel
                .strip_prefix(&cards_prefix)
                .and_then(|f| f.strip_suffix(".md"))
            {
                tracked.remove(slug);
            }
        }
    }
    Some((head, tracked))
}

/// Resolve the local or global Git `user.name` for optional contributor attribution on human
/// sign-offs and excerpt verification receipts. Returns `None` cleanly if Git is unavailable or
/// `user.name` is unset/empty (never blocks sign-off).
pub fn resolve_git_user_name(root: &Path) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["config", "--get", "user.name"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let cleaned: String = raw.trim().chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Policy knobs for `collect_card_cone_paths`, keeping each caller's cone semantics explicit.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct ConePathOptions {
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
pub(crate) struct CardConePaths {
    pub cards: BTreeSet<crate::merkle::CardKey>,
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
                for cfg_name in ["lakefile.toml", "lakefile.lean", "lean-toolchain"] {
                    out.insert(format!("threads/{}/{cfg_name}", td.slug));
                }
            }
        }
    }
}

/// Walk the transitive upstream card, artifact, excerpt, and optional evidence/transcript cone
/// starting from `seeds` according to `opts`.
pub(crate) fn collect_card_cone_paths(
    ws: &Workspace,
    seeds: impl IntoIterator<Item = crate::merkle::CardKey>,
    opts: ConePathOptions,
) -> CardConePaths {
    let mut result = CardConePaths::default();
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

    let mut queue: std::collections::VecDeque<crate::merkle::CardKey> = seeds.into_iter().collect();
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
            for raw_dep in &doc.frontmatter.deps {
                let (dt, dc) = crate::merkle::parse_card_ref(t, raw_dep);
                if !opts.only_existing_deps || ws.card(dt, dc).is_some() {
                    queue.push_back(crate::merkle::CardKey::new(dt, dc));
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
                let (src_id, ex_opt) = crate::library::parse_source_ref(raw_src);
                cited_sids.insert(src_id.to_string());
                if let Some(ex_slug) = ex_opt {
                    ex_seeds.push((src_id.to_string(), ex_slug.to_string()));
                }
            }
            for v in ws.library.walk_excerpt_bfs(ex_seeds, skip_ae) {
                cited_sids.insert(v.source_id.clone());
                if visited_excerpts.insert((v.source_id.clone(), v.excerpt_slug.clone())) {
                    result.paths.insert(format!(
                        "library/excerpts/{}/{}.md",
                        v.source_id, v.excerpt_slug
                    ));
                    if opts.include_evidence {
                        result.paths.insert(format!(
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
                            result.paths.insert(rel_path);
                        }
                    }
                }
            }
        }
    }

    result
}

/// Returns `Some(HEAD_sha)` when `threads/<thread>/cards/<card_id>.md` is tracked in `HEAD`
/// and every math-relevant path in its transitive dependency/excerpt/check cone (excluding
/// `.evidence/` and `routes.toml`) has zero uncommitted or untracked changes.
pub fn git_head_if_card_cone_clean(ws: &Workspace, thread: &str, card_id: &str) -> Option<String> {
    let head = git_rev_parse_head(&ws.root)?;
    let card_rel = format!("threads/{thread}/cards/{card_id}.md");
    if !git_path_in_head(&ws.root, &card_rel) {
        return None;
    }

    let cone = collect_card_cone_paths(
        ws,
        [crate::merkle::CardKey::new(thread, card_id)],
        ConePathOptions {
            include_global_configs: true,
            include_thread_configs: true,
            include_check_dirs: true,
            ..ConePathOptions::default()
        },
    );

    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(&ws.root)
        .args(["status", "--porcelain=v1", "--untracked-files=all", "--"]);
    for p in &cone.paths {
        cmd.arg(p);
    }
    let status = cmd.output().ok()?;
    if status.status.success() && status.stdout.is_empty() {
        Some(head)
    } else {
        None
    }
}
