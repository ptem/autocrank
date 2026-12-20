use super::scan::scan_source_artifacts_sync_preserving_pdf;
use super::{
    MAX_TRANSCRIPT_BYTES, append_note_to_excerpt_body, canonicalize_whitespace, collect_tex_files,
    collect_theorem_env_sets, excerpt_body_hash, excerpt_matches_source_tex,
    extract_matching_env_blocks, load_library, load_library_index_strict, mutate_library_index,
    resolve_local_pdf_blob, safe_join_strict_child, split_excerpt_body, split_excerpt_frontmatter,
    strip_leading_opt_bracket, strip_tex_comments, strip_tex_labels, validate_library_subpath,
    validate_library_tex_dir, write_excerpt_verify_receipt,
};
use crate::model::*;
use crate::workspace::{
    Workspace, atomic_write_bytes, is_valid_slug, safe_join, serialize_toml_frontmatter,
};
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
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
    let tex_dir = safe_join_strict_child(&root.join("library").join(tex_root_name), &tex_sub)?;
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
    let path = safe_join(
        &root.join("library").join("excerpts"),
        &format!("{source_id}/{excerpt_slug}.md"),
    )?;
    let raw = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let (mut fm, old_body) = split_excerpt_frontmatter(&raw)?;
    let (old_verbatim, old_notes) = split_excerpt_body(&old_body);
    let old_hash = excerpt_body_hash(&old_verbatim);

    if let Some(t) = opts.title.map(str::trim).filter(|s| !s.is_empty()) {
        fm.title = t.to_string();
    }
    if let Some(p) = opts.pages {
        let t = p.trim();
        fm.pages = (!t.is_empty()).then(|| t.to_string());
    }
    if let Some(ps) = opts.page_start {
        fm.page_start = if ps == 0 { None } else { Some(ps) };
    }
    if let Some(l) = opts.locator {
        let t = l.trim();
        fm.locator = (!t.is_empty()).then(|| t.to_string());
    }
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

    let mut new_body = if let Some(b_raw) = opts.body {
        let b = b_raw.trim();
        if b.is_empty() {
            bail!("excerpt body cannot be empty");
        }
        if let Some(ctrl) = b
            .bytes()
            .find(|&c| c < 0x20 && !matches!(c, b'\n' | b'\r' | b'\t'))
        {
            bail!(
                "excerpt body contains ASCII control byte 0x{ctrl:02x}; pass `--stdin <<'EOF'` instead"
            );
        }
        if old_notes.trim().is_empty() {
            format!("\n{b}\n")
        } else {
            format!("\n{b}\n\n## Notes\n\n{}\n", old_notes.trim())
        }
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
    let new_hash = excerpt_body_hash(&new_verbatim);
    let body_changed = new_hash != old_hash;
    let mut auto_verified = false;
    if body_changed {
        if !fm.suspect && excerpt_matches_source_tex(root, source_id, &new_verbatim) {
            fm.status = ExcerptStatus::Verified;
            auto_verified = true;
            write_excerpt_verify_receipt(
                root,
                source_id,
                excerpt_slug,
                &new_verbatim,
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

/// Workspace reference graph impact for a source or single excerpt.
#[derive(Debug, Default, Clone, Serialize)]
pub struct LibraryRefImpact {
    pub citing_cards: Vec<String>,
    pub audited_by_cards: Vec<String>,
    pub context_excerpts: Vec<String>,
}

impl LibraryRefImpact {
    pub fn is_empty(&self) -> bool {
        self.citing_cards.is_empty()
            && self.audited_by_cards.is_empty()
            && self.context_excerpts.is_empty()
    }
}

fn ref_matches_target(raw_ref: &str, source_id: &str, excerpt_slug: Option<&str>) -> bool {
    let trimmed = raw_ref.trim();
    match excerpt_slug {
        Some(ex) => trimmed == format!("{source_id}#{ex}"),
        None => trimmed == source_id || trimmed.starts_with(&format!("{source_id}#")),
    }
}

/// Collect all cards and cross-excerpts referencing `source_id` (or `source_id#excerpt_slug`).
pub fn collect_source_ref_impact(
    root: &Path,
    source_id: &str,
    excerpt_slug: Option<&str>,
) -> LibraryRefImpact {
    let mut impact = LibraryRefImpact::default();
    if let Ok(ws) = Workspace::load(root) {
        for (t_slug, td) in &ws.threads {
            for (c_slug, card) in &td.claims {
                let cref = format!("{t_slug}/{c_slug}");
                if card
                    .frontmatter
                    .sources
                    .iter()
                    .any(|s| ref_matches_target(s, source_id, excerpt_slug))
                {
                    impact.citing_cards.push(cref.clone());
                }
                if card
                    .frontmatter
                    .audited_excerpt
                    .as_deref()
                    .is_some_and(|a| ref_matches_target(a, source_id, excerpt_slug))
                {
                    impact.audited_by_cards.push(cref);
                }
            }
        }
        for (sid, ex_map) in &ws.library.excerpts {
            for (ex, doc) in ex_map {
                if sid == source_id && excerpt_slug.is_some_and(|e| e == ex) {
                    continue;
                }
                let hits = doc.frontmatter.context.iter().any(|ctx| {
                    let resolved = if ctx.contains('#') {
                        ctx.clone()
                    } else {
                        format!("{sid}#{ctx}")
                    };
                    ref_matches_target(&resolved, source_id, excerpt_slug)
                });
                if hits {
                    impact.context_excerpts.push(format!("{sid}#{ex}"));
                }
            }
        }
    }
    impact
}

/// Rewrite all references from `old_id` -> `new_id` across cards, excerpt `context`, and receipts.
fn rewrite_source_references(root: &Path, old_id: &str, new_id: &str) -> Result<usize> {
    let mut touched = 0usize;
    let ws = Workspace::load(root)?;
    for td in ws.threads.values() {
        for (c_slug, card) in &td.claims {
            let mut fm = card.frontmatter.clone();
            let mut changed = false;
            for s in &mut fm.sources {
                if s == old_id {
                    *s = new_id.to_string();
                    changed = true;
                } else if let Some(rest) = s.strip_prefix(&format!("{old_id}#")) {
                    *s = format!("{new_id}#{rest}");
                    changed = true;
                }
            }
            if let Some(ref mut ae) = fm.audited_excerpt
                && let Some(rest) = ae.strip_prefix(&format!("{old_id}#"))
            {
                *ae = format!("{new_id}#{rest}");
                changed = true;
            }
            if changed {
                let updated = serialize_toml_frontmatter(&fm, &card.body)?;
                let card_path = td.dir.join("cards").join(format!("{c_slug}.md"));
                atomic_write_bytes(&card_path, updated.as_bytes())?;
                touched += 1;
            }
        }
    }
    for (sid, ex_map) in &ws.library.excerpts {
        for (ex, doc) in ex_map {
            let mut fm = doc.frontmatter.clone();
            let mut changed = false;
            for ctx in &mut fm.context {
                if let Some(rest) = ctx.strip_prefix(&format!("{old_id}#")) {
                    *ctx = format!("{new_id}#{rest}");
                    changed = true;
                }
            }
            if changed {
                let p = safe_join(
                    &root.join("library").join("excerpts"),
                    &format!("{sid}/{ex}.md"),
                )?;
                let updated = serialize_toml_frontmatter(&fm, &doc.body)?;
                atomic_write_bytes(&p, updated.as_bytes())?;
                touched += 1;
            }
        }
    }
    Ok(touched)
}

/// Remove a source (`<id>`) or single excerpt (`<id>#<slug>`), refusing live citers unless `force`.
pub fn remove_source_or_excerpt(
    root: &Path,
    target: &str,
    force: bool,
    dry_run: bool,
) -> Result<LibraryRefImpact> {
    let (source_id, excerpt_slug) = match target.split_once('#') {
        Some((s, e)) => (s.trim(), Some(e.trim())),
        None => (target.trim(), None),
    };
    if !is_valid_slug(source_id) {
        bail!("invalid source id `{source_id}`");
    }
    if let Some(ex) = excerpt_slug
        && !is_valid_slug(ex)
    {
        bail!("invalid excerpt slug `{ex}`");
    }

    let index = load_library_index_strict(root)?;
    let Some(src) = index.sources.get(source_id).cloned() else {
        bail!("unknown library source `{source_id}`");
    };
    let impact = collect_source_ref_impact(root, source_id, excerpt_slug);
    if !impact.is_empty() && !force {
        bail!(
            "refusing to remove `{target}`: referenced by {} card(s), {} audit card(s), {} excerpt(s) (pass `--force` to override)",
            impact.citing_cards.len(),
            impact.audited_by_cards.len(),
            impact.context_excerpts.len()
        );
    }
    if dry_run {
        return Ok(impact);
    }

    if let Some(ex) = excerpt_slug {
        let ex_path = safe_join(
            &root.join("library").join("excerpts"),
            &format!("{source_id}/{ex}.md"),
        )?;
        if !ex_path.is_file() {
            bail!("unknown excerpt `{source_id}#{ex}`");
        }
        fs::remove_file(&ex_path)?;
        let rec_path = root
            .join(".evidence")
            .join("_excerpts")
            .join(source_id)
            .join(format!("{ex}.json"));
        if rec_path.is_file() {
            let _ = fs::remove_file(&rec_path);
        }
        return Ok(impact);
    }

    // Remove entire source: index entry, excerpts dir, receipts dir, blobs, cache, transcript.
    mutate_library_index(root, |idx| {
        idx.sources.remove(source_id);
        Ok(())
    })?;
    let lib_dir = root.join("library");
    let ex_dir = lib_dir.join("excerpts").join(source_id);
    if ex_dir.is_dir() {
        let _ = fs::remove_dir_all(&ex_dir);
    }
    let rec_dir = root.join(".evidence").join("_excerpts").join(source_id);
    if rec_dir.is_dir() {
        let _ = fs::remove_dir_all(&rec_dir);
    }
    if let Some(ref blob_rel) = src.pdf_blob
        && let Ok(sub) = validate_library_subpath(blob_rel, "blobs")
        && let Ok(p) = safe_join_strict_child(&lib_dir.join("blobs"), &sub)
        && p.symlink_metadata().is_ok()
    {
        let _ = fs::remove_file(&p);
    }
    if let Some(ref tex_rel) = src.tex_dir
        && let Ok((root_name, sub)) = validate_library_tex_dir(tex_rel)
        && let Ok(p) = safe_join_strict_child(&lib_dir.join(root_name), &sub)
        && p.is_dir()
    {
        let _ = fs::remove_dir_all(&p);
    }
    if let Some(ref tc_rel) = src.text_cache
        && let Ok(sub) = validate_library_subpath(tc_rel, "cache")
        && let Ok(p) = safe_join_strict_child(&lib_dir.join("cache"), &sub)
        && p.is_file()
    {
        let _ = fs::remove_file(&p);
    }
    if let Some(ref tr_rel) = src.transcript
        && let Ok(sub) = validate_library_subpath(tr_rel, "transcripts")
        && let Ok(p) = safe_join_strict_child(&lib_dir.join("transcripts"), &sub)
        && p.is_file()
    {
        let _ = fs::remove_file(&p);
    }
    let pages_dir = lib_dir.join("cache").join("pages").join(source_id);
    if pages_dir.is_dir() {
        let _ = fs::remove_dir_all(&pages_dir);
    }
    Ok(impact)
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceRefactorSummary {
    pub from: String,
    pub to: String,
    pub moved_excerpts: usize,
    pub moved_receipts: usize,
    pub rewritten_files: usize,
    pub impact: LibraryRefImpact,
}

fn move_excerpts_and_receipts(root: &Path, src_id: &str, dst_id: &str) -> Result<(usize, usize)> {
    let lib_dir = root.join("library");
    let old_ex_dir = lib_dir.join("excerpts").join(src_id);
    let new_ex_dir = lib_dir.join("excerpts").join(dst_id);
    let mut moved_ex = 0usize;
    let mut moved_rec = 0usize;
    if old_ex_dir.is_dir() {
        fs::create_dir_all(&new_ex_dir)?;
        for entry in fs::read_dir(&old_ex_dir)?.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let name = entry.file_name();
            let dst_p = new_ex_dir.join(&name);
            if dst_p.exists() {
                bail!(
                    "excerpt collision moving `{src_id}` -> `{dst_id}`: {} already exists",
                    dst_p.display()
                );
            }
            fs::rename(&p, &dst_p)?;
            moved_ex += 1;
        }
        let _ = fs::remove_dir(&old_ex_dir);
    }
    let old_rec_dir = root.join(".evidence").join("_excerpts").join(src_id);
    let new_rec_dir = root.join(".evidence").join("_excerpts").join(dst_id);
    if old_rec_dir.is_dir() {
        fs::create_dir_all(&new_rec_dir)?;
        for entry in fs::read_dir(&old_rec_dir)?.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let raw = fs::read_to_string(&p)?;
            let mut rec: ExcerptVerifyReceipt = serde_json::from_str(&raw)?;
            rec.source_id = dst_id.to_string();
            let dst_p = new_rec_dir.join(entry.file_name());
            atomic_write_bytes(&dst_p, serde_json::to_string_pretty(&rec)?.as_bytes())?;
            fs::remove_file(&p)?;
            moved_rec += 1;
        }
        let _ = fs::remove_dir(&old_rec_dir);
    }
    Ok((moved_ex, moved_rec))
}

/// Rename a source slug (`old_id` -> `new_id`), moving excerpts, receipts, blobs, and rewiring citations.
pub fn rename_source(
    root: &Path,
    old_id: &str,
    new_id: &str,
    dry_run: bool,
) -> Result<SourceRefactorSummary> {
    if !is_valid_slug(old_id) || !is_valid_slug(new_id) {
        bail!("invalid source slug (`{old_id}` -> `{new_id}`)");
    }
    if old_id == new_id {
        bail!("new source id must differ from `{old_id}`");
    }
    let index = load_library_index_strict(root)?;
    let Some(mut src) = index.sources.get(old_id).cloned() else {
        bail!("unknown library source `{old_id}`");
    };
    if index.sources.contains_key(new_id) {
        bail!("target source `{new_id}` already exists (use `autocrank source merge` instead)");
    }
    let impact = collect_source_ref_impact(root, old_id, None);
    if dry_run {
        let ex_count = load_library(root)
            .excerpts
            .get(old_id)
            .map_or(0, BTreeMap::len);
        return Ok(SourceRefactorSummary {
            from: old_id.to_string(),
            to: new_id.to_string(),
            moved_excerpts: ex_count,
            moved_receipts: 0,
            rewritten_files: impact.citing_cards.len() + impact.context_excerpts.len(),
            impact,
        });
    }

    let lib_dir = root.join("library");
    if src.pdf_blob.as_deref() == Some(&format!("blobs/{old_id}.pdf")) {
        let old_p = lib_dir.join("blobs").join(format!("{old_id}.pdf"));
        let new_p = lib_dir.join("blobs").join(format!("{new_id}.pdf"));
        if old_p.symlink_metadata().is_ok() && !new_p.exists() {
            fs::rename(&old_p, &new_p)?;
        }
        src.pdf_blob = Some(format!("blobs/{new_id}.pdf"));
    }
    if src.transcript.as_deref() == Some(&format!("transcripts/{old_id}.md")) {
        let old_p = lib_dir.join("transcripts").join(format!("{old_id}.md"));
        let new_p = lib_dir.join("transcripts").join(format!("{new_id}.md"));
        if old_p.is_file() && !new_p.exists() {
            fs::rename(&old_p, &new_p)?;
        }
        src.transcript = Some(format!("transcripts/{new_id}.md"));
    }

    let (moved_excerpts, moved_receipts) = move_excerpts_and_receipts(root, old_id, new_id)?;
    mutate_library_index(root, |idx| {
        idx.sources.remove(old_id);
        idx.sources.insert(new_id.to_string(), src);
        Ok(())
    })?;
    let rewritten_files = rewrite_source_references(root, old_id, new_id)?;
    Ok(SourceRefactorSummary {
        from: old_id.to_string(),
        to: new_id.to_string(),
        moved_excerpts,
        moved_receipts,
        rewritten_files,
        impact,
    })
}

/// Merge duplicate source `src_id` into existing `dst_id`, moving excerpts/receipts and rewiring citations.
pub fn merge_sources(
    root: &Path,
    src_id: &str,
    dst_id: &str,
    dry_run: bool,
) -> Result<SourceRefactorSummary> {
    if !is_valid_slug(src_id) || !is_valid_slug(dst_id) {
        bail!("invalid source slug (`{src_id}`, `{dst_id}`)");
    }
    if src_id == dst_id {
        bail!("cannot merge source `{src_id}` into itself");
    }
    let index = load_library_index_strict(root)?;
    let Some(src_entry) = index.sources.get(src_id).cloned() else {
        bail!("unknown source `{src_id}`");
    };
    if !index.sources.contains_key(dst_id) {
        bail!("unknown destination source `{dst_id}`");
    }
    let impact = collect_source_ref_impact(root, src_id, None);
    let lib = load_library(root);
    let ex_count = lib.excerpts.get(src_id).map_or(0, BTreeMap::len);
    // Check for excerpt slug collisions before mutating anything.
    if let (Some(src_ex), Some(dst_ex)) = (lib.excerpts.get(src_id), lib.excerpts.get(dst_id)) {
        for slug in src_ex.keys() {
            if dst_ex.contains_key(slug) {
                bail!("cannot merge `{src_id}` into `{dst_id}`: both define excerpt `{slug}`");
            }
        }
    }
    if dry_run {
        return Ok(SourceRefactorSummary {
            from: src_id.to_string(),
            to: dst_id.to_string(),
            moved_excerpts: ex_count,
            moved_receipts: 0,
            rewritten_files: impact.citing_cards.len() + impact.context_excerpts.len(),
            impact,
        });
    }

    let (moved_excerpts, moved_receipts) = move_excerpts_and_receipts(root, src_id, dst_id)?;
    mutate_library_index(root, |idx| {
        if let Some(dst) = idx.sources.get_mut(dst_id) {
            if dst.doi.is_none() {
                dst.doi = src_entry.doi.clone();
            }
            if dst.arxiv_id.is_none() {
                dst.arxiv_id = src_entry.arxiv_id.clone();
            }
            if dst.url.is_none() {
                dst.url = src_entry.url.clone();
            }
            if dst.bibtex.is_none() {
                dst.bibtex = src_entry.bibtex.clone();
            }
        }
        idx.sources.remove(src_id);
        Ok(())
    })?;
    let rewritten_files = rewrite_source_references(root, src_id, dst_id)?;
    Ok(SourceRefactorSummary {
        from: src_id.to_string(),
        to: dst_id.to_string(),
        moved_excerpts,
        moved_receipts,
        rewritten_files,
        impact,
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
    let slice_bytes = fs::read(src_path)?;
    let slice_text = String::from_utf8(slice_bytes)
        .with_context(|| format!("transcript `{}` must be valid UTF-8", src_path.display()))?
        .replace("\r\n", "\n");

    let lib_dir = root.join("library");
    let tr_dir = lib_dir.join("transcripts");
    fs::create_dir_all(&tr_dir)?;
    let tr_rel = format!("transcripts/{source_id}.md");
    let dest = safe_join_strict_child(&tr_dir, &format!("{source_id}.md"))?;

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
    mutate_library_index(root, |idx| {
        let Some(saved) = idx.sources.get_mut(source_id) else {
            bail!("unknown library source `{source_id}`");
        };
        saved.transcript = Some(tr_rel.clone());
        saved.scan_flags = scan_source_artifacts_sync_preserving_pdf(root, source_id, saved);
        Ok(())
    })?;
    Ok(dest)
}

/// Format a clean, macro-expanded BibTeX entry for a library source (for `source list --format bibtex`).
pub fn format_source_bibtex(slug: &str, src: &LibrarySource) -> String {
    if let Some(ref raw) = src.bibtex
        && let Ok(entries) = crate::bibtex::parse_bibtex(raw)
        && let Some(entry) = entries.first()
    {
        let mut out = format!("@{}{{{},\n", entry.entry_type, entry.cite_key);
        for (k, v) in &entry.fields {
            out.push_str(&format!("  {k} = {{{v}}},\n"));
        }
        out.push_str("}\n");
        return out;
    }
    let entry_type = match src.kind {
        Some(SourceKind::Book) => "book",
        Some(SourceKind::Paper) => "article",
        _ => "misc",
    };
    let mut out = format!("@{entry_type}{{{slug},\n");
    out.push_str(&format!("  title = {{{}}},\n", src.citation));
    if let Some(ref doi) = src.doi {
        out.push_str(&format!("  doi = {{{doi}}},\n"));
    }
    if let Some(ref aid) = src.arxiv_id {
        out.push_str(&format!(
            "  eprint = {{{aid}}},\n  archivePrefix = {{arXiv}},\n"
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
    let lib_dir = root.join("library");
    let raw = src
        .transcript
        .as_deref()
        .and_then(|rel| validate_library_subpath(rel, "transcripts").ok())
        .and_then(|sub| safe_join_strict_child(&lib_dir.join("transcripts"), &sub).ok())
        .and_then(|p| fs::read_to_string(p).ok());
    let Some(text) = raw else {
        return Vec::new();
    };
    parse_transcript_page_coverage(&text)
}

/// Check if a source's local PDF blob is currently present on disk.
pub fn source_has_local_blob(root: &Path, slug: &str, src: &LibrarySource) -> bool {
    resolve_local_pdf_blob(root, slug, src).is_ok()
}
