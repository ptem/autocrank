//! Pure `(before, after)` epistemic transition validators shared between interactive
//! Claude PreToolUse hooks (`src/harness.rs`) and unattended Cook/Swarm post-turn guards
//! (`src/cook/guard/`).

use crate::model::{ExcerptDoc, ExcerptStatus, LibraryIndex, SourceProvenance};
use std::collections::BTreeMap;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExcerptTransitionStatus {
    Allowed,
    NewlyVerified,
}

/// Validate a `(before, after)` transition on `library/index.toml`.
///
/// Forbids deleting/renaming existing sources, changing provenance, or removing existing
/// `scan_flags`. For newly added sources with `LocalPdf` or `OpenedTex` provenance:
/// - When `verify_backed_in_root` is `None` (interactive hand-edit hook), forbids introducing
///   verified provenance by hand.
/// - When `verify_backed_in_root` is `Some(root)` (post-turn cook guard), requires the backing
///   PDF blob or unpacked `.tex` directory to exist on disk.
pub fn validate_library_index_transition(
    old_idx: &LibraryIndex,
    new_idx: &LibraryIndex,
    verify_backed_in_root: Option<&Path>,
) -> Result<(), String> {
    for (sid, old_src) in &old_idx.sources {
        match new_idx.sources.get(sid) {
            None => {
                return Err(format!(
                    "delete library source `{sid}` (delete or rename in `library/index.toml` prevents provenance laundering)"
                ));
            }
            Some(new_src) if old_src.provenance != new_src.provenance => {
                return Err(format!(
                    "change `{sid}` provenance from `{}` to `{}` in `library/index.toml`",
                    old_src.provenance.label(),
                    new_src.provenance.label()
                ));
            }
            Some(new_src)
                if old_src
                    .scan_flags
                    .iter()
                    .any(|f| !new_src.scan_flags.contains(f)) =>
            {
                return Err(format!(
                    "remove `scan_flags` from library source `{sid}` in `library/index.toml` (clearing scan flags is human-only)"
                ));
            }
            Some(_) => {}
        }
    }
    for (sid, new_src) in &new_idx.sources {
        if old_idx.sources.contains_key(sid) {
            continue;
        }
        match (new_src.provenance, verify_backed_in_root) {
            (SourceProvenance::LocalPdf | SourceProvenance::OpenedTex, None) => {
                return Err(format!(
                    "introduce or rename `{sid}` with verified provenance `{}` by hand-editing `library/index.toml`",
                    new_src.provenance.label()
                ));
            }
            (SourceProvenance::LocalPdf, Some(root)) => {
                if super::resolve_local_pdf_blob(root, sid, new_src).is_err() {
                    return Err(format!(
                        "add unbacked `local_pdf` source `{sid}` to `library/index.toml` without a real PDF blob on disk"
                    ));
                }
            }
            (SourceProvenance::OpenedTex, Some(root)) => {
                let has_tex = new_src.tex_dir.as_deref().is_some_and(|d| {
                    crate::fsutil::safe_join(&root.join("library"), d).is_ok_and(|p| {
                        p.is_dir() && std::fs::read_dir(&p).is_ok_and(|mut it| it.next().is_some())
                    })
                });
                if !has_tex {
                    return Err(format!(
                        "add unbacked `opened_tex` source `{sid}` to `library/index.toml` without unpacked `.tex` files on disk"
                    ));
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// Validate a `(before, after)` provenance map transition on legacy `threads/<t>/sources.toml`.
pub fn validate_sources_provenance_transition(
    old_sources: &BTreeMap<String, SourceProvenance>,
    new_sources: &BTreeMap<String, SourceProvenance>,
    file_label: &str,
) -> Result<(), String> {
    for (sid, old_prov) in old_sources {
        match new_sources.get(sid) {
            None => {
                return Err(format!(
                    "delete or rename existing source `{sid}` in `{file_label}` (prevents provenance laundering)"
                ));
            }
            Some(new_prov) if old_prov != new_prov => {
                return Err(format!(
                    "change `{sid}` provenance from `{}` to `{}` in `{file_label}`",
                    old_prov.label(),
                    new_prov.label()
                ));
            }
            Some(_) => {}
        }
    }
    for (sid, new_prov) in new_sources {
        if !old_sources.contains_key(sid)
            && matches!(
                new_prov,
                SourceProvenance::LocalPdf | SourceProvenance::OpenedTex
            )
        {
            return Err(format!(
                "introduce or rename `{sid}` with verified provenance `{}` by hand-editing `{file_label}`",
                new_prov.label()
            ));
        }
    }
    Ok(())
}

/// Validate a `(before, after)` transition on a `library/excerpts/<source>/<slug>.md` document.
///
/// Forbids clearing `suspect = true`, clearing confirmed `erratum`, or modifying `verbatim_body`
/// while leaving `status = "verified"`. Returns `Ok(ExcerptTransitionStatus::NewlyVerified)` when
/// an excerpt transitions into `status = "verified"` so callers can enforce human-only or exact
/// `OpenedTex` policies.
pub fn validate_excerpt_transition(
    before_doc: Option<&ExcerptDoc>,
    after_doc: &ExcerptDoc,
) -> Result<ExcerptTransitionStatus, String> {
    if let Some(prev) = before_doc {
        if prev.frontmatter.suspect && !after_doc.frontmatter.suspect {
            return Err(
                "clearing `suspect = true` on a library excerpt is human-only (`autocrank source suspect --clear` in an interactive terminal or `autocrank serve`)"
                    .to_string(),
            );
        }
        if prev.frontmatter.has_erratum() && !after_doc.frontmatter.has_erratum() {
            return Err(
                "clearing a confirmed `erratum` on a library excerpt is human-only (`autocrank source erratum --clear` in an interactive terminal or `autocrank serve`)"
                    .to_string(),
            );
        }
        if prev.frontmatter.status == ExcerptStatus::Verified
            && after_doc.frontmatter.status == ExcerptStatus::Verified
            && super::excerpt_body_hash(&prev.verbatim_body)
                != super::excerpt_body_hash(&after_doc.verbatim_body)
        {
            return Err(
                "do not edit the verbatim statement of an already-verified excerpt while leaving `status = \"verified\"` (demote to `status = \"draft\"` for human re-verification, or put working remarks under `## Notes`)"
                    .to_string(),
            );
        }
    }
    let was_verified = before_doc.is_some_and(|b| b.frontmatter.status == ExcerptStatus::Verified);
    if after_doc.frontmatter.status == ExcerptStatus::Verified && !was_verified {
        return Ok(ExcerptTransitionStatus::NewlyVerified);
    }
    Ok(ExcerptTransitionStatus::Allowed)
}
