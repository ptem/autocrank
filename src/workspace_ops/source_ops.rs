use crate::fsutil::{
    is_valid_slug, safe_join_anchored, safe_join_strict_child_anchored, serialize_toml_frontmatter,
    verify_anchored_dir_chain,
};
use crate::library::{
    load_library, load_library_index_strict, mutate_library_index, validate_library_subpath,
    validate_library_tex_dir,
};
use crate::model::{ExcerptVerifyReceipt, LibrarySource, SourceProvenance};
use crate::workspace::Workspace;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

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

/// Collect all cards and cross-excerpts referencing `source_id` (or `source_id#excerpt_slug`)
/// from an already-loaded workspace. When `excerpt_slug` is `None`, excerpts belonging to
/// `source_id` itself are ignored so intra-source prerequisites do not block removing the source.
pub fn collect_source_ref_impact_in_workspace(
    ws: &Workspace,
    source_id: &str,
    excerpt_slug: Option<&str>,
) -> LibraryRefImpact {
    let mut impact = LibraryRefImpact::default();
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
            if sid == source_id && (excerpt_slug.is_none() || excerpt_slug == Some(ex.as_str())) {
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
    impact
}

/// Fallible reference impact lookup that fails closed when workspace configuration cannot be loaded.
pub fn try_collect_source_ref_impact(
    root: &Path,
    source_id: &str,
    excerpt_slug: Option<&str>,
) -> Result<LibraryRefImpact> {
    let ws = Workspace::load(root)?;
    Ok(collect_source_ref_impact_in_workspace(
        &ws,
        source_id,
        excerpt_slug,
    ))
}

/// Collect all cards and cross-excerpts referencing `source_id` (or `source_id#excerpt_slug`).
pub fn collect_source_ref_impact(
    root: &Path,
    source_id: &str,
    excerpt_slug: Option<&str>,
) -> LibraryRefImpact {
    try_collect_source_ref_impact(root, source_id, excerpt_slug).unwrap_or_default()
}

/// Rewrite all references from `old_id` -> `new_id` across cards, excerpt `context`, and receipts.
fn rewrite_source_references_in_tx(
    root: &Path,
    old_id: &str,
    new_id: &str,
    tx: &mut crate::fsutil::FsTransaction,
) -> Result<usize> {
    let mut touched = 0usize;
    let ws = Workspace::load(root)?;
    for td in ws.threads.values() {
        for (c_slug, card) in &td.claims {
            let mut fm = card.frontmatter.clone();
            let mut changed = false;
            let mut seen_src = BTreeSet::new();
            let mut deduped = Vec::with_capacity(fm.sources.len());
            for mut s in std::mem::take(&mut fm.sources) {
                if s == old_id {
                    s = new_id.to_string();
                    changed = true;
                } else if let Some(rest) = s.strip_prefix(&format!("{old_id}#")) {
                    s = format!("{new_id}#{rest}");
                    changed = true;
                }
                if seen_src.insert(s.clone()) {
                    deduped.push(s);
                } else {
                    changed = true;
                }
            }
            fm.sources = deduped;
            if let Some(ref mut ae) = fm.audited_excerpt
                && let Some(rest) = ae.strip_prefix(&format!("{old_id}#"))
            {
                *ae = format!("{new_id}#{rest}");
                changed = true;
            }
            if changed {
                let updated = serialize_toml_frontmatter(&fm, &card.body)?;
                let card_path = td.dir.join("cards").join(format!("{c_slug}.md"));
                tx.overwrite(&card_path, updated.as_bytes())?;
                touched += 1;
            }
        }
    }
    for (sid, ex_map) in &ws.library.excerpts {
        for (ex, doc) in ex_map {
            let mut fm = doc.frontmatter.clone();
            let mut changed = false;
            let mut seen_ctx = BTreeSet::new();
            let mut deduped = Vec::with_capacity(fm.context.len());
            for mut ctx in std::mem::take(&mut fm.context) {
                if let Some(rest) = ctx.strip_prefix(&format!("{old_id}#")) {
                    ctx = format!("{new_id}#{rest}");
                    changed = true;
                }
                if seen_ctx.insert(ctx.clone()) {
                    deduped.push(ctx);
                } else {
                    changed = true;
                }
            }
            fm.context = deduped;
            if changed {
                let p = safe_join_anchored(root, "library/excerpts", &format!("{sid}/{ex}.md"))?;
                let updated = serialize_toml_frontmatter(&fm, &doc.body)?;
                tx.overwrite(&p, updated.as_bytes())?;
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

    let _locks = if !dry_run {
        Some(crate::fsutil::acquire_domain_locks(
            root,
            &[
                crate::fsutil::LockDomain::Cards,
                crate::fsutil::LockDomain::Evidence,
                crate::fsutil::LockDomain::LibraryIndex,
            ],
        )?)
    } else {
        None
    };
    let index = load_library_index_strict(root)?;
    let Some(src) = index.sources.get(source_id).cloned() else {
        bail!("unknown library source `{source_id}`");
    };
    let impact = try_collect_source_ref_impact(root, source_id, excerpt_slug)?;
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
        let ex_path =
            safe_join_anchored(root, "library/excerpts", &format!("{source_id}/{ex}.md"))?;
        if !ex_path.is_file() {
            bail!("unknown excerpt `{source_id}#{ex}`");
        }
        fs::remove_file(&ex_path)?;
        if let Ok(rec_path) = safe_join_anchored(
            root,
            ".evidence/_excerpts",
            &format!("{source_id}/{ex}.json"),
        ) && fs::symlink_metadata(&rec_path)
            .is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
        {
            let _ = fs::remove_file(&rec_path);
        }
        return Ok(impact);
    }

    // Remove entire source: index entry, excerpts dir, receipts dir, blobs, cache, transcript.
    mutate_library_index(root, |idx| {
        idx.sources.remove(source_id);
        Ok(())
    })?;
    if let Ok(ex_dir) = safe_join_strict_child_anchored(root, "library/excerpts", source_id)
        && fs::symlink_metadata(&ex_dir).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
    {
        let _ = fs::remove_dir_all(&ex_dir);
    }
    if let Ok(rec_dir) = safe_join_strict_child_anchored(root, ".evidence/_excerpts", source_id)
        && fs::symlink_metadata(&rec_dir).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
    {
        let _ = fs::remove_dir_all(&rec_dir);
    }
    cleanup_redundant_source_files(root, source_id, &src, None);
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

fn move_excerpts_and_receipts_in_tx(
    root: &Path,
    src_id: &str,
    dst_id: &str,
    tx: &mut crate::fsutil::FsTransaction,
) -> Result<(usize, usize)> {
    let old_ex_dir = safe_join_strict_child_anchored(root, "library/excerpts", src_id)?;
    let new_ex_dir = safe_join_strict_child_anchored(root, "library/excerpts", dst_id)?;
    let old_rec_dir = safe_join_strict_child_anchored(root, ".evidence/_excerpts", src_id)?;
    let new_rec_dir = safe_join_strict_child_anchored(root, ".evidence/_excerpts", dst_id)?;

    // Upfront validation: verify zero excerpt/receipt collisions AND parse every existing
    // verification receipt strictly BEFORE moving any file on disk.
    let mut planned_ex_moves: Vec<(PathBuf, PathBuf)> = Vec::new();
    if fs::symlink_metadata(&old_ex_dir).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
        for entry in fs::read_dir(&old_ex_dir)?.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("md") {
                continue;
            }
            let dst_p = new_ex_dir.join(entry.file_name());
            if fs::symlink_metadata(&dst_p).is_ok() {
                bail!(
                    "excerpt collision moving `{src_id}` -> `{dst_id}`: {} already exists",
                    dst_p.display()
                );
            }
            planned_ex_moves.push((p, dst_p));
        }
    }

    let mut planned_rec_rewrites: Vec<(PathBuf, PathBuf, Vec<u8>)> = Vec::new();
    if fs::symlink_metadata(&old_rec_dir).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
        for entry in fs::read_dir(&old_rec_dir)?.filter_map(|e| e.ok()) {
            let p = entry.path();
            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let raw = fs::read_to_string(&p)
                .with_context(|| format!("read excerpt receipt {}", p.display()))?;
            let mut rec: ExcerptVerifyReceipt = serde_json::from_str(&raw)
                .with_context(|| format!("parse excerpt receipt {}", p.display()))?;
            rec.source_id = dst_id.to_string();
            let dst_p = new_rec_dir.join(entry.file_name());
            if fs::symlink_metadata(&dst_p).is_ok() {
                bail!(
                    "excerpt receipt collision moving `{src_id}` -> `{dst_id}`: {} already exists",
                    dst_p.display()
                );
            }
            let body = serde_json::to_string_pretty(&rec)?.into_bytes();
            planned_rec_rewrites.push((p, dst_p, body));
        }
    }

    let moved_ex = planned_ex_moves.len();
    for (src_p, dst_p) in planned_ex_moves {
        tx.rename(&src_p, &dst_p)?;
    }
    if old_ex_dir.is_dir() {
        tx.defer_remove_empty_dir(old_ex_dir);
    }

    let moved_rec = planned_rec_rewrites.len();
    for (src_p, dst_p, body) in planned_rec_rewrites {
        tx.write_new(&dst_p, &body)?;
        tx.remove_file(&src_p)?;
    }
    if old_rec_dir.is_dir() {
        tx.defer_remove_empty_dir(old_rec_dir);
    }
    Ok((moved_ex, moved_rec))
}

fn relocate_source_artifact_files_in_tx(
    root: &Path,
    src: &mut LibrarySource,
    old_id: &str,
    new_id: &str,
    tx: &mut crate::fsutil::FsTransaction,
) -> Result<()> {
    if src.pdf_blob.as_deref() == Some(&format!("blobs/{old_id}.pdf")) {
        let blobs_dir = verify_anchored_dir_chain(root, "library/blobs")?;
        let old_p = blobs_dir.join(format!("{old_id}.pdf"));
        let new_p = blobs_dir.join(format!("{new_id}.pdf"));
        if old_p.symlink_metadata().is_ok() {
            if new_p.symlink_metadata().is_ok() {
                bail!(
                    "artifact collision relocating `{old_id}` -> `{new_id}`: `library/blobs/{new_id}.pdf` already exists on disk"
                );
            }
            tx.rename(&old_p, &new_p)?;
        }
        src.pdf_blob = Some(format!("blobs/{new_id}.pdf"));
    }
    if let Some(ref tex_rel) = src.tex_dir
        && (tex_rel == &format!("blobs/{old_id}-src") || tex_rel == &format!("tex/{old_id}"))
        && let Ok((base_dir, sub)) = validate_library_tex_dir(tex_rel)
    {
        let old_p = safe_join_strict_child_anchored(root, &format!("library/{base_dir}"), &sub)?;
        let new_sub = if base_dir == "blobs" {
            format!("{new_id}-src")
        } else {
            new_id.to_string()
        };
        let new_p =
            safe_join_strict_child_anchored(root, &format!("library/{base_dir}"), &new_sub)?;
        if fs::symlink_metadata(&old_p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
            if new_p.symlink_metadata().is_ok() {
                bail!(
                    "artifact collision relocating `{old_id}` -> `{new_id}`: `library/{base_dir}/{new_sub}` already exists on disk"
                );
            }
            tx.rename(&old_p, &new_p)?;
        }
        src.tex_dir = Some(format!("{base_dir}/{new_sub}"));
    }
    if src.text_cache.as_deref() == Some(&format!("cache/{old_id}.pages.txt")) {
        let old_p =
            safe_join_strict_child_anchored(root, "library/cache", &format!("{old_id}.pages.txt"))?;
        let new_p =
            safe_join_strict_child_anchored(root, "library/cache", &format!("{new_id}.pages.txt"))?;
        if fs::symlink_metadata(&old_p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file()) {
            if new_p.symlink_metadata().is_ok() {
                bail!(
                    "artifact collision relocating `{old_id}` -> `{new_id}`: `library/cache/{new_id}.pages.txt` already exists on disk"
                );
            }
            tx.rename(&old_p, &new_p)?;
        }
        src.text_cache = Some(format!("cache/{new_id}.pages.txt"));
    } else if src.text_cache.is_none()
        && let Ok(old_p) =
            safe_join_strict_child_anchored(root, "library/cache", &format!("{old_id}.pages.txt"))
        && let Ok(new_p) =
            safe_join_strict_child_anchored(root, "library/cache", &format!("{new_id}.pages.txt"))
        && fs::symlink_metadata(&old_p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
        && new_p.symlink_metadata().is_err()
    {
        tx.rename(&old_p, &new_p)?;
    }
    if src.transcript.as_deref() == Some(&format!("transcripts/{old_id}.md")) {
        let old_p =
            safe_join_strict_child_anchored(root, "library/transcripts", &format!("{old_id}.md"))?;
        let new_p =
            safe_join_strict_child_anchored(root, "library/transcripts", &format!("{new_id}.md"))?;
        if fs::symlink_metadata(&old_p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file()) {
            if new_p.symlink_metadata().is_ok() {
                bail!(
                    "artifact collision relocating `{old_id}` -> `{new_id}`: `library/transcripts/{new_id}.md` already exists on disk"
                );
            }
            tx.rename(&old_p, &new_p)?;
        }
        src.transcript = Some(format!("transcripts/{new_id}.md"));
    }
    if let Ok(old_pages) = safe_join_strict_child_anchored(root, "library/cache/pages", old_id)
        && let Ok(new_pages) = safe_join_strict_child_anchored(root, "library/cache/pages", new_id)
        && fs::symlink_metadata(&old_pages).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
        && new_pages.symlink_metadata().is_err()
    {
        tx.rename(&old_pages, &new_pages)?;
    }
    Ok(())
}

fn cleanup_redundant_source_files(
    root: &Path,
    src_id: &str,
    src: &LibrarySource,
    keep_dst: Option<&LibrarySource>,
) {
    if let Some(ref rel) = src.pdf_blob
        && keep_dst.and_then(|d| d.pdf_blob.as_deref()) != Some(rel.as_str())
        && let Ok(sub) = validate_library_subpath(rel, "blobs")
        && let Ok(blobs_base) = verify_anchored_dir_chain(root, "library/blobs")
    {
        // Leaf blob may be a `--symlink` external PDF; unlink only the confined entry.
        let candidate = blobs_base.join(&sub);
        if candidate.parent().is_some_and(|p| p == blobs_base)
            && candidate.symlink_metadata().is_ok()
        {
            let _ = fs::remove_file(&candidate);
        } else if let Ok(p) = safe_join_strict_child_anchored(root, "library/blobs", &sub)
            && p.symlink_metadata().is_ok()
        {
            let _ = fs::remove_file(&p);
        }
    }
    if let Some(ref tex_rel) = src.tex_dir
        && keep_dst.and_then(|d| d.tex_dir.as_deref()) != Some(tex_rel.as_str())
        && let Ok((base_dir, sub)) = validate_library_tex_dir(tex_rel)
        && let Ok(p) = safe_join_strict_child_anchored(root, &format!("library/{base_dir}"), &sub)
        && fs::symlink_metadata(&p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
    {
        let _ = fs::remove_dir_all(&p);
    }
    if let Some(ref tc_rel) = src.text_cache
        && keep_dst.and_then(|d| d.text_cache.as_deref()) != Some(tc_rel.as_str())
        && let Ok(sub) = validate_library_subpath(tc_rel, "cache")
        && let Ok(p) = safe_join_strict_child_anchored(root, "library/cache", &sub)
        && fs::symlink_metadata(&p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
    {
        let _ = fs::remove_file(&p);
    }
    let default_tc = format!("cache/{src_id}.pages.txt");
    if keep_dst.and_then(|d| d.text_cache.as_deref()) != Some(default_tc.as_str())
        && let Ok(p) =
            safe_join_strict_child_anchored(root, "library/cache", &format!("{src_id}.pages.txt"))
        && fs::symlink_metadata(&p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
    {
        let _ = fs::remove_file(&p);
    }
    if let Some(ref tr_rel) = src.transcript
        && keep_dst.and_then(|d| d.transcript.as_deref()) != Some(tr_rel.as_str())
        && let Ok(sub) = validate_library_subpath(tr_rel, "transcripts")
        && let Ok(p) = safe_join_strict_child_anchored(root, "library/transcripts", &sub)
        && fs::symlink_metadata(&p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
    {
        let _ = fs::remove_file(&p);
    }
    if let Ok(pages_dir) = safe_join_strict_child_anchored(root, "library/cache/pages", src_id)
        && fs::symlink_metadata(&pages_dir).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
    {
        let _ = fs::remove_dir_all(&pages_dir);
    }
}

fn read_source_transcript_bytes(root: &Path, src: &LibrarySource) -> Option<Vec<u8>> {
    let rel = src.transcript.as_deref()?;
    let sub = validate_library_subpath(rel, "transcripts").ok()?;
    let p = safe_join_strict_child_anchored(root, "library/transcripts", &sub).ok()?;
    if fs::symlink_metadata(&p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file()) {
        fs::read(&p).ok()
    } else {
        None
    }
}

fn merge_source_provenance(dst: SourceProvenance, src: SourceProvenance) -> SourceProvenance {
    if dst == SourceProvenance::UnrefereedPreprint || src == SourceProvenance::UnrefereedPreprint {
        return SourceProvenance::UnrefereedPreprint;
    }
    let rank = |p: SourceProvenance| -> u8 {
        match p {
            SourceProvenance::OpenedTex => 4,
            SourceProvenance::LocalPdf => 3,
            SourceProvenance::ScannedPdf => 2,
            SourceProvenance::ExternalRef => 1,
            SourceProvenance::AbstractOnly | SourceProvenance::RecalledUnverified => 0,
            SourceProvenance::UnrefereedPreprint => 5,
        }
    };
    if rank(src) > rank(dst) { src } else { dst }
}

fn merge_optional_text_dedup(dst: &mut Option<String>, src: Option<&str>) {
    let Some(s) = src.map(str::trim).filter(|s| !s.is_empty()) else {
        return;
    };
    match dst.as_deref().map(str::trim).filter(|d| !d.is_empty()) {
        None => *dst = Some(s.to_string()),
        Some(d) if d == s || d.contains(s) => {}
        Some(d) => *dst = Some(format!("{d}\n\n{s}")),
    }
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
    let _locks = (!dry_run)
        .then(|| {
            crate::fsutil::acquire_domain_locks(
                root,
                &[
                    crate::fsutil::LockDomain::Cards,
                    crate::fsutil::LockDomain::Evidence,
                    crate::fsutil::LockDomain::LibraryIndex,
                ],
            )
        })
        .transpose()?;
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

    let mut tx = crate::fsutil::FsTransaction::new(root);
    let (moved_excerpts, moved_receipts) =
        move_excerpts_and_receipts_in_tx(root, old_id, new_id, &mut tx)?;
    relocate_source_artifact_files_in_tx(root, &mut src, old_id, new_id, &mut tx)?;

    let mut idx_next = load_library_index_strict(root)?;
    idx_next.sources.remove(old_id);
    idx_next.sources.insert(new_id.to_string(), src);
    let lib_dir = verify_anchored_dir_chain(root, "library")?;
    let idx_path = lib_dir.join("index.toml");
    let idx_body = format!(
        "# Workspace literature library index (managed by `autocrank source`).\n\n{}",
        toml::to_string_pretty(&idx_next)?
    );
    tx.overwrite(&idx_path, idx_body.as_bytes())?;

    let rewritten_files = rewrite_source_references_in_tx(root, old_id, new_id, &mut tx)?;
    tx.commit();
    Ok(SourceRefactorSummary {
        from: old_id.to_string(),
        to: new_id.to_string(),
        moved_excerpts,
        moved_receipts,
        rewritten_files,
        impact,
    })
}

fn validate_merge_sources_conflicts(
    root: &Path,
    src_id: &str,
    dst_id: &str,
    src_entry: &LibrarySource,
    dst_entry: &LibrarySource,
    lib: &crate::library::LibraryData,
) -> Result<()> {
    if let (Some(src_ex), Some(dst_ex)) = (lib.excerpts.get(src_id), lib.excerpts.get(dst_id)) {
        for slug in src_ex.keys() {
            if dst_ex.contains_key(slug) {
                bail!("cannot merge `{src_id}` into `{dst_id}`: both define excerpt `{slug}`");
            }
        }
    }
    for (axis, sval) in &src_entry.defaults {
        if let Some(dval) = dst_entry.defaults.get(axis)
            && dval != sval
        {
            bail!(
                "cannot merge `{src_id}` into `{dst_id}`: conflicting `[defaults]` for `{axis}` (`{sval}` vs `{dval}`)"
            );
        }
    }
    if let (Some(s_sha), Some(d_sha)) = (
        src_entry
            .sha256
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
        dst_entry
            .sha256
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty()),
    ) && s_sha != d_sha
    {
        bail!(
            "cannot merge `{src_id}` into `{dst_id}`: conflicting PDF SHA-256 hashes ({} vs {})",
            &s_sha[..12.min(s_sha.len())],
            &d_sha[..12.min(d_sha.len())]
        );
    }
    if src_entry.transcript.is_some() && dst_entry.transcript.is_some() {
        let s_bytes = read_source_transcript_bytes(root, src_entry);
        let d_bytes = read_source_transcript_bytes(root, dst_entry);
        if s_bytes.is_some() && d_bytes.is_some() && s_bytes != d_bytes {
            bail!(
                "cannot merge `{src_id}` into `{dst_id}`: both sources have different attached transcripts"
            );
        }
    }
    Ok(())
}

fn apply_merged_source_fields(
    dst: &mut LibrarySource,
    src_entry: &LibrarySource,
    inherited: &LibrarySource,
) {
    if dst.kind.is_none() {
        dst.kind = src_entry.kind;
    }
    if dst.doi.is_none() {
        dst.doi = src_entry.doi.clone();
    }
    if dst.arxiv_id.is_none() {
        dst.arxiv_id = src_entry.arxiv_id.clone();
    }
    if dst.url.is_none() {
        dst.url = src_entry.url.clone();
    }
    if dst.pdf_url.is_none() {
        dst.pdf_url = src_entry.pdf_url.clone();
    }
    if dst.identifier.is_none() {
        dst.identifier = src_entry.identifier.clone();
    }
    if dst.bibtex.is_none() {
        dst.bibtex = src_entry.bibtex.clone();
    }
    if dst.sha256.is_none() {
        dst.sha256 = src_entry.sha256.clone();
    }
    if dst.pdf_blob.is_none() {
        dst.pdf_blob = inherited.pdf_blob.clone();
        if inherited.text_index_pending {
            dst.text_index_pending = true;
        }
        if inherited.skip_text_index {
            dst.skip_text_index = true;
        }
    }
    if dst.tex_dir.is_none() {
        dst.tex_dir = inherited.tex_dir.clone();
    }
    if dst.text_cache.is_none() {
        dst.text_cache = inherited.text_cache.clone();
    }
    if inherited.transcript.is_some() {
        dst.transcript = inherited.transcript.clone();
    }
    dst.provenance = merge_source_provenance(dst.provenance, src_entry.provenance);
    if dst.provenance == SourceProvenance::ScannedPdf && !dst.text_index_pending {
        dst.skip_text_index = false;
    }
    for flag in &src_entry.scan_flags {
        if !dst.scan_flags.contains(flag) {
            dst.scan_flags.push(flag.clone());
        }
    }
    for (axis, val) in &src_entry.defaults {
        dst.defaults
            .entry(axis.clone())
            .or_insert_with(|| val.clone());
    }
    merge_optional_text_dedup(
        &mut dst.standing_assumptions,
        src_entry.standing_assumptions.as_deref(),
    );
    let s_note = src_entry.ref_note.trim();
    if !s_note.is_empty() {
        let d_note = dst.ref_note.trim();
        if d_note.is_empty() {
            dst.ref_note = s_note.to_string();
        } else if d_note != s_note && !d_note.contains(s_note) {
            dst.ref_note = format!("{d_note}\n\n{s_note}");
        }
    }
}

/// Merge duplicate source `src_id` into existing `dst_id`, moving excerpts/receipts, preserving
/// artifacts/metadata, and rewiring citations. Fails closed before any filesystem mutation when
/// `src_id` and `dst_id` hold conflicting excerpts, `[defaults]`, PDFs, or transcripts.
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
    let _locks = (!dry_run)
        .then(|| {
            crate::fsutil::acquire_domain_locks(
                root,
                &[
                    crate::fsutil::LockDomain::Cards,
                    crate::fsutil::LockDomain::Evidence,
                    crate::fsutil::LockDomain::LibraryIndex,
                ],
            )
        })
        .transpose()?;
    let index = load_library_index_strict(root)?;
    let Some(src_entry) = index.sources.get(src_id).cloned() else {
        bail!("unknown source `{src_id}`");
    };
    let Some(dst_entry) = index.sources.get(dst_id).cloned() else {
        bail!("unknown destination source `{dst_id}`");
    };
    let impact = collect_source_ref_impact(root, src_id, None);
    let lib = load_library(root);
    let ex_count = lib.excerpts.get(src_id).map_or(0, BTreeMap::len);
    validate_merge_sources_conflicts(root, src_id, dst_id, &src_entry, &dst_entry, &lib)?;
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

    // Inherit missing local artifacts from `src_entry` onto `dst_entry`, relocating to `{dst_id}` paths,
    // and remove any redundant `{src_id}` files that `dst_entry` does not reference.
    let dst_missing_transcript =
        dst_entry.transcript.is_none() || read_source_transcript_bytes(root, &dst_entry).is_none();
    let mut inherited = LibrarySource {
        citation: String::new(),
        provenance: src_entry.provenance,
        kind: None,
        arxiv_id: None,
        doi: None,
        url: None,
        pdf_url: None,
        identifier: None,
        bibtex: None,
        ref_note: String::new(),
        pdf_blob: dst_entry
            .pdf_blob
            .is_none()
            .then(|| src_entry.pdf_blob.clone())
            .flatten(),
        tex_dir: dst_entry
            .tex_dir
            .is_none()
            .then(|| src_entry.tex_dir.clone())
            .flatten(),
        text_cache: dst_entry
            .text_cache
            .is_none()
            .then(|| src_entry.text_cache.clone())
            .flatten(),
        text_index_pending: dst_entry.pdf_blob.is_none() && src_entry.text_index_pending,
        skip_text_index: dst_entry.pdf_blob.is_none() && src_entry.skips_text_index(),
        transcript: dst_missing_transcript
            .then(|| src_entry.transcript.clone())
            .flatten(),
        sha256: None,
        scan_flags: Vec::new(),
        standing_assumptions: None,
        defaults: BTreeMap::new(),
    };
    let mut tx = crate::fsutil::FsTransaction::new(root);
    let (moved_excerpts, moved_receipts) =
        move_excerpts_and_receipts_in_tx(root, src_id, dst_id, &mut tx)?;
    relocate_source_artifact_files_in_tx(root, &mut inherited, src_id, dst_id, &mut tx)?;

    let mut idx_next = load_library_index_strict(root)?;
    let dst = idx_next
        .sources
        .get_mut(dst_id)
        .ok_or_else(|| anyhow::anyhow!("destination source `{dst_id}` disappeared during merge"))?;
    apply_merged_source_fields(dst, &src_entry, &inherited);
    let final_dst = dst.clone();
    if idx_next.sources.remove(src_id).is_none() {
        bail!("source `{src_id}` disappeared during merge");
    }
    let lib_dir = verify_anchored_dir_chain(root, "library")?;
    let idx_path = lib_dir.join("index.toml");
    let idx_body = format!(
        "# Workspace literature library index (managed by `autocrank source`).\n\n{}",
        toml::to_string_pretty(&idx_next)?
    );
    tx.overwrite(&idx_path, idx_body.as_bytes())?;
    let rewritten_files = rewrite_source_references_in_tx(root, src_id, dst_id, &mut tx)?;
    tx.commit();
    cleanup_redundant_source_files(root, src_id, &src_entry, Some(&final_dst));
    Ok(SourceRefactorSummary {
        from: src_id.to_string(),
        to: dst_id.to_string(),
        moved_excerpts,
        moved_receipts,
        rewritten_files,
        impact,
    })
}
