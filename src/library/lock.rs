use super::{
    load_library, load_library_index_strict, remove_excerpt_verify_receipt, save_library_index,
    split_excerpt_body, split_excerpt_frontmatter, write_excerpt_verify_receipt_with_hash,
};
use crate::fsutil::{
    atomic_write_bytes, is_valid_slug, resolve_git_user_name, safe_join,
    serialize_toml_frontmatter, sha256_bytes,
};
use crate::model::*;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

const LOCK_STALE_SECS: u64 = 30;
const RECLAIM_STALE_SECS: u64 = 60;

fn generate_lock_token() -> String {
    let mut buf = [0u8; 8];
    if getrandom::fill(&mut buf).is_ok() {
        format!("{}:{}", std::process::id(), hex::encode(buf))
    } else {
        format!(
            "{}:{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0)
        )
    }
}

struct LibraryIndexLockGuard {
    path: PathBuf,
    token: String,
}

impl Drop for LibraryIndexLockGuard {
    fn drop(&mut self) {
        if let Ok(existing) = fs::read_to_string(&self.path)
            && existing.trim() == self.token
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}

struct ReclaimLockGuard(PathBuf);

impl Drop for ReclaimLockGuard {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn try_acquire_reclaim_lock(reclaim_path: &Path) -> Option<ReclaimLockGuard> {
    if let Ok(md) = fs::symlink_metadata(reclaim_path) {
        let is_stale = md.file_type().is_symlink()
            || md
                .modified()
                .ok()
                .and_then(|m| m.elapsed().ok())
                .is_some_and(|age| age > std::time::Duration::from_secs(RECLAIM_STALE_SECS));
        if is_stale {
            let _ = fs::remove_file(reclaim_path);
        }
    }
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(reclaim_path)
        .ok()
        .map(|_| ReclaimLockGuard(reclaim_path.to_path_buf()))
}

fn is_lock_stale(lock_path: &Path) -> bool {
    let Ok(md) = fs::symlink_metadata(lock_path) else {
        return false;
    };
    md.file_type().is_symlink()
        || md
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age > std::time::Duration::from_secs(LOCK_STALE_SECS))
}

fn acquire_library_index_lock(lib_dir: &Path) -> Result<LibraryIndexLockGuard> {
    let lock_path = lib_dir.join(".index.lock");
    let reclaim_path = lib_dir.join(".index.lock.reclaim");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut file) => {
                let token = generate_lock_token();
                if let Err(e) = file.write_all(token.as_bytes()).and_then(|()| file.flush()) {
                    let _ = fs::remove_file(&lock_path);
                    return Err(e)
                        .with_context(|| format!("write lock token {}", lock_path.display()));
                }
                return Ok(LibraryIndexLockGuard {
                    path: lock_path,
                    token,
                });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                // Serialize >30s stale lock reclamation behind a secondary exclusive lock and
                // re-stat after acquiring it so a slow racer never unlinks a fresh live lock.
                if is_lock_stale(&lock_path)
                    && let Some(_reclaim) = try_acquire_reclaim_lock(&reclaim_path)
                    && is_lock_stale(&lock_path)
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
    let lib_dir = crate::fsutil::verify_anchored_dir_chain(root, "library")?;
    fs::create_dir_all(&lib_dir)?;
    let _guard = acquire_library_index_lock(&lib_dir)?;
    let mut index = load_library_index_strict(root)?;
    let out = f(&mut index)?;
    save_library_index(root, &index)?;
    Ok(out)
}

/// Verify all clean unverified excerpts on `source_id`.
/// Returns `(verified_excerpt_count, restamped_card_count)`.
/// Always skips `suspect` excerpts (must clear suspect or escalate to an audited claim first);
/// skips `erratum` excerpts unless `include_flagged = true`.
#[cfg(test)]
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
    let signer = resolve_git_user_name(root);
    let mut verified_count = 0usize;
    if let Some(ex_map) = lib.excerpts.get(source_id) {
        for (ex_slug, ex_doc) in ex_map {
            if lib.is_excerpt_verified(source_id, ex_slug) {
                continue;
            }
            if ex_doc.frontmatter.suspect || (!include_flagged && ex_doc.frontmatter.has_erratum())
            {
                continue;
            }
            let p = safe_join(
                &root.join("library").join("excerpts"),
                &format!("{source_id}/{ex_slug}.md"),
            )?;
            let raw = fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
            let (mut fm, body) = split_excerpt_frontmatter(&raw)?;
            if fm.suspect || (!include_flagged && fm.has_erratum()) {
                continue;
            }
            let (verbatim, _) = split_excerpt_body(&body);
            // Crash-safe order: write the content-bound `.evidence/_excerpts/` receipt BEFORE
            // flipping frontmatter `status = "verified"`.
            write_excerpt_verify_receipt_with_hash(
                root,
                source_id,
                ex_slug,
                super::excerpt_verify_hash_parts(&fm, &verbatim),
                ExcerptVerifyMethod::HumanVerified,
                signer.clone(),
            )?;
            fm.status = ExcerptStatus::Verified;
            let updated = serialize_toml_frontmatter(&fm, &body)?;
            atomic_write_bytes(&p, updated.as_bytes())?;
            verified_count += 1;
        }
    }
    Ok((verified_count, 0))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchVerifyAction {
    Verify,
    RevertDraft,
}

#[derive(Debug, Clone, Deserialize)]
pub struct BatchVerifyItem {
    pub source: String,
    pub excerpt: String,
    pub expected_body_hash: String,
    #[serde(default)]
    pub expected_raw_sha256: Option<String>,
    #[serde(default = "default_verify_action")]
    pub action: BatchVerifyAction,
}

fn default_verify_action() -> BatchVerifyAction {
    BatchVerifyAction::Verify
}

#[derive(Debug, Clone, Serialize)]
pub struct BatchVerifyOutcome {
    pub verified: Vec<String>,
    pub reverted: Vec<String>,
    pub restamped_cards: usize,
}

#[derive(Debug)]
pub enum BatchVerifyError {
    BadInput(String),
    NotFound(String),
    Conflict {
        message: String,
        drifted: Vec<String>,
    },
    Internal(anyhow::Error),
}

struct PreparedBatchItem {
    source: String,
    excerpt: String,
    path: PathBuf,
    fm: ExcerptFrontmatter,
    body: String,
    verbatim: String,
    action: BatchVerifyAction,
}

/// Validate and commit a staged batch of excerpt verification decisions atomically (all-or-nothing
/// upfront validation before mutating any file). Rejects duplicate items, drifted body/raw hashes,
/// and any `verify` targeting a `suspect` excerpt.
pub fn commit_verified_excerpts(
    root: &Path,
    items: &[BatchVerifyItem],
) -> std::result::Result<BatchVerifyOutcome, BatchVerifyError> {
    if items.is_empty() {
        return Err(BatchVerifyError::BadInput(
            "No staged excerpts to commit.".into(),
        ));
    }
    let lib = super::load_library(root);
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut drifted: Vec<String> = Vec::new();
    let mut suspect_blocked: Vec<String> = Vec::new();
    let mut missing_pdf_blocked: Vec<String> = Vec::new();
    let mut prepared: Vec<PreparedBatchItem> = Vec::with_capacity(items.len());
    let ex_root = root.join("library").join("excerpts");

    for item in items {
        if !is_valid_slug(&item.source) || !is_valid_slug(&item.excerpt) {
            return Err(BatchVerifyError::BadInput(format!(
                "Invalid source or excerpt slug `{}`#`{}`",
                item.source, item.excerpt
            )));
        }
        let key = (item.source.clone(), item.excerpt.clone());
        if !seen.insert(key) {
            return Err(BatchVerifyError::BadInput(format!(
                "Duplicate staged excerpt `{}#{}`",
                item.source, item.excerpt
            )));
        }
        let path = safe_join(&ex_root, &format!("{}/{}.md", item.source, item.excerpt))
            .map_err(|e| BatchVerifyError::BadInput(e.to_string()))?;
        if !path.is_file() {
            return Err(BatchVerifyError::NotFound(format!(
                "Excerpt `{}#{}` not found on disk",
                item.source, item.excerpt
            )));
        }
        let bytes = fs::read(&path).map_err(|e| BatchVerifyError::Internal(e.into()))?;
        let raw_sha = sha256_bytes(&bytes);
        let raw = String::from_utf8(bytes)
            .map_err(|e| BatchVerifyError::Internal(anyhow::anyhow!("invalid UTF-8: {e}")))?;
        let (fm, body) = split_excerpt_frontmatter(&raw)
            .map_err(|e| BatchVerifyError::BadInput(format!("Invalid excerpt frontmatter: {e}")))?;
        let (verbatim, _) = split_excerpt_body(&body);
        let cur_body_hash = super::excerpt_verify_hash_parts(&fm, &verbatim);
        let ex_ref = format!("{}#{}", item.source, item.excerpt);
        let raw_mismatch = item
            .expected_raw_sha256
            .as_deref()
            .filter(|s| !s.is_empty())
            .is_some_and(|exp| exp != raw_sha);
        if cur_body_hash != item.expected_body_hash || raw_mismatch {
            drifted.push(ex_ref);
            continue;
        }
        if item.action == BatchVerifyAction::Verify && fm.suspect {
            suspect_blocked.push(ex_ref);
            continue;
        }
        if item.action == BatchVerifyAction::Verify
            && let Some(src) = lib.index.sources.get(&item.source)
            && src.expects_pdf_blob()
            && super::resolve_local_pdf_blob(root, &item.source, src).is_err()
        {
            missing_pdf_blocked.push(ex_ref);
            continue;
        }
        prepared.push(PreparedBatchItem {
            source: item.source.clone(),
            excerpt: item.excerpt.clone(),
            path,
            fm,
            body,
            verbatim,
            action: item.action,
        });
    }

    if !drifted.is_empty() {
        return Err(BatchVerifyError::Conflict {
            message: format!(
                "{} staged excerpt(s) changed on disk since staging: {}",
                drifted.len(),
                drifted.join(", ")
            ),
            drifted,
        });
    }
    if !suspect_blocked.is_empty() {
        return Err(BatchVerifyError::BadInput(format!(
            "Cannot verify suspect excerpt(s): {}. Clear suspect flag with a reason or escalate via Audit as claim.",
            suspect_blocked.join(", ")
        )));
    }
    if !missing_pdf_blocked.is_empty() {
        return Err(BatchVerifyError::BadInput(format!(
            "Cannot verify excerpt(s) with missing local PDF: {}. Fetch or attach the PDF first.",
            missing_pdf_blocked.join(", ")
        )));
    }

    let signer = resolve_git_user_name(root);
    let mut verified = Vec::new();
    let mut reverted = Vec::new();

    for mut p in prepared {
        let ex_ref = format!("{}#{}", p.source, p.excerpt);
        match p.action {
            BatchVerifyAction::Verify => {
                // Crash-safe order: receipt first, then frontmatter `status = "verified"`.
                write_excerpt_verify_receipt_with_hash(
                    root,
                    &p.source,
                    &p.excerpt,
                    super::excerpt_verify_hash_parts(&p.fm, &p.verbatim),
                    ExcerptVerifyMethod::HumanVerified,
                    signer.clone(),
                )
                .map_err(BatchVerifyError::Internal)?;
                p.fm.status = ExcerptStatus::Verified;
                let updated = serialize_toml_frontmatter(&p.fm, &p.body)
                    .map_err(BatchVerifyError::Internal)?;
                atomic_write_bytes(&p.path, updated.as_bytes())
                    .map_err(BatchVerifyError::Internal)?;
                verified.push(ex_ref);
            }
            BatchVerifyAction::RevertDraft => {
                // Crash-safe order: frontmatter `status = "draft"` first, then remove receipt.
                p.fm.status = ExcerptStatus::Draft;
                let updated = serialize_toml_frontmatter(&p.fm, &p.body)
                    .map_err(BatchVerifyError::Internal)?;
                atomic_write_bytes(&p.path, updated.as_bytes())
                    .map_err(BatchVerifyError::Internal)?;
                remove_excerpt_verify_receipt(root, &p.source, &p.excerpt);
                reverted.push(ex_ref);
            }
        }
    }

    Ok(BatchVerifyOutcome {
        verified,
        reverted,
        restamped_cards: 0,
    })
}

#[cfg(test)]
mod lock_tests {
    use super::*;

    #[test]
    fn library_index_lock_verifies_token_on_drop_and_uses_reclaim_guard() {
        let dir = tempfile::tempdir().unwrap();
        let lock_path = dir.path().join(".index.lock");

        // Guard writes a unique token and only unlinks on drop if the token still matches.
        let guard = acquire_library_index_lock(dir.path()).unwrap();
        let written = fs::read_to_string(&lock_path).unwrap();
        assert_eq!(written.trim(), guard.token);

        // Simulate another owner taking over `.index.lock` with a new token.
        fs::write(&lock_path, "999999:other-owner").unwrap();
        drop(guard);
        assert!(
            lock_path.exists(),
            "drop must not delete a lock file owned by a different token"
        );
        assert_eq!(
            fs::read_to_string(&lock_path).unwrap(),
            "999999:other-owner"
        );

        // Clean up and verify normal acquire -> drop unlinks `.index.lock`.
        fs::remove_file(&lock_path).unwrap();
        {
            let _g2 = acquire_library_index_lock(dir.path()).unwrap();
            assert!(lock_path.exists());
        }
        assert!(!lock_path.exists());
    }
}
