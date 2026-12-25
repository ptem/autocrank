use super::{
    SaveExcerptError, SaveExcerptOutcome, extract_tex_env_by_selector, load_library,
    save_excerpt_raw, split_excerpt_body, split_excerpt_frontmatter,
};
use crate::fsutil::{
    is_valid_slug, safe_join, serialize_toml_frontmatter, sha256_bytes, validate_no_control_bytes,
};
use crate::model::{ExcerptStatus, SourceProvenance};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Default, Deserialize)]
pub struct StructuredExcerptEdit {
    pub title: Option<String>,
    pub locator: Option<String>,
    pub pages: Option<String>,
    pub page_start: Option<u32>,
    pub verbatim: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub context: Option<Vec<String>>,
    #[serde(default)]
    pub conventions: Option<Vec<String>>,
    #[serde(default)]
    pub standing_assumptions: Option<String>,
    #[serde(default)]
    pub defaults: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TexDiffLine {
    /// `"eq"`, `"del"` (`- excerpt`), or `"add"` (`+ .tex`).
    pub kind: &'static str,
    pub text: String,
}

fn check_no_control_bytes(s: &str, field: &str) -> std::result::Result<(), SaveExcerptError> {
    validate_no_control_bytes(s, field).map_err(SaveExcerptError::BadInput)
}

pub(super) fn build_and_verify_body(
    verbatim_raw: &str,
    notes_raw: &str,
) -> std::result::Result<String, SaveExcerptError> {
    let verbatim = verbatim_raw.replace("\r\n", "\n").trim().to_string();
    let notes = notes_raw.replace("\r\n", "\n").trim().to_string();
    if verbatim.is_empty() {
        return Err(SaveExcerptError::BadInput(
            "Verbatim statement cannot be empty".into(),
        ));
    }
    check_no_control_bytes(&verbatim, "Verbatim statement")?;
    check_no_control_bytes(&notes, "Notes")?;

    let body = if notes.is_empty() {
        format!("\n{verbatim}\n")
    } else {
        format!("\n{verbatim}\n\n## Notes\n\n{notes}\n")
    };
    let (rt_verbatim, rt_notes) = split_excerpt_body(&body);
    if rt_verbatim.trim() != verbatim || rt_notes.trim() != notes {
        return Err(SaveExcerptError::BadInput(
            "Invalid `## ` heading across the hash boundary: keep `## Notes` out of the verbatim statement and use `### ` (not `## `) for subheadings inside Notes.".into(),
        ));
    }
    Ok(body)
}

/// Apply structured Hash-Boundary Editor edits to an existing excerpt via `save_excerpt_raw`,
/// enforcing optimistic concurrency (`expected_sha256`), round-trip boundary isolation between
/// hashed `verbatim_body` and unhashed `## Notes`, `OpenedTexExact` preservation on notes-only
/// edits, and the `fm.suspect` signing block.
pub fn edit_excerpt_structured(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    expected_sha256: &str,
    fields: &StructuredExcerptEdit,
    want_verify: bool,
) -> std::result::Result<SaveExcerptOutcome, SaveExcerptError> {
    if !is_valid_slug(source_id) || !is_valid_slug(excerpt_slug) {
        return Err(SaveExcerptError::BadInput(
            "Invalid source or excerpt slug".into(),
        ));
    }
    let path = safe_join(
        &root.join("library").join("excerpts"),
        &format!("{source_id}/{excerpt_slug}.md"),
    )
    .map_err(|e| SaveExcerptError::BadInput(e.to_string()))?;
    if !path.is_file() {
        return Err(SaveExcerptError::NotFound(format!(
            "Excerpt `{source_id}#{excerpt_slug}` not found."
        )));
    }
    let existing_bytes = fs::read(&path).map_err(|e| SaveExcerptError::Internal(e.into()))?;
    let cur_sha = sha256_bytes(&existing_bytes);
    if cur_sha != expected_sha256 {
        return Err(SaveExcerptError::Conflict(
            "Excerpt changed on disk since you opened it (possibly by an agent). Reload to avoid clobbering."
                .into(),
        ));
    }
    let raw_existing = String::from_utf8(existing_bytes)
        .map_err(|e| SaveExcerptError::Internal(anyhow::anyhow!("invalid UTF-8: {e}")))?;
    let (mut fm, old_body) = split_excerpt_frontmatter(&raw_existing)
        .map_err(|e| SaveExcerptError::BadInput(format!("Invalid excerpt frontmatter: {e}")))?;
    let (_, old_notes) = split_excerpt_body(&old_body);

    if want_verify && fm.suspect {
        return Err(SaveExcerptError::BadInput(
            "Cannot verify suspect excerpt; clear suspect flag with a reason or escalate via Audit as claim.".into(),
        ));
    }
    if let Some(ref title) = fields.title {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(SaveExcerptError::BadInput(
                "Excerpt title cannot be empty".into(),
            ));
        }
        fm.title = trimmed.to_string();
    }
    sync_excerpt_page_and_locator(
        &mut fm,
        fields.pages.as_deref(),
        fields.page_start,
        fields.locator.as_deref(),
    );
    if let Some(ref ctx_list) = fields.context {
        let mut clean = Vec::new();
        for c in ctx_list {
            let t = c.trim();
            if !t.is_empty() && !clean.iter().any(|x| x == t) {
                clean.push(t.to_string());
            }
        }
        fm.context = clean;
    }
    if let Some(ref conv_list) = fields.conventions {
        let mut clean = Vec::new();
        for c in conv_list {
            let t = c.trim();
            if !t.is_empty() && !clean.iter().any(|x| x == t) {
                clean.push(t.to_string());
            }
        }
        fm.conventions = clean;
    }
    if let Some(ref sa_raw) = fields.standing_assumptions {
        let sa_norm = sa_raw.replace("\r\n", "\n");
        let sa_trim = sa_norm.trim();
        if sa_trim.is_empty() {
            fm.standing_assumptions = None;
        } else {
            check_no_control_bytes(sa_trim, "Standing assumptions")?;
            fm.standing_assumptions = Some(sa_trim.to_string());
        }
    }
    if let Some(ref def_map) = fields.defaults {
        let mut clean = BTreeMap::new();
        for (k, v) in def_map {
            let kt = k.trim();
            let vt = v.trim();
            crate::conventions::validate_default_assignment(kt, vt, true)
                .map_err(|e| SaveExcerptError::BadInput(e.to_string()))?;
            clean.insert(kt.to_string(), vt.to_string());
        }
        fm.defaults = clean;
    }

    let effective_notes = fields.notes.as_deref().unwrap_or(&old_notes);
    let body = build_and_verify_body(&fields.verbatim, effective_notes)?;
    let serialized = serialize_toml_frontmatter(&fm, &body).map_err(SaveExcerptError::Internal)?;
    save_excerpt_raw(
        root,
        source_id,
        excerpt_slug,
        &serialized,
        expected_sha256,
        want_verify,
    )
}

pub(super) fn sync_excerpt_page_and_locator(
    fm: &mut crate::model::ExcerptFrontmatter,
    pages: Option<&str>,
    page_start: Option<u32>,
    locator: Option<&str>,
) {
    if let Some(loc) = locator {
        let trimmed = loc.trim();
        fm.locator = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(p) = pages {
        let trimmed = p.trim();
        fm.pages = (!trimmed.is_empty()).then(|| trimmed.to_string());
    }
    if let Some(ps) = page_start {
        fm.page_start = if ps == 0 { None } else { Some(ps) };
    } else if pages.is_some() {
        fm.page_start = None;
        fm.page_start = fm.effective_page_start();
    }
    if locator.is_none()
        && (page_start.is_some() || pages.is_some())
        && let Some(new_pg) = fm.page_start
        && let Some(ref mut loc) = fm.locator
        && let Some(updated) = replace_explicit_page_in_locator(loc, new_pg)
    {
        *loc = updated;
    }
}

fn replace_explicit_page_in_locator(raw: &str, new_page: u32) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let prev_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if prev_ok && matches!(bytes[i], b'p' | b'P') {
            let mut j = i + 1;
            if j < bytes.len() && matches!(bytes[j], b'p' | b'P') {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'.' {
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                let start = j;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j > start {
                    let mut out = String::with_capacity(raw.len() + 4);
                    out.push_str(&raw[..start]);
                    out.push_str(&new_page.to_string());
                    out.push_str(&raw[j..]);
                    return Some(out);
                }
            }
        }
        i += 1;
    }
    None
}

/// Replace an excerpt's `verbatim_body` with an explicit theorem environment (`selector` = `\label`
/// or 1-based index) from an `OpenedTex` source while preserving frontmatter, `context`,
/// `conventions`, and `## Notes`. Writes `env.full_block` (matching CLI `--from-tex`) so conjecture
/// environments stay `OpenedTexExact`-valid. Refuses if `fm.suspect` is true or source is not
/// `OpenedTex`.
pub fn accept_tex_match_for_excerpt(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    expected_sha256: &str,
    selector: &str,
) -> std::result::Result<SaveExcerptOutcome, SaveExcerptError> {
    if !is_valid_slug(source_id) || !is_valid_slug(excerpt_slug) {
        return Err(SaveExcerptError::BadInput(
            "Invalid source or excerpt slug".into(),
        ));
    }
    let sel = selector.trim();
    if sel.is_empty() {
        return Err(SaveExcerptError::BadInput(
            "Explicit TeX environment selector (label or index) is required".into(),
        ));
    }
    let lib = load_library(root);
    let Some(src) = lib.index.sources.get(source_id) else {
        return Err(SaveExcerptError::NotFound(format!(
            "Unknown library source `{source_id}`"
        )));
    };
    if src.provenance != SourceProvenance::OpenedTex {
        return Err(SaveExcerptError::BadInput(format!(
            "Source `{source_id}` is `{}` (Accept TeX requires `opened_tex` provenance)",
            src.provenance.label()
        )));
    }
    let path = safe_join(
        &root.join("library").join("excerpts"),
        &format!("{source_id}/{excerpt_slug}.md"),
    )
    .map_err(|e| SaveExcerptError::BadInput(e.to_string()))?;
    if !path.is_file() {
        return Err(SaveExcerptError::NotFound(format!(
            "Excerpt `{source_id}#{excerpt_slug}` not found."
        )));
    }
    let existing_bytes = fs::read(&path).map_err(|e| SaveExcerptError::Internal(e.into()))?;
    let cur_sha = sha256_bytes(&existing_bytes);
    if cur_sha != expected_sha256 {
        return Err(SaveExcerptError::Conflict(
            "Excerpt changed on disk since you opened it. Reload before accepting TeX.".into(),
        ));
    }
    let raw_existing = String::from_utf8(existing_bytes)
        .map_err(|e| SaveExcerptError::Internal(anyhow::anyhow!("invalid UTF-8: {e}")))?;
    let (mut fm, old_body) = split_excerpt_frontmatter(&raw_existing)
        .map_err(|e| SaveExcerptError::BadInput(format!("Invalid excerpt frontmatter: {e}")))?;
    if fm.suspect {
        return Err(SaveExcerptError::BadInput(
            "Cannot accept TeX and verify a suspect excerpt; clear suspect flag first.".into(),
        ));
    }
    let env = extract_tex_env_by_selector(root, source_id, sel)
        .map_err(|e| SaveExcerptError::BadInput(e.to_string()))?;
    let (_, old_notes) = split_excerpt_body(&old_body);
    let body = build_and_verify_body(&env.full_block, &old_notes)?;
    fm.status = ExcerptStatus::Draft;
    let serialized = serialize_toml_frontmatter(&fm, &body).map_err(SaveExcerptError::Internal)?;
    save_excerpt_raw(
        root,
        source_id,
        excerpt_slug,
        &serialized,
        expected_sha256,
        false,
    )
}

/// Compute a simple line-by-line diff with `- excerpt` (`del`) and `+ .tex` (`add`) polarity.
pub fn compute_tex_diff_lines(excerpt_verbatim: &str, tex_block: &str) -> Vec<TexDiffLine> {
    let a: Vec<&str> = excerpt_verbatim
        .trim()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let b: Vec<&str> = tex_block
        .trim()
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    crate::diff::lcs_line_diff(&a, &b, 40_000)
        .into_iter()
        .map(|op| match op {
            crate::diff::DiffOp::Eq(line, _, _) => TexDiffLine {
                kind: "eq",
                text: line.to_string(),
            },
            crate::diff::DiffOp::Del(line, _) => TexDiffLine {
                kind: "del",
                text: line.to_string(),
            },
            crate::diff::DiffOp::Add(line, _) => TexDiffLine {
                kind: "add",
                text: line.to_string(),
            },
        })
        .collect()
}

/// Strip leading optional `[Title]` and `\label{...}` from an extracted trusted theorem body
/// for cleaner display diffs against Markdown/KaTeX excerpts.
pub fn clean_tex_env_inner(inner: &str) -> String {
    let stripped = super::strip_tex_labels(super::strip_leading_opt_bracket(inner));
    stripped.trim().to_string()
}

/// True when two TeX/Markdown theorem texts differ ONLY in math-environment framing, sizing
/// macros (`\left`/`\right`/`\bigg`/`\limits`), or whitespace (e.g. `$$\begin{aligned}...\end{aligned}$$`
/// vs `\begin{align*}...\end{align*}`).
pub fn is_formatting_only_tex_diff(excerpt_verbatim: &str, tex_target: &str) -> bool {
    normalize_tex_for_format_eq(excerpt_verbatim) == normalize_tex_for_format_eq(tex_target)
}

fn normalize_tex_for_format_eq(s: &str) -> String {
    let no_comments = super::strip_tex_comments(s);
    let no_labels = super::strip_tex_labels(&no_comments);
    let mut cur = no_labels.replace("\r\n", "\n");
    for pat in [
        "\\begin{aligned}",
        "\\end{aligned}",
        "\\begin{align*}",
        "\\end{align*}",
        "\\begin{align}",
        "\\end{align}",
        "\\begin{equation*}",
        "\\end{equation*}",
        "\\begin{equation}",
        "\\end{equation}",
        "\\begin{gather*}",
        "\\end{gather*}",
        "\\begin{gather}",
        "\\end{gather}",
        "\\begin{multline*}",
        "\\end{multline*}",
        "\\begin{multline}",
        "\\end{multline}",
        "\\limits",
        "\\displaystyle",
        "\\left",
        "\\right",
        "\\Biggl",
        "\\Biggr",
        "\\Bigg",
        "\\biggl",
        "\\biggr",
        "\\bigg",
        "\\Bigl",
        "\\Bigr",
        "\\Big",
        "\\bigl",
        "\\bigr",
        "\\big",
        "$$",
        "\\[",
        "\\]",
        "\\(",
        "\\)",
        "\\\\",
        "&=",
        "&",
        "$",
    ] {
        cur = cur.replace(pat, " ");
    }
    // Collapse whitespace and normalize spacing around punctuation/braces.
    let mut out = String::with_capacity(cur.len());
    for ch in cur.chars() {
        if !ch.is_whitespace() {
            out.push(ch);
        }
    }
    out
}
