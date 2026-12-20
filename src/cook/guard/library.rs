use super::{revert_rel_path, touched_paths_under};
use crate::cook::run_git_raw_stdout;
use crate::model::LibraryIndex;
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
    // Automated workers must never introduce `local_pdf` or `opened_tex` provenance entries
    // backed by git-ignored `library/blobs/` files (human/host ingestion only).
    if let Err(reason) = crate::library::validate_library_index_transition(&old_idx, &now_idx, None)
    {
        revert_rel_path(worktree, before_sha, "library/index.toml").await;
        bail!("agent attempted to {reason} (reverted and halted)");
    }
    Ok(())
}
