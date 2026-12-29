use super::scan::scan_source_artifacts_sync_preserving_pdf;
use super::{
    MAX_TRANSCRIPT_BYTES, append_note_to_excerpt_body, canonicalize_whitespace, collect_tex_files,
    collect_theorem_env_sets, excerpt_matches_source_tex, extract_matching_env_blocks,
    load_library, mutate_library_index, resolve_local_pdf_blob, split_excerpt_body,
    split_excerpt_frontmatter, strip_leading_opt_bracket, strip_tex_comments, strip_tex_labels,
    validate_library_subpath, validate_library_tex_dir,
};
use crate::fsutil::{atomic_write_bytes, is_valid_slug, serialize_toml_frontmatter};
use crate::model::*;
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

/// One theorem-like environment discovered inside a source's unpacked arXiv `.tex` files.
#[derive(Debug, Clone, Serialize)]
pub struct TexEnvEntry {
    pub index: usize,
    pub env_name: String,
    pub is_trusted: bool,
    pub label: Option<String>,
    pub preview: String,
    pub full_block: String,
    pub inner: String,
}

fn extract_first_tex_label(block: &str) -> Option<String> {
    let pos = block.find("\\label{")?;
    let rest = &block[pos + "\\label{".len()..];
    let end = rest.find('}')?;
    let lbl = rest[..end].trim();
    (!lbl.is_empty()).then(|| lbl.to_string())
}

/// Enumerate all theorem-like environments in an `OpenedTex` source's unpacked `.tex` tree
/// given an already-loaded `LibrarySource` (avoids reloading `library/index.toml` and excerpts).
pub fn list_source_tex_envs_for_source(
    root: &Path,
    source_id: &str,
    src: &LibrarySource,
) -> Result<Vec<TexEnvEntry>> {
    if !is_valid_slug(source_id) {
        bail!("invalid source id `{source_id}`");
    }
    let Some(ref tex_rel) = src.tex_dir else {
        bail!(
            "source `{source_id}` has no unpacked `.tex` directory (run `autocrank source fetch`)"
        );
    };
    let (tex_root_name, tex_sub) = validate_library_tex_dir(tex_rel)?;
    let tex_dir = crate::fsutil::safe_join_strict_child_anchored(
        root,
        &format!("library/{tex_root_name}"),
        &tex_sub,
    )?;
    if !tex_dir.is_dir() {
        bail!("unpacked `.tex` directory missing for `{source_id}`; run `autocrank source fetch`");
    }
    let mut tex_files = Vec::new();
    collect_tex_files(&tex_dir, 0, &mut tex_files);
    let (trusted_envs, conjecture_envs) = collect_theorem_env_sets(&tex_files);
    let mut all_allowed: BTreeSet<String> = trusted_envs.clone();
    all_allowed.extend(conjecture_envs);

    let mut out = Vec::new();
    for tex in &tex_files {
        for (env_name, full_block, inner) in extract_matching_env_blocks(tex, &all_allowed) {
            let is_trusted = trusted_envs.contains(&env_name);
            let label = extract_first_tex_label(&full_block);
            let preview: String = canonicalize_whitespace(&strip_tex_labels(&inner))
                .chars()
                .take(120)
                .collect();
            let index = out.len() + 1;
            out.push(TexEnvEntry {
                index,
                env_name,
                is_trusted,
                label,
                preview,
                full_block,
                inner,
            });
        }
    }
    Ok(out)
}

/// Enumerate all theorem-like environments in an `OpenedTex` source's unpacked `.tex` tree.
pub fn list_source_tex_envs(root: &Path, source_id: &str) -> Result<Vec<TexEnvEntry>> {
    if !is_valid_slug(source_id) {
        bail!("invalid source id `{source_id}`");
    }
    let lib = load_library(root);
    let src = lib
        .index
        .sources
        .get(source_id)
        .ok_or_else(|| anyhow!("unknown library source `{source_id}`"))?;
    list_source_tex_envs_for_source(root, source_id, src)
}

/// Select one theorem environment by exact `\label{...}` or 1-based index from `list_source_tex_envs`.
pub fn extract_tex_env_by_selector(
    root: &Path,
    source_id: &str,
    selector: &str,
) -> Result<TexEnvEntry> {
    let sel = selector.trim();
    if sel.is_empty() {
        bail!("--from-tex selector cannot be empty (pass a \\label name or 1-based index)");
    }
    let envs = list_source_tex_envs(root, source_id)?;
    if let Ok(idx) = sel.parse::<usize>()
        && idx >= 1
        && idx <= envs.len()
    {
        return Ok(envs[idx - 1].clone());
    }
    if let Some(found) = envs
        .iter()
        .find(|e| e.label.as_deref().is_some_and(|l| l == sel))
    {
        return Ok(found.clone());
    }
    bail!(
        "no theorem environment matching `{sel}` in `{source_id}` (run `autocrank source show {source_id} --tex-envs` to list available labels and indices)"
    )
}

/// Compare an excerpt's verbatim body against the closest unpacked `.tex` theorem environment,
/// aligned with `excerpt_matches_source_tex` (`trusted_envs` vs conjecture `full_block` framing)
/// and suppressing zero-overlap candidates.
pub fn closest_tex_env_diff(
    root: &Path,
    source_id: &str,
    verbatim: &str,
) -> Option<(TexEnvEntry, bool)> {
    let envs = match list_source_tex_envs(root, source_id) {
        Ok(v) if !v.is_empty() => v,
        _ => return None,
    };
    IndexedTexEnvs::new(envs).closest_diff(verbatim)
}

/// Pre-normalized and pre-tokenized index over a source's `.tex` theorem environments so
/// comparing many excerpts against the same source avoids `O(E * M)` repeated normalization.
pub struct IndexedTexEnvs {
    envs: Vec<TexEnvEntry>,
    exact_lookup: std::collections::HashMap<String, usize>,
    cand_tokens: Vec<std::collections::HashSet<String>>,
}

impl IndexedTexEnvs {
    pub fn new(envs: Vec<TexEnvEntry>) -> Self {
        let mut exact_lookup: std::collections::HashMap<String, usize> =
            std::collections::HashMap::with_capacity(envs.len() * 2);
        let mut cand_tokens = Vec::with_capacity(envs.len());
        for (idx, env) in envs.iter().enumerate() {
            let full_c = canonicalize_whitespace(&strip_tex_labels(&env.full_block));
            let inner_c = canonicalize_whitespace(&strip_tex_labels(&env.inner));
            exact_lookup.entry(full_c).or_insert(idx);
            if env.is_trusted {
                exact_lookup.entry(inner_c.clone()).or_insert(idx);
                let inner_no_opt = canonicalize_whitespace(&strip_tex_labels(
                    strip_leading_opt_bracket(&env.inner),
                ));
                exact_lookup.entry(inner_no_opt).or_insert(idx);
            }
            let toks: std::collections::HashSet<String> =
                inner_c.split_whitespace().map(str::to_string).collect();
            cand_tokens.push(toks);
        }
        Self {
            envs,
            exact_lookup,
            cand_tokens,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.envs.is_empty()
    }

    pub fn entries(&self) -> &[TexEnvEntry] {
        &self.envs
    }

    pub fn closest_diff(&self, verbatim: &str) -> Option<(TexEnvEntry, bool)> {
        let needle = canonicalize_whitespace(&strip_tex_labels(&strip_tex_comments(verbatim)));
        let needle_tokens: std::collections::HashSet<&str> = needle.split_whitespace().collect();
        if needle_tokens.is_empty() {
            return None;
        }
        if let Some(&idx) = self.exact_lookup.get(&needle) {
            return Some((self.envs[idx].clone(), true));
        }
        let n_len = needle_tokens.len();
        let mut best: Option<(usize, usize, usize)> = None;
        for (idx, c_toks) in self.cand_tokens.iter().enumerate() {
            let inter = if n_len <= c_toks.len() {
                needle_tokens
                    .iter()
                    .filter(|&&t| c_toks.contains(t))
                    .count()
            } else {
                c_toks
                    .iter()
                    .filter(|t| needle_tokens.contains(t.as_str()))
                    .count()
            };
            if inter == 0 {
                continue;
            }
            let union = (n_len + c_toks.len() - inter).max(1);
            let score = inter * 1000 / union;
            if best.is_none_or(|(bs, bi, _)| (score, inter) > (bs, bi)) {
                best = Some((score, inter, idx));
            }
        }
        best.and_then(|(score, inter, idx)| {
            (score >= 120 || inter >= 3).then(|| (self.envs[idx].clone(), false))
        })
    }
}

#[derive(Debug, Default)]
pub struct EditExcerptOpts<'a> {
    pub title: Option<&'a str>,
    pub pages: Option<&'a str>,
    pub page_start: Option<u32>,
    pub locator: Option<&'a str>,
    pub body: Option<&'a str>,
    pub add_context: &'a [String],
    pub rm_context: &'a [String],
    pub add_conv: &'a [String],
    pub rm_conv: &'a [String],
    pub append_note: Option<&'a str>,
    /// `None` = unchanged, `Some(None)` = clear, `Some(Some(text))` = set.
    pub standing_assumptions: Option<Option<&'a str>>,
    pub set_defaults: &'a [(String, String)],
    pub unset_defaults: &'a [String],
}

#[derive(Debug, Clone)]
pub struct EditExcerptOutcome {
    pub body_changed: bool,
    pub auto_verified: bool,
    pub final_status: ExcerptStatus,
    pub body_hash: String,
}

/// Edit metadata, links, notes, or verbatim statement on an existing excerpt without hand-editing
/// TOML frontmatter. Preserves `.evidence/_excerpts/` receipts whenever `verbatim_body` is unchanged.
pub fn edit_excerpt(
    root: &Path,
    source_id: &str,
    excerpt_slug: &str,
    opts: &EditExcerptOpts<'_>,
) -> Result<EditExcerptOutcome> {
    if !is_valid_slug(source_id) || !is_valid_slug(excerpt_slug) {
        bail!("invalid source or excerpt slug");
    }
    let path = crate::fsutil::safe_join_anchored(
        root,
        "library/excerpts",
        &format!("{source_id}/{excerpt_slug}.md"),
    )?;
    let bytes = crate::fsutil::read_regular_file_bounded(
        &path,
        crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
    )
    .with_context(|| format!("read {}", path.display()))?;
    let raw =
        String::from_utf8(bytes).with_context(|| format!("decode UTF-8 in {}", path.display()))?;
    let (mut fm, old_body) = split_excerpt_frontmatter(&raw)?;
    let (old_verbatim, old_notes) = split_excerpt_body(&old_body);
    let old_hash = super::excerpt_verify_hash_parts(&fm, &old_verbatim);

    if let Some(t) = opts.title.map(str::trim).filter(|s| !s.is_empty()) {
        fm.title = t.to_string();
    }
    super::edit::sync_excerpt_page_and_locator(&mut fm, opts.pages, opts.page_start, opts.locator);
    for ctx in opts.add_context {
        let t = ctx.trim();
        if !t.is_empty() && !fm.context.iter().any(|c| c == t) {
            fm.context.push(t.to_string());
        }
    }
    if !opts.rm_context.is_empty() {
        fm.context
            .retain(|c| !opts.rm_context.iter().any(|r| r.trim() == c));
    }
    for cv in opts.add_conv {
        let t = cv.trim();
        if !t.is_empty() && !fm.conventions.iter().any(|c| c == t) {
            fm.conventions.push(t.to_string());
        }
    }
    if !opts.rm_conv.is_empty() {
        fm.conventions
            .retain(|c| !opts.rm_conv.iter().any(|r| r.trim() == c));
    }
    if let Some(sa_patch) = opts.standing_assumptions {
        match sa_patch {
            None => fm.standing_assumptions = None,
            Some(raw_sa) => {
                let cleaned = raw_sa.replace("\r\n", "\n");
                let trimmed = cleaned.trim();
                if trimmed.is_empty() {
                    fm.standing_assumptions = None;
                } else {
                    crate::fsutil::validate_no_control_bytes(trimmed, "standing assumptions")
                        .map_err(|e| anyhow::anyhow!("{e}"))?;
                    fm.standing_assumptions = Some(trimmed.to_string());
                }
            }
        }
    }
    for (k, v) in opts.set_defaults {
        let kt = k.trim();
        let vt = v.trim();
        crate::conventions::validate_default_assignment(kt, vt, true)
            .map_err(|e| anyhow::anyhow!("{e}"))?;
        fm.defaults.insert(kt.to_string(), vt.to_string());
    }
    for k in opts.unset_defaults {
        fm.defaults.remove(k.trim());
    }

    let mut new_body = if let Some(b_raw) = opts.body {
        super::edit::build_and_verify_body(b_raw, &old_notes).map_err(|e| match e {
            super::SaveExcerptError::BadInput(msg) => {
                if msg.contains("control byte") {
                    anyhow::anyhow!("{msg}; pass `--stdin <<'EOF'` instead")
                } else {
                    anyhow::anyhow!("{msg}")
                }
            }
            super::SaveExcerptError::Conflict(msg) | super::SaveExcerptError::NotFound(msg) => {
                anyhow::anyhow!("{msg}")
            }
            super::SaveExcerptError::Internal(err) => err,
        })?
    } else {
        old_body
    };

    if let Some(note) = opts.append_note.map(str::trim).filter(|s| !s.is_empty()) {
        let bullet = if note.starts_with("- ") {
            note.to_string()
        } else {
            format!("- {note}")
        };
        new_body = append_note_to_excerpt_body(&new_body, &bullet);
    }

    let (new_verbatim, _) = split_excerpt_body(&new_body);
    let new_hash = super::excerpt_verify_hash_parts(&fm, &new_verbatim);
    let body_changed = new_hash != old_hash;
    let mut auto_verified = false;
    if body_changed {
        let inline_scope_empty =
            crate::conventions::resolve_excerpt_ambient_scope(None, &fm).is_empty();
        if !fm.suspect
            && inline_scope_empty
            && excerpt_matches_source_tex(root, source_id, &new_verbatim)
        {
            fm.status = ExcerptStatus::Verified;
            auto_verified = true;
            super::write_excerpt_verify_receipt_with_hash(
                root,
                source_id,
                excerpt_slug,
                new_hash.clone(),
                ExcerptVerifyMethod::OpenedTexExact,
                None,
            )?;
        } else if fm.status == ExcerptStatus::Verified {
            fm.status = ExcerptStatus::Draft;
            super::remove_excerpt_verify_receipt(root, source_id, excerpt_slug);
        }
    }

    let serialized = serialize_toml_frontmatter(&fm, &new_body)?;
    atomic_write_bytes(&path, serialized.as_bytes())?;
    Ok(EditExcerptOutcome {
        body_changed,
        auto_verified,
        final_status: fm.status,
        body_hash: new_hash,
    })
}

/// Append a page-sliced Markdown transcript onto `library/transcripts/<source_id>.md`
/// so parallel subagents can transcribe multi-page scanned lecture notes incrementally.
pub fn attach_transcript_append(
    root: &Path,
    source_id: &str,
    src_path: &Path,
    pages_label: Option<&str>,
) -> Result<PathBuf> {
    if !is_valid_slug(source_id) {
        bail!("invalid source id `{source_id}`");
    }
    if !src_path.is_file() {
        bail!("transcript file not found: {}", src_path.display());
    }
    let src_len = fs::metadata(src_path)?.len();
    if src_len > MAX_TRANSCRIPT_BYTES as u64 {
        bail!(
            "transcript slice `{}` exceeds max {} MB limit",
            src_path.display(),
            MAX_TRANSCRIPT_BYTES / (1024 * 1024)
        );
    }
    let slice_bytes = fs::read(src_path)?;
    let slice_text = String::from_utf8(slice_bytes)
        .with_context(|| format!("transcript `{}` must be valid UTF-8", src_path.display()))?
        .replace("\r\n", "\n");

    let tr_rel = format!("transcripts/{source_id}.md");
    let mut dest_out: Option<PathBuf> = None;
    mutate_library_index(root, |idx| {
        let Some(saved) = idx.sources.get_mut(source_id) else {
            bail!("unknown library source `{source_id}`");
        };
        let tr_dir = crate::fsutil::verify_anchored_dir_chain(root, "library/transcripts")?;
        fs::create_dir_all(&tr_dir)?;
        let dest = crate::fsutil::safe_join_strict_child_anchored(
            root,
            "library/transcripts",
            &format!("{source_id}.md"),
        )?;

        let mut combined = if dest.is_file() {
            fs::read_to_string(&dest)?.replace("\r\n", "\n")
        } else {
            String::new()
        };
        if !combined.is_empty() && !combined.ends_with('\n') {
            combined.push('\n');
        }
        if let Some(lbl) = pages_label.map(str::trim).filter(|s| !s.is_empty())
            && !slice_text.contains("=== PAGE ")
        {
            combined.push_str(&format!("\n=== PAGE {lbl} ===\n\n"));
        } else if !combined.is_empty() {
            combined.push('\n');
        }
        combined.push_str(slice_text.trim_start_matches('\n'));
        if !combined.ends_with('\n') {
            combined.push('\n');
        }
        if combined.len() > MAX_TRANSCRIPT_BYTES {
            bail!(
                "combined transcript for `{source_id}` exceeds max {} MB limit",
                MAX_TRANSCRIPT_BYTES / (1024 * 1024)
            );
        }
        atomic_write_bytes(&dest, combined.as_bytes())?;
        saved.transcript = Some(tr_rel.clone());
        saved.scan_flags = scan_source_artifacts_sync_preserving_pdf(root, source_id, saved);
        dest_out = Some(dest);
        Ok(())
    })?;
    dest_out.ok_or_else(|| anyhow!("unknown library source `{source_id}`"))
}

fn escape_bib_ampersands(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_bs = false;
    for ch in s.chars() {
        if ch == '&' && !prev_bs {
            out.push_str("\\&");
        } else {
            out.push(ch);
        }
        prev_bs = ch == '\\' && !prev_bs;
    }
    out
}

/// Format a clean, macro-expanded BibTeX entry for a library source (for `source list --format bibtex`).
pub fn format_source_bibtex(slug: &str, src: &LibrarySource) -> String {
    if let Some(ref raw) = src.bibtex
        && let Ok(entries) = crate::bibtex::parse_bibtex(raw)
        && let Some(entry) = entries.first()
    {
        let mut out = crate::bibtex::format_bibtex_entry_safe(
            &entry.entry_type,
            &entry.cite_key,
            &entry.fields,
        );
        out.push('\n');
        return out;
    }
    let entry_type = match src.kind {
        Some(SourceKind::Book) => "book",
        Some(SourceKind::Paper) => "article",
        _ => "misc",
    };
    let escaped_title = crate::bibtex::balance_bibtex_braces(&escape_bib_ampersands(&src.citation));
    let mut out = format!("@{entry_type}{{{slug},\n");
    out.push_str(&format!("  title = {{{escaped_title}}},\n"));
    if let Some(ref doi) = src.doi {
        let safe_doi = crate::bibtex::balance_bibtex_braces(doi);
        out.push_str(&format!("  doi = {{{safe_doi}}},\n"));
    }
    if let Some(ref aid) = src.arxiv_id {
        let safe_aid = crate::bibtex::balance_bibtex_braces(aid);
        out.push_str(&format!(
            "  eprint = {{{safe_aid}}},\n  archivePrefix = {{arXiv}},\n"
        ));
    }
    if let Some(ref url) = src.url {
        out.push_str(&format!("  url = {{{url}}},\n"));
    }
    out.push_str("}\n");
    out
}

/// Extract page anchor labels (`=== PAGE N ===`) from already-loaded transcript text.
pub fn parse_transcript_page_coverage(text: &str) -> Vec<String> {
    let mut pages = Vec::new();
    for line in text.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("=== PAGE ")
            && let Some(lbl) = rest.strip_suffix(" ===")
        {
            pages.push(lbl.trim().to_string());
        }
    }
    pages
}

/// Count page anchors (`=== PAGE N ===`) inside a source's tracked transcript or cache.
pub fn transcript_page_coverage(root: &Path, src: &LibrarySource) -> Vec<String> {
    const MAX_TRANSCRIPT_COVERAGE_BYTES: u64 = 16 * 1024 * 1024;
    let raw = src
        .transcript
        .as_deref()
        .and_then(|rel| validate_library_subpath(rel, "transcripts").ok())
        .and_then(|sub| {
            crate::fsutil::safe_join_strict_child_anchored(root, "library/transcripts", &sub).ok()
        })
        .and_then(|p| {
            crate::fsutil::read_regular_file_bounded(&p, MAX_TRANSCRIPT_COVERAGE_BYTES).ok()
        })
        .and_then(|b| String::from_utf8(b).ok());
    let Some(text) = raw else {
        return Vec::new();
    };
    parse_transcript_page_coverage(&text)
}

/// Check if a source's local PDF blob is currently present on disk.
pub fn source_has_local_blob(root: &Path, slug: &str, src: &LibrarySource) -> bool {
    resolve_local_pdf_blob(root, slug, src).is_ok()
}
