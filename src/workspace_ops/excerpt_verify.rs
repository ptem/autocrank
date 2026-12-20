use crate::library::{
    BatchVerifyError, BatchVerifyItem, BatchVerifyOutcome, SaveExcerptError, SaveExcerptOutcome,
    StructuredExcerptEdit, accept_tex_match_for_excerpt, commit_verified_excerpts,
    edit_excerpt_structured, set_excerpt_status, verify_all_source_excerpts_with_options,
};
use crate::merkle::{evaluate_workspace, restamp_legacy_receipts};
use crate::model::ExcerptStatus;
use crate::workspace::Workspace;
use anyhow::Result;
use std::path::Path;

fn restamp_after<T, E>(
    root: &Path,
    should_restamp: impl FnOnce(&T) -> bool,
    op: impl FnOnce() -> std::result::Result<T, E>,
    map_err: impl FnOnce(anyhow::Error) -> E,
) -> std::result::Result<(T, usize), E> {
    let pre_eval = Workspace::load(root).ok().map(|w| evaluate_workspace(&w));
    let out = op()?;
    let mut restamped = 0usize;
    if should_restamp(&out)
        && let Some(pre) = pre_eval
        && let Ok(ws_after) = Workspace::load(root)
    {
        let post = evaluate_workspace(&ws_after);
        restamped = restamp_legacy_receipts(&ws_after, &pre, &post).map_err(map_err)?;
    }
    Ok((out, restamped))
}

pub fn set_excerpt_status_and_restamp(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    status: ExcerptStatus,
) -> Result<()> {
    let _ = restamp_after(
        root,
        |_| true,
        || set_excerpt_status(root, source_id, excerpt_slug, status),
        |e| e,
    )?;
    Ok(())
}

pub fn verify_all_source_excerpts_and_restamp(
    root: &Path,
    source_id: &str,
    include_flagged: bool,
) -> Result<(usize, usize)> {
    let ((verified_count, _), restamped) = restamp_after(
        root,
        |(n, _)| *n > 0,
        || verify_all_source_excerpts_with_options(root, source_id, include_flagged),
        |e| e,
    )?;
    Ok((verified_count, restamped))
}

pub fn commit_verified_excerpts_and_restamp(
    root: &Path,
    items: &[BatchVerifyItem],
) -> std::result::Result<BatchVerifyOutcome, BatchVerifyError> {
    let (mut out, restamped_cards) = restamp_after(
        root,
        |o: &BatchVerifyOutcome| !o.verified.is_empty() || !o.reverted.is_empty(),
        || commit_verified_excerpts(root, items),
        BatchVerifyError::Internal,
    )?;
    out.restamped_cards = restamped_cards;
    Ok(out)
}

pub fn edit_excerpt_structured_and_restamp(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    expected_sha256: &str,
    fields: &StructuredExcerptEdit,
    want_verify: bool,
) -> std::result::Result<SaveExcerptOutcome, SaveExcerptError> {
    let (out, _) = restamp_after(
        root,
        |_| true,
        || {
            edit_excerpt_structured(
                root,
                source_id,
                excerpt_slug,
                expected_sha256,
                fields,
                want_verify,
            )
        },
        SaveExcerptError::Internal,
    )?;
    Ok(out)
}

pub fn accept_tex_match_and_restamp(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    expected_sha256: &str,
    selector: &str,
) -> std::result::Result<SaveExcerptOutcome, SaveExcerptError> {
    let (out, _) = restamp_after(
        root,
        |_| true,
        || accept_tex_match_for_excerpt(root, source_id, excerpt_slug, expected_sha256, selector),
        SaveExcerptError::Internal,
    )?;
    Ok(out)
}
