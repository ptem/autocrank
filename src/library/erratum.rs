use super::split_excerpt_frontmatter;
use crate::fsutil::{atomic_write_bytes, is_valid_slug, serialize_toml_frontmatter};
use anyhow::{Context, Result, bail};
use std::path::Path;

fn normalize_inline_text(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn validate_superseded_by(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    let Some((thread, card)) = trimmed.split_once('/') else {
        bail!("invalid --superseded-by `{trimmed}` (expected `<thread>/<card>`)");
    };
    if !is_valid_slug(thread) || !is_valid_slug(card) || card.contains('/') {
        bail!("invalid --superseded-by `{trimmed}` (expected `<thread>/<card>` with valid slugs)");
    }
    Ok(format!("{thread}/{card}"))
}

/// Record or clear a confirmed erratum on a library `SRC` excerpt.
///
/// Recording an erratum automatically clears `suspect = false` (promoting raw suspicion into
/// a confirmed erratum). Clearing (`note == None`) removes both `erratum` and `superseded_by`
/// without altering verbatim transcription `status` or `.evidence/_excerpts/` receipts.
pub fn set_excerpt_erratum(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    note: Option<&str>,
    superseded_by: Option<&str>,
) -> Result<()> {
    if !is_valid_slug(source_id) || !is_valid_slug(excerpt_slug) {
        bail!("invalid source or excerpt slug");
    }
    let p = crate::fsutil::safe_join_anchored(
        root,
        "library/excerpts",
        &format!("{source_id}/{excerpt_slug}.md"),
    )?;
    let bytes =
        crate::fsutil::read_regular_file_bounded(&p, crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES)
            .with_context(|| format!("read {}", p.display()))?;
    let raw =
        String::from_utf8(bytes).with_context(|| format!("decode UTF-8 in {}", p.display()))?;
    let (mut fm, body) = split_excerpt_frontmatter(&raw)?;

    match note {
        Some(raw_note) => {
            let clean_note = normalize_inline_text(raw_note);
            if clean_note.is_empty() {
                bail!("erratum note cannot be empty; pass `--clear` to remove an erratum");
            }
            let clean_sup = match superseded_by.map(str::trim).filter(|s| !s.is_empty()) {
                Some(raw_card) => Some(validate_superseded_by(raw_card)?),
                None => None,
            };
            fm.erratum = Some(clean_note);
            fm.superseded_by = clean_sup;
            fm.suspect = false;
        }
        None => {
            fm.erratum = None;
            fm.superseded_by = None;
        }
    }

    let updated = serialize_toml_frontmatter(&fm, &body)?;
    atomic_write_bytes(&p, updated.as_bytes())?;
    Ok(())
}

/// Format a concise single-line taint message for a card directly citing an erratum excerpt.
pub(crate) fn format_erratum_taint_message(
    sid: &str,
    ex_slug: &str,
    fm: &crate::model::ExcerptFrontmatter,
) -> String {
    if let Some(rep) = fm.superseded_by_card() {
        format!("erratum source: {sid}#{ex_slug} (use {rep})")
    } else {
        format!("erratum source: {sid}#{ex_slug}")
    }
}

/// Format an inline prompt tag suffix for `suspect` or `erratum` on an excerpt.
pub(crate) fn excerpt_prompt_flag_suffix(fm: &crate::model::ExcerptFrontmatter) -> String {
    if fm.suspect {
        " | SUSPECT".to_string()
    } else if let Some(note) = fm.erratum_note() {
        match fm.superseded_by_card() {
            Some(rep) => format!(" | ERRATUM ({note}; superseded by {rep})"),
            None => format!(" | ERRATUM ({note})"),
        }
    } else {
        String::new()
    }
}
