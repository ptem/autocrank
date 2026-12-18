use super::{
    load_library, load_library_index_strict, save_library_index, split_excerpt_body,
    split_excerpt_frontmatter, write_excerpt_verify_receipt,
};
use crate::model::*;
use crate::workspace::{is_valid_slug, safe_join};
use anyhow::{Context, Result, bail};
use std::fs;
use std::path::{Path, PathBuf};

struct LibraryIndexLockGuard(PathBuf);

impl Drop for LibraryIndexLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn acquire_library_index_lock(lib_dir: &Path) -> Result<LibraryIndexLockGuard> {
    let lock_path = lib_dir.join(".index.lock");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(_) => return Ok(LibraryIndexLockGuard(lock_path)),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // Clear genuinely stale locks (> 30s old, e.g. after a hard process kill).
                if let Ok(md) = fs::symlink_metadata(&lock_path)
                    && let Ok(modified) = md.modified()
                    && modified
                        .elapsed()
                        .is_ok_and(|age| age > std::time::Duration::from_secs(30))
                {
                    let _ = fs::remove_file(&lock_path);
                    continue;
                }
                if std::time::Instant::now() >= deadline {
                    bail!(
                        "timed out waiting for library index lock at {}",
                        lock_path.display()
                    );
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
            Err(e) => {
                return Err(e).with_context(|| format!("acquire lock {}", lock_path.display()));
            }
        }
    }
}

/// Acquire an exclusive cross-process lock on `library/.index.lock`, reload `library/index.toml`
/// strictly, apply `f(&mut index)`, and atomically write the updated index before unlocking.
/// Slow network/PDF/scan I/O must run outside this closure so concurrent CLI and Web writes
/// never overwrite each other with stale index snapshots.
pub fn mutate_library_index<F, T>(root: &Path, f: F) -> Result<T>
where
    F: FnOnce(&mut LibraryIndex) -> Result<T>,
{
    let lib_dir = root.join("library");
    fs::create_dir_all(&lib_dir)?;
    let _guard = acquire_library_index_lock(&lib_dir)?;
    let mut index = load_library_index_strict(root)?;
    let out = f(&mut index)?;
    save_library_index(root, &index)?;
    Ok(out)
}

/// Verify all clean unverified excerpts on `source_id`.
/// Returns `(verified_excerpt_count, restamped_card_count)`.
/// Skips `suspect` and `erratum` excerpts by default; pass `include_flagged = true` to include them.
pub fn verify_all_source_excerpts(root: &Path, source_id: &str) -> Result<(usize, usize)> {
    verify_all_source_excerpts_with_options(root, source_id, false)
}

pub fn verify_all_source_excerpts_with_options(
    root: &Path,
    source_id: &str,
    include_flagged: bool,
) -> Result<(usize, usize)> {
    if !is_valid_slug(source_id) {
        bail!("invalid source id `{source_id}`");
    }
    let lib = load_library(root);
    if !lib.index.sources.contains_key(source_id) {
        bail!("unknown library source `{source_id}`");
    }
    let pre_eval = crate::workspace::Workspace::load(root)
        .ok()
        .map(|w| crate::merkle::evaluate_workspace(&w));
    let signer = crate::workspace::resolve_git_user_name(root);
    let mut verified_count = 0usize;
    if let Some(ex_map) = lib.excerpts.get(source_id) {
        for (ex_slug, ex_doc) in ex_map {
            if lib.is_excerpt_verified(source_id, ex_slug) {
                continue;
            }
            if !include_flagged && (ex_doc.frontmatter.suspect || ex_doc.frontmatter.has_erratum())
            {
                continue;
            }
            let p = safe_join(
                &root.join("library").join("excerpts"),
                &format!("{source_id}/{ex_slug}.md"),
            )?;
            let raw = fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
            let (mut fm, body) = split_excerpt_frontmatter(&raw)?;
            if !include_flagged && (fm.suspect || fm.has_erratum()) {
                continue;
            }
            let (verbatim, _) = split_excerpt_body(&body);
            // Crash-safe order: write the content-bound `.evidence/_excerpts/` receipt BEFORE
            // flipping frontmatter `status = "verified"`.
            write_excerpt_verify_receipt(
                root,
                source_id,
                ex_slug,
                &verbatim,
                ExcerptVerifyMethod::HumanVerified,
                signer.clone(),
            )?;
            fm.status = ExcerptStatus::Verified;
            let updated = crate::workspace::serialize_toml_frontmatter(&fm, &body)?;
            crate::workspace::atomic_write_bytes(&p, updated.as_bytes())?;
            verified_count += 1;
        }
    }
    let mut restamped = 0usize;
    if verified_count > 0
        && let Some(pre) = pre_eval
        && let Ok(ws_after) = crate::workspace::Workspace::load(root)
    {
        let post = crate::merkle::evaluate_workspace(&ws_after);
        restamped = crate::merkle::restamp_legacy_receipts(&ws_after, &pre, &post)?;
    }
    Ok((verified_count, restamped))
}
