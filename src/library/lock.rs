use super::{
    load_library, load_library_index_strict, remove_excerpt_verify_receipt, save_library_index,
    split_excerpt_body, split_excerpt_frontmatter, write_excerpt_verify_receipt_with_hash,
};
use crate::fsutil::{
    LockDomain, acquire_domain_lock, atomic_write_bytes, is_valid_slug, resolve_git_user_name,
    serialize_toml_frontmatter, sha256_bytes,
};
use crate::model::*;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Acquire the exclusive cross-process `LibraryIndex` domain lock, reload `library/index.toml`
/// strictly, apply `f(&mut index)`, and atomically write the updated index before unlocking.
/// Slow network/PDF/scan I/O must run outside this closure so concurrent CLI and Web writes
/// never overwrite each other with stale index snapshots.
pub fn mutate_library_index<F, T>(root: &Path, f: F) -> Result<T>
where
    F: FnOnce(&mut LibraryIndex) -> Result<T>,
{
    let lib_dir = crate::fsutil::verify_anchored_dir_chain(root, "library")?;
    fs::create_dir_all(&lib_dir)?;
    let _guard = acquire_domain_lock(root, LockDomain::LibraryIndex)?;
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
    let _locks = crate::fsutil::acquire_domain_locks(
        root,
        &[
            crate::fsutil::LockDomain::Evidence,
            crate::fsutil::LockDomain::LibraryIndex,
        ],
    )?;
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
            let p = crate::fsutil::safe_join_anchored(
                root,
                "library/excerpts",
                &format!("{source_id}/{ex_slug}.md"),
            )?;
            let raw_bytes = crate::fsutil::read_regular_file_bounded(
                &p,
                crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
            )
            .with_context(|| format!("read {}", p.display()))?;
            let raw = String::from_utf8(raw_bytes)
                .with_context(|| format!("decode UTF-8 in {}", p.display()))?;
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
    let _locks = crate::fsutil::acquire_domain_locks(
        root,
        &[
            crate::fsutil::LockDomain::Evidence,
            crate::fsutil::LockDomain::LibraryIndex,
        ],
    )
    .map_err(BatchVerifyError::Internal)?;
    let lib = super::load_library(root);
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut drifted: Vec<String> = Vec::new();
    let mut suspect_blocked: Vec<String> = Vec::new();
    let mut missing_pdf_blocked: Vec<String> = Vec::new();
    let mut prepared: Vec<PreparedBatchItem> = Vec::with_capacity(items.len());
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
        let path = crate::fsutil::safe_join_anchored(
            root,
            "library/excerpts",
            &format!("{}/{}.md", item.source, item.excerpt),
        )
        .map_err(|e| BatchVerifyError::BadInput(e.to_string()))?;
        match fs::symlink_metadata(&path) {
            Ok(md) if !md.file_type().is_symlink() && md.is_file() => {}
            Ok(_) => {
                return Err(BatchVerifyError::BadInput(format!(
                    "Refusing symlink or non-regular excerpt `{}#{}`",
                    item.source, item.excerpt
                )));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(BatchVerifyError::NotFound(format!(
                    "Excerpt `{}#{}` not found on disk",
                    item.source, item.excerpt
                )));
            }
            Err(e) => return Err(BatchVerifyError::Internal(e.into())),
        }
        let bytes = crate::fsutil::read_regular_file_bounded(
            &path,
            crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
        )
        .map_err(BatchVerifyError::Internal)?;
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
