use super::super::run_git_raw_stdout;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

fn load_thread_tex_blobs_batch(
    reader: &mut crate::git::GitBatchReader,
    tex_rels: &[String],
    git_ref: &str,
    thread: &str,
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for rel in tex_rels {
        let repo_rel = format!("threads/{thread}/{rel}");
        if let Some(txt) = reader.read_repo_blob_utf8(git_ref, &repo_rel) {
            map.insert(rel.clone(), txt);
        }
    }
    map
}

fn resolve_sibling_blob(
    cache: &mut crate::proof_file::ProofFileCache,
    sib_ref: &crate::proof_file::ProofFileRef,
    sib_rel_in_thread: &str,
    is_tex_fragment: bool,
    blob: Option<&str>,
    source_blobs: Option<&BTreeMap<String, String>>,
) -> Option<Result<crate::proof_file::ResolvedProofFile, crate::proof_file::ProofFileError>> {
    let text = blob?;
    let reader = |cand: &str| -> Option<(PathBuf, String)> {
        source_blobs
            .and_then(|m| m.get(cand))
            .map(|txt| (PathBuf::from(cand), txt.clone()))
    };
    let reader_ref: &crate::proof_file::TexIncludeReader<'_> = &reader;
    if is_tex_fragment && let Some(frag) = sib_ref.fragment.as_deref() {
        return Some(cache.resolve_tex_from_text(
            &sib_ref.path_str,
            PathBuf::from(sib_rel_in_thread),
            text,
            frag,
            None,
            Some(reader_ref),
        ));
    }
    Some(
        crate::proof_file::resolve_proof_file_from_text_with_includes(
            &sib_ref.path_str,
            PathBuf::from(sib_rel_in_thread),
            text,
            sib_ref.fragment.as_deref(),
            None,
            source_blobs.is_some().then_some(reader_ref),
        ),
    )
}

fn res_token(
    res: Option<Result<crate::proof_file::ResolvedProofFile, crate::proof_file::ProofFileError>>,
) -> String {
    match res {
        None => "MISSING_FILE".to_string(),
        Some(Ok(r)) => r.merkle_hash_token(),
        Some(Err(e)) => e.merkle_sentinel().to_string(),
    }
}

async fn list_thread_tex_rels(repo_dir: &Path, git_ref: &str, thread: &str) -> Vec<String> {
    run_git_raw_stdout(
        repo_dir,
        &[
            "ls-tree",
            "-r",
            "-z",
            "--name-only",
            &format!("{git_ref}:threads/{thread}"),
        ],
    )
    .await
    .map(|o| {
        o.split('\0')
            .filter(|r| {
                !r.is_empty()
                    && Path::new(r).extension().is_some_and(|e| {
                        e.eq_ignore_ascii_case("tex") || e.eq_ignore_ascii_case("typ")
                    })
            })
            .map(str::to_string)
            .collect()
    })
    .unwrap_or_default()
}

pub(in crate::cook) async fn check_shared_proof_file_sibling_drift(
    repo_dir: &Path,
    base_ref: &str,
    target_ref: &str,
    thread: &str,
    claim: &str,
    diff_paths: &[String],
    reasons: &mut Vec<String>,
) {
    let thread_prefix = format!("threads/{thread}/");
    let cards_prefix = format!("threads/{thread}/cards/");
    let modified_in_thread: BTreeSet<String> = diff_paths
        .iter()
        .filter(|p| p.starts_with(&thread_prefix))
        .cloned()
        .collect();
    // Only non-card edits inside the thread (e.g. `notes/paper.tex`, `formal/`, includes) can drift
    // sibling cards via shared `proof_file` references.
    if !modified_in_thread
        .iter()
        .any(|p| !p.starts_with(&cards_prefix))
    {
        return;
    }
    let Ok(tree_out) = run_git_raw_stdout(
        repo_dir,
        &[
            "ls-tree",
            "-z",
            "--name-only",
            &format!("{base_ref}:threads/{thread}/cards"),
        ],
    )
    .await
    else {
        return;
    };
    let card_files: Vec<String> = tree_out
        .split('\0')
        .filter(|f| !f.is_empty())
        .filter_map(|f| {
            f.strip_suffix(".md")
                .filter(|s| *s != claim)
                .map(|_| f.to_string())
        })
        .collect();
    if card_files.is_empty() {
        return;
    }
    let tex_rels_base = list_thread_tex_rels(repo_dir, base_ref, thread).await;
    let tex_rels_target = list_thread_tex_rels(repo_dir, target_ref, thread).await;

    let repo_buf = repo_dir.to_path_buf();
    let base_s = base_ref.to_string();
    let target_s = target_ref.to_string();
    let thread_s = thread.to_string();
    let found = tokio::task::spawn_blocking(move || {
        let mut out = Vec::new();
        let mut reader = crate::git::GitBatchReader::new(&repo_buf);
        let mut base_tex_blobs: Option<BTreeMap<String, String>> = None;
        let mut target_tex_blobs: Option<BTreeMap<String, String>> = None;
        let mut base_cache = crate::proof_file::ProofFileCache::default();
        let mut target_cache = crate::proof_file::ProofFileCache::default();

        for fname in card_files {
            let other_slug = fname.trim_end_matches(".md");
            let other_rel = format!("threads/{thread_s}/cards/{fname}");
            let Some(other_raw) = reader.read_repo_blob_utf8(&base_s, &other_rel) else {
                continue;
            };
            let Ok((other_fm, _)) = crate::workspace::split_frontmatter(&other_raw) else {
                continue;
            };
            let Some(ref sib_pf) = other_fm.proof_file else {
                continue;
            };
            let Ok(sib_ref) = crate::proof_file::split_proof_file_ref_checked(None, sib_pf) else {
                continue;
            };
            let sib_rel_in_thread = sib_ref.path_str.trim_start_matches("./");
            let pf_repo_rel = format!("threads/{thread_s}/{sib_rel_in_thread}");
            let is_include_aware = Path::new(&sib_ref.path_str)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("tex") || e.eq_ignore_ascii_case("typ"));
            let is_tex_fragment = sib_ref.fragment.is_some()
                && Path::new(&sib_ref.path_str)
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("tex"));

            if !is_include_aware && !modified_in_thread.contains(&pf_repo_rel) {
                continue;
            }
            if is_include_aware && base_tex_blobs.is_none() {
                base_tex_blobs = Some(load_thread_tex_blobs_batch(
                    &mut reader,
                    &tex_rels_base,
                    &base_s,
                    &thread_s,
                ));
            }
            let old_blob = if is_include_aware {
                base_tex_blobs
                    .as_ref()
                    .and_then(|m| m.get(sib_rel_in_thread))
                    .cloned()
            } else {
                reader.read_repo_blob_utf8(&base_s, &pf_repo_rel)
            };
            let old_res = resolve_sibling_blob(
                &mut base_cache,
                &sib_ref,
                sib_rel_in_thread,
                is_tex_fragment,
                old_blob.as_deref(),
                base_tex_blobs.as_ref(),
            );

            let base_includes_modified = old_res.as_ref().is_some_and(|res| {
                res.as_ref().is_ok_and(|r| {
                    r.included_paths.iter().any(|inc| {
                        let inc_repo = format!(
                            "threads/{thread_s}/{}",
                            inc.to_string_lossy().replace('\\', "/")
                        );
                        modified_in_thread.contains(&inc_repo)
                    })
                })
            });
            if !modified_in_thread.contains(&pf_repo_rel) && !base_includes_modified {
                continue;
            }
            if is_include_aware && target_tex_blobs.is_none() {
                target_tex_blobs = Some(load_thread_tex_blobs_batch(
                    &mut reader,
                    &tex_rels_target,
                    &target_s,
                    &thread_s,
                ));
            }
            let now_blob = if is_include_aware {
                target_tex_blobs
                    .as_ref()
                    .and_then(|m| m.get(sib_rel_in_thread))
                    .cloned()
            } else {
                reader.read_repo_blob_utf8(&target_s, &pf_repo_rel)
            };
            let now_res = resolve_sibling_blob(
                &mut target_cache,
                &sib_ref,
                sib_rel_in_thread,
                is_tex_fragment,
                now_blob.as_deref(),
                target_tex_blobs.as_ref(),
            );

            if res_token(old_res) != res_token(now_res) {
                out.push(format!(
                    "Shared proof_file edit modified or broke sibling card `{thread_s}/{other_slug}` (`{sib_pf}`)"
                ));
            }
        }
        out
    })
    .await;
    if let Ok(list) = found {
        reasons.extend(list);
    }
}
