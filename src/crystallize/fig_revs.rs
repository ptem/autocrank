use super::ensure_lab_dir_untracked;
use crate::merkle::sha256_bytes;
use crate::workspace::{atomic_write_bytes, is_valid_slug};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

const MAX_FIG_REVS_PER_FILE: usize = 20;
const MAX_FIG_REVS_TOTAL_BYTES: u64 = 50 * 1024 * 1024;

// ---------- Figure revision cache (`.autocrank/lab/fig-revs/`) ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FigRevEntry {
    pub sha256: String,
    pub ext: String,
    pub rel_path: String,
    pub saved_unix_ms: i64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct FigRevIndex {
    #[serde(default)]
    entries: Vec<FigRevEntry>,
}

fn read_fig_rev_index(idx_path: &Path) -> FigRevIndex {
    let Ok(bytes) = crate::fsutil::read_regular_file_bounded(
        idx_path,
        crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
    ) else {
        return FigRevIndex::default();
    };
    let Ok(raw) = String::from_utf8(bytes) else {
        return FigRevIndex::default();
    };
    match serde_json::from_str::<FigRevIndex>(&raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!(
                "warning: ignoring malformed figure revision index {}: {err}",
                idx_path.display()
            );
            FigRevIndex::default()
        }
    }
}

fn canonicalize_figure_rel(fig_rel: &str) -> Result<(String, String)> {
    let trimmed = fig_rel.trim();
    if trimmed.is_empty()
        || trimmed.contains('\\')
        || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f)
    {
        bail!("invalid figure path `{fig_rel}`");
    }
    let p = Path::new(trimmed);
    if p.is_absolute()
        || p.components().any(|c| {
            matches!(
                c,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        bail!("invalid figure path `{fig_rel}`");
    }
    let cleaned = crate::fsutil::lexical_clean_path(p);
    let canon_rel = cleaned.to_string_lossy().replace('\\', "/");
    if canon_rel.is_empty() || canon_rel == "." {
        bail!("invalid figure path `{fig_rel}`");
    }
    let ext = cleaned
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !matches!(ext.as_str(), "svg" | "png" | "html") {
        bail!("unsupported figure extension in `{fig_rel}` (expected `.svg`, `.png`, or `.html`)");
    }
    Ok((canon_rel, ext))
}

/// Snapshot the current bytes of a figure under `.autocrank/lab/fig-revs/<sha256>.<ext>` with
/// bounded per-file and total-bytes LRU pruning so overwriting a working plot is reversible.
pub fn snapshot_figure_revision(
    ws_root: &Path,
    thread: &str,
    fig_rel: &str,
    bytes: &[u8],
) -> Result<String> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    if bytes.len() as u64 > crate::fsutil::MAX_FIGURE_BYTES {
        bail!(
            "figure `{fig_rel}` ({} bytes) exceeds {} byte limit",
            bytes.len(),
            crate::fsutil::MAX_FIGURE_BYTES
        );
    }
    let (canon_rel, ext) = canonicalize_figure_rel(fig_rel)?;
    let _lab_dir = ensure_lab_dir_untracked(ws_root)?;
    let rev_dir = crate::fsutil::verify_anchored_dir_chain(ws_root, ".autocrank/lab/fig-revs")?;
    fs::create_dir_all(&rev_dir)?;
    let sha = sha256_bytes(bytes);
    let blob_path = rev_dir.join(format!("{sha}.{ext}"));
    if fs::symlink_metadata(&blob_path).is_ok_and(|md| md.file_type().is_symlink() || !md.is_file())
    {
        bail!(
            "refusing symlink or non-regular figure blob {}",
            blob_path.display()
        );
    }
    if !blob_path.exists() {
        atomic_write_bytes(&blob_path, bytes)?;
    }

    let key = format!("{thread}/{canon_rel}");
    let idx_path = rev_dir.join("index.json");
    if fs::symlink_metadata(&idx_path).is_ok_and(|md| md.file_type().is_symlink() || !md.is_file())
    {
        bail!(
            "refusing symlink or non-regular figure revision index {}",
            idx_path.display()
        );
    }
    let mut idx = read_fig_rev_index(&idx_path);

    let already_top = idx
        .entries
        .iter()
        .rfind(|e| e.rel_path == key)
        .is_some_and(|e| e.sha256 == sha);
    if !already_top {
        idx.entries.push(FigRevEntry {
            sha256: sha.clone(),
            ext,
            rel_path: key,
            saved_unix_ms: chrono::Utc::now().timestamp_millis(),
            size_bytes: bytes.len() as u64,
        });
        prune_fig_revs(&rev_dir, &mut idx);
        atomic_write_bytes(&idx_path, &serde_json::to_vec_pretty(&idx)?)?;
    }
    Ok(sha)
}

pub fn list_figure_revisions(ws_root: &Path, thread: &str, fig_rel: &str) -> Vec<FigRevEntry> {
    let Ok((canon_rel, _)) = canonicalize_figure_rel(fig_rel) else {
        return Vec::new();
    };
    let Ok(rev_dir) = crate::fsutil::verify_anchored_dir_chain(ws_root, ".autocrank/lab/fig-revs")
    else {
        return Vec::new();
    };
    let idx_path = rev_dir.join("index.json");
    let idx = read_fig_rev_index(&idx_path);
    let key = format!("{thread}/{canon_rel}");
    idx.entries
        .into_iter()
        .filter(|e| e.rel_path == key)
        .rev()
        .collect()
}

/// Read `.autocrank/lab/fig-revs/index.json` once and group entries for `thread` by relative path
/// (newest-first) so polled status and side-bench renders avoid re-parsing `index.json` per figure.
pub fn load_thread_figure_revisions(
    ws_root: &Path,
    thread: &str,
) -> BTreeMap<String, Vec<FigRevEntry>> {
    let Ok(rev_dir) = crate::fsutil::verify_anchored_dir_chain(ws_root, ".autocrank/lab/fig-revs")
    else {
        return BTreeMap::new();
    };
    let idx_path = rev_dir.join("index.json");
    let idx = read_fig_rev_index(&idx_path);
    let prefix = format!("{thread}/");
    let mut out: BTreeMap<String, Vec<FigRevEntry>> = BTreeMap::new();
    for entry in idx.entries.into_iter().rev() {
        if let Some(rel) = entry.rel_path.strip_prefix(&prefix) {
            out.entry(rel.to_string()).or_default().push(entry);
        }
    }
    out
}

/// Return `true` when `revert_figure_to_revision` would find a prior snapshot that differs from
/// the file currently on disk (either 2+ stored revisions or 1 stored revision whose bytes differ
/// from `file_path`).
pub fn figure_has_revert_target(revs: &[FigRevEntry], file_path: &Path, file_size: u64) -> bool {
    if revs.len() > 1 {
        return true;
    }
    let Some(only) = revs.first() else {
        return false;
    };
    if only.size_bytes != file_size {
        return true;
    }
    crate::fsutil::read_regular_file_bounded(file_path, crate::fsutil::MAX_FIGURE_BYTES)
        .map(|bytes| sha256_bytes(&bytes) != only.sha256)
        .unwrap_or(false)
}

pub fn revert_figure_to_revision(
    ws_root: &Path,
    thread: &str,
    fig_rel: &str,
    target_sha: Option<&str>,
) -> Result<String> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    let (canon_rel, _ext) = canonicalize_figure_rel(fig_rel)?;
    let figs_dir = crate::fsutil::verify_anchored_dir_chain(
        ws_root,
        &format!("threads/{thread}/notes/figures"),
    )?;
    // Walk intermediate subdirs and leaf strictly without following symlinks so an internal
    // symlink `target.svg -> victim.svg` can never clobber sibling figures.
    let mut fig_path = figs_dir;
    for comp in Path::new(&canon_rel).components() {
        let std::path::Component::Normal(seg) = comp else {
            bail!("invalid figure path `{fig_rel}`");
        };
        fig_path.push(seg);
        if let Ok(md) = fs::symlink_metadata(&fig_path)
            && md.file_type().is_symlink()
        {
            bail!("refusing symlinked figure path {}", fig_path.display());
        }
    }
    let cur_bytes = match fs::symlink_metadata(&fig_path) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                bail!(
                    "refusing symlink or non-regular figure {}",
                    fig_path.display()
                );
            }
            if md.len() <= crate::fsutil::MAX_FIGURE_BYTES {
                Some(crate::fsutil::read_regular_file_bounded(
                    &fig_path,
                    crate::fsutil::MAX_FIGURE_BYTES,
                )?)
            } else {
                None
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => return Err(e).with_context(|| format!("stat {}", fig_path.display())),
    };
    let cur_sha = cur_bytes.as_deref().map(sha256_bytes);

    // Resolve the target revision BEFORE snapshotting the current file so reverting an untracked
    // or oversized file never pollutes or evicts workspace undo history.
    let revs = list_figure_revisions(ws_root, thread, &canon_rel);
    let chosen = match target_sha.filter(|s| !s.is_empty()) {
        Some(want) => revs.into_iter().find(|e| e.sha256 == want),
        None => revs
            .into_iter()
            .find(|e| cur_sha.as_deref() != Some(e.sha256.as_str())),
    }
    .ok_or_else(|| anyhow!("no prior revision available for `{canon_rel}`"))?;

    if chosen.sha256.len() != 64 || !chosen.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("invalid figure revision hash `{}`", chosen.sha256);
    }
    if !matches!(chosen.ext.as_str(), "svg" | "png" | "html") {
        bail!("invalid figure revision extension `{}`", chosen.ext);
    }
    let blob_path = crate::fsutil::safe_join_strict_child_anchored(
        ws_root,
        ".autocrank/lab/fig-revs",
        &format!("{}.{}", chosen.sha256, chosen.ext),
    )?;
    let bytes =
        crate::fsutil::read_regular_file_bounded(&blob_path, crate::fsutil::MAX_FIGURE_BYTES)
            .with_context(|| format!("missing cached figure blob {}", chosen.sha256))?;
    if let Some(ref b) = cur_bytes {
        let _ = snapshot_figure_revision(ws_root, thread, &canon_rel, b);
    }
    atomic_write_bytes(&fig_path, &bytes)?;
    Ok(chosen.sha256)
}

fn prune_fig_revs(rev_dir: &Path, idx: &mut FigRevIndex) {
    let mut per_key: BTreeMap<String, usize> = BTreeMap::new();
    let mut kept = Vec::new();
    let mut total_bytes = 0u64;
    for entry in idx.entries.iter().rev() {
        let cnt = per_key.entry(entry.rel_path.clone()).or_insert(0);
        if *cnt >= MAX_FIG_REVS_PER_FILE {
            continue;
        }
        if total_bytes + entry.size_bytes > MAX_FIG_REVS_TOTAL_BYTES && !kept.is_empty() {
            continue;
        }
        *cnt += 1;
        total_bytes += entry.size_bytes;
        kept.push(entry.clone());
    }
    kept.reverse();
    let live_blobs: BTreeSet<String> = kept
        .iter()
        .map(|e| format!("{}.{}", e.sha256, e.ext))
        .collect();
    if let Ok(rd) = fs::read_dir(rev_dir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name != "index.json" && !live_blobs.contains(&name) {
                let _ = fs::remove_file(ent.path());
            }
        }
    }
    idx.entries = kept;
}
