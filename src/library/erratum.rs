use super::{excerpt_body_hash, split_excerpt_body, split_excerpt_frontmatter};
use crate::workspace::{atomic_write_bytes, is_valid_slug, safe_join, serialize_toml_frontmatter};
use anyhow::{Context, Result, bail};
use std::fs;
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

/// Record or clear a confirmed erratum on a library `SRC` excerpt while asserting
/// `verbatim_body` SHA-256 invariance fail-closed before writing.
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
    let p = safe_join(
        &root.join("library").join("excerpts"),
        &format!("{source_id}/{excerpt_slug}.md"),
    )?;
    let raw = fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
    let (mut fm, body) = split_excerpt_frontmatter(&raw)?;
    let (old_verbatim, _) = split_excerpt_body(&body);
    let old_hash = excerpt_body_hash(&old_verbatim);

    match note.map(normalize_inline_text).filter(|s| !s.is_empty()) {
        Some(clean_note) => {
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

    let (new_verbatim, _) = split_excerpt_body(&body);
    if excerpt_body_hash(&new_verbatim) != old_hash {
        bail!("refusing to write erratum: internal check detected verbatim excerpt body drift");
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
