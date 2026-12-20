use super::{revert_rel_path, touched_paths_under};
use crate::cook::run_git_raw_stdout;
use crate::model::{LibraryIndex, SourceProvenance};
use anyhow::{Result, bail};
use std::path::Path;

/// Guard `library/index.toml` against worker tampering: forbids deleting sources, laundering
/// provenance, removing existing `scan_flags`, or adding unbacked `local_pdf`/`opened_tex` entries.
pub(super) async fn verify_library_index_integrity(
    worktree: &Path,
    before_sha: &str,
) -> Result<()> {
    let touched_idx = touched_paths_under(worktree, before_sha, "library/index.toml").await?;
    if touched_idx.is_empty() {
        return Ok(());
    }
    let old_idx_raw = run_git_raw_stdout(
        worktree,
        &["show", &format!("{before_sha}:library/index.toml")],
    )
    .await
    .ok();
    let old_idx: LibraryIndex = match old_idx_raw.as_deref() {
        None => LibraryIndex::default(),
        Some(s) => match toml::from_str(s) {
            Ok(v) => v,
            Err(e) => {
                revert_rel_path(worktree, before_sha, "library/index.toml").await;
                bail!(
                    "baseline `library/index.toml` at `{before_sha}` failed to parse as TOML ({e}); reverted and halted"
                );
            }
        },
    };
    let now_idx_raw = match tokio::fs::read_to_string(worktree.join("library/index.toml")).await {
        Ok(s) => Some(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if old_idx_raw.is_some() {
                revert_rel_path(worktree, before_sha, "library/index.toml").await;
                bail!("agent attempted to delete `library/index.toml` (reverted and halted)");
            }
            None
        }
        Err(e) => {
            revert_rel_path(worktree, before_sha, "library/index.toml").await;
            bail!("failed to read `library/index.toml` ({e}); reverted and halted");
        }
    };
    let Some(raw) = now_idx_raw else {
        return Ok(());
    };
    let now_idx: LibraryIndex = match toml::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            revert_rel_path(worktree, before_sha, "library/index.toml").await;
            bail!("agent corrupted `library/index.toml` ({e}); reverted and halted");
        }
    };
    for (sid, old_src) in &old_idx.sources {
        match now_idx.sources.get(sid) {
            None => {
                revert_rel_path(worktree, before_sha, "library/index.toml").await;
                bail!(
                    "agent attempted to delete library source `{sid}` from `library/index.toml` (reverted and halted)"
                );
            }
            Some(now_src) if old_src.provenance != now_src.provenance => {
                revert_rel_path(worktree, before_sha, "library/index.toml").await;
                bail!(
                    "agent attempted to change library source `{sid}` provenance from `{}` to `{}` in `library/index.toml` (reverted and halted)",
                    old_src.provenance.label(),
                    now_src.provenance.label()
                );
            }
            Some(now_src)
                if old_src
                    .scan_flags
                    .iter()
                    .any(|f| !now_src.scan_flags.contains(f)) =>
            {
                revert_rel_path(worktree, before_sha, "library/index.toml").await;
                bail!(
                    "agent attempted to remove `scan_flags` from library source `{sid}` in `library/index.toml` (reverted and halted)"
                );
            }
            Some(_) => {}
        }
    }
    for (sid, now_src) in &now_idx.sources {
        if old_idx.sources.contains_key(sid) {
            continue;
        }
        match now_src.provenance {
            SourceProvenance::LocalPdf => {
                if crate::library::resolve_local_pdf_blob(worktree, sid, now_src).is_err() {
                    revert_rel_path(worktree, before_sha, "library/index.toml").await;
                    bail!(
                        "agent attempted to add unbacked `local_pdf` source `{sid}` to `library/index.toml` without a real PDF blob on disk (reverted and halted)"
                    );
                }
            }
            SourceProvenance::OpenedTex => {
                let has_tex = now_src.tex_dir.as_deref().is_some_and(|d| {
                    crate::workspace::safe_join(&worktree.join("library"), d).is_ok_and(|p| {
                        p.is_dir() && std::fs::read_dir(&p).is_ok_and(|mut it| it.next().is_some())
                    })
                });
                if !has_tex {
                    revert_rel_path(worktree, before_sha, "library/index.toml").await;
                    bail!(
                        "agent attempted to add unbacked `opened_tex` source `{sid}` to `library/index.toml` without unpacked `.tex` files on disk (reverted and halted)"
                    );
                }
            }
            _ => {}
        }
    }
    Ok(())
}
