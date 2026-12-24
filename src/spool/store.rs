use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

/// Maximum `.spool` download size (2 GiB).
pub const MAX_SPOOL_DOWNLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// Resolve the machine-local spool store root (`~/.local/share/autocrank/spools`), honoring
/// `AUTOCRANK_SPOOL_DIR` when set (used by tests and custom local stores).
pub fn spool_store_root() -> Result<PathBuf> {
    if let Ok(raw) = std::env::var("AUTOCRANK_SPOOL_DIR")
        && !raw.trim().is_empty()
    {
        return Ok(PathBuf::from(raw.trim()));
    }
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME")
        && !xdg.trim().is_empty()
    {
        return Ok(PathBuf::from(xdg.trim()).join("autocrank").join("spools"));
    }
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .map_err(|_| anyhow!("could not resolve HOME for machine spool store"))?;
    Ok(PathBuf::from(home)
        .join(".local")
        .join("share")
        .join("autocrank")
        .join("spools"))
}

pub fn is_valid_sha256_hex(raw: &str) -> bool {
    raw.len() == 64 && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Content-addressed blob path: `<store>/blobs/sha256/<ab>/<sha256>.spool`.
pub fn spool_blob_path(file_sha256: &str) -> Result<PathBuf> {
    let norm = file_sha256.trim().to_ascii_lowercase();
    if !is_valid_sha256_hex(&norm) {
        bail!("invalid spool sha256 `{file_sha256}`");
    }
    let root = spool_store_root()?;
    Ok(root
        .join("blobs")
        .join("sha256")
        .join(&norm[..2])
        .join(format!("{norm}.spool")))
}

/// Return the hydrated local `.spool` blob path if present on disk.
pub fn find_hydrated_spool_blob(file_sha256: &str) -> Option<PathBuf> {
    let path = spool_blob_path(file_sha256).ok()?;
    path.is_file().then_some(path)
}

/// Compute lowercase hex SHA-256 of a file using streaming 1 MiB reads.
pub fn hash_file_sha256(path: &Path) -> Result<String> {
    let mut file =
        fs::File::open(path).with_context(|| format!("open `{}` for hashing", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BlobDigestCacheKey {
    path: PathBuf,
    dev: u64,
    len: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    ctime_secs: i64,
    ctime_nanos: i64,
    ino: u64,
}

fn blob_digest_cache_key(path: &Path) -> Result<BlobDigestCacheKey> {
    let canon = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let md = fs::metadata(&canon)
        .with_context(|| format!("stat `{}` for cached hashing", canon.display()))?;
    let (mtime_secs, mtime_nanos) = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    #[cfg(unix)]
    let (dev, ino, ctime_secs, ctime_nanos) = {
        use std::os::unix::fs::MetadataExt;
        (md.dev(), md.ino(), md.ctime(), md.ctime_nsec())
    };
    #[cfg(not(unix))]
    let (dev, ino, ctime_secs, ctime_nanos) = (0u64, 0u64, 0i64, 0i64);
    Ok(BlobDigestCacheKey {
        path: canon,
        dev,
        len: md.len(),
        mtime_secs,
        mtime_nanos,
        ctime_secs,
        ctime_nanos,
        ino,
    })
}

/// Process-wide verified SHA-256 cache keyed by `(canonical_path, len, mtime, ino)` so immutable
/// `.spool` blobs (tens to hundreds of MB) are hashed once per process unless changed on disk.
pub fn hash_file_sha256_cached(path: &Path) -> Result<String> {
    static CACHE: OnceLock<Mutex<HashMap<BlobDigestCacheKey, String>>> = OnceLock::new();
    let key = blob_digest_cache_key(path)?;
    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = map
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
    {
        return Ok(hit);
    }
    let digest = hash_file_sha256(&key.path)?;
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= 128 {
        guard.clear();
    }
    guard.insert(key, digest.clone());
    Ok(digest)
}

#[cfg(unix)]
fn set_readonly_blob_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o444));
}

#[cfg(not(unix))]
fn set_readonly_blob_mode(path: &Path) {
    if let Ok(mut perms) = fs::metadata(path).map(|m| m.permissions()) {
        perms.set_readonly(true);
        let _ = fs::set_permissions(path, perms);
    }
}

/// Copy a local `.spool` file into the content-addressed machine store (`0444`, atomic rename)
/// in a single streaming pass (computing SHA-256 while staging) and return `(sha256, dest_path)`.
pub fn install_spool_file_into_store(src_path: &Path) -> Result<(String, PathBuf)> {
    if !src_path.is_file() {
        bail!("spool file `{}` does not exist", src_path.display());
    }
    let store = spool_store_root()?;
    let tmp_dir = store.join("tmp");
    fs::create_dir_all(&tmp_dir)?;
    let mut tmp = tempfile::NamedTempFile::new_in(&tmp_dir)?;
    let mut src = fs::File::open(src_path)?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        let n = src.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        tmp.write_all(&buf[..n])?;
    }
    tmp.as_file().sync_all()?;
    let sha = hex::encode(hasher.finalize());
    let dest = spool_blob_path(&sha)?;
    if dest.is_file() {
        if hash_file_sha256_cached(&dest).ok().as_deref() == Some(sha.as_str()) {
            drop(tmp);
            return Ok((sha, dest));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(0o644));
        }
        let _ = fs::remove_file(&dest);
    }
    let parent = dest
        .parent()
        .ok_or_else(|| anyhow!("spool destination has no parent"))?;
    fs::create_dir_all(parent)?;
    tmp.persist(&dest)
        .map_err(|e| anyhow!("persist spool blob: {}", e.error))?;
    set_readonly_blob_mode(&dest);
    Ok((sha, dest))
}

/// Download a `.spool` file from a public HTTPS URL directly into a temp file in the machine store,
/// verify optional `expected_sha256`, move atomically to its content-addressed blob path (`0444`),
/// and return `(sha256, dest_path)`.
pub async fn download_spool_url_into_store(
    url_str: &str,
    expected_sha256: Option<&str>,
) -> Result<(String, PathBuf)> {
    let store = spool_store_root()?;
    let tmp_dir = store.join("tmp");
    fs::create_dir_all(&tmp_dir)?;
    static DOWNLOAD_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = DOWNLOAD_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let staged = tmp_dir.join(format!("download-{}-{seq}.part", std::process::id()));
    let res = crate::fetch::download_url_to_file_sha256(
        url_str,
        &staged,
        MAX_SPOOL_DOWNLOAD_BYTES,
        300,
        "spool",
    )
    .await;
    let (_bytes, sha) = match res {
        Ok(v) => v,
        Err(e) => {
            let _ = fs::remove_file(&staged);
            return Err(e);
        }
    };
    if let Some(exp) = expected_sha256
        && !exp.eq_ignore_ascii_case(&sha)
    {
        let _ = fs::remove_file(&staged);
        bail!("downloaded spool SHA-256 mismatch: expected `{exp}`, got `{sha}`");
    }
    let dest = spool_blob_path(&sha)?;
    let parent = dest
        .parent()
        .ok_or_else(|| anyhow!("spool destination has no parent"))?;
    fs::create_dir_all(parent)?;
    if dest.is_file() && hash_file_sha256(&dest).ok().as_deref() == Some(sha.as_str()) {
        let _ = fs::remove_file(&staged);
        return Ok((sha, dest));
    }
    if dest.exists() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&dest, fs::Permissions::from_mode(0o644));
        }
        let _ = fs::remove_file(&dest);
    }
    fs::rename(&staged, &dest).with_context(|| format!("move spool into {}", dest.display()))?;
    set_readonly_blob_mode(&dest);
    Ok((sha, dest))
}

/// Search a local directory (non-recursively, plus 1 level deep) for a `.spool` file matching
/// `expected_sha256` regardless of filename.
pub fn find_local_spool_by_sha256(dir: &Path, expected_sha256: &str) -> Option<PathBuf> {
    let target = expected_sha256.trim().to_ascii_lowercase();
    if !is_valid_sha256_hex(&target) || !dir.is_dir() {
        return None;
    }
    let mut stack = vec![(dir.to_path_buf(), 0u8)];
    while let Some((cur, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&cur) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() && depth < 2 {
                stack.push((p, depth + 1));
            } else if p.is_file()
                && p.extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("spool"))
                && hash_file_sha256(&p).ok().as_deref() == Some(target.as_str())
            {
                return Some(p);
            }
        }
    }
    None
}

/// Summary of one `.spool` blob sitting in the machine-local content-addressed store.
#[derive(Debug, Clone, serde::Serialize)]
pub struct CachedSpoolEntry {
    pub file_sha256: String,
    pub path: PathBuf,
    pub file_size: u64,
    pub pack_name: String,
    pub kind: String,
    pub version: String,
    pub citation: Option<String>,
    pub item_count: Option<usize>,
    pub compatible: bool,
    pub error: Option<String>,
}

/// Enumerate every `.spool` blob in `<store>/blobs/sha256/<ab>/<sha256>.spool` using lightweight
/// manifest-only inspection (`mmap_size = 0`, zero table scans). Corrupt or incompatible blobs are
/// still returned with `error = Some(...)` so users can see and prune them.
pub fn list_cached_spools() -> Result<Vec<CachedSpoolEntry>> {
    let root = spool_store_root()?;
    list_cached_spools_in(&root)
}

/// Enumerate every `.spool` blob under `<root>/blobs/sha256/<ab>/<sha256>.spool` using
/// lightweight manifest-only inspection (`mmap_size = 0`, zero table scans).
pub fn list_cached_spools_in(root: &Path) -> Result<Vec<CachedSpoolEntry>> {
    let blobs_dir = root.join("blobs").join("sha256");
    if !blobs_dir.is_dir() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for bucket in fs::read_dir(&blobs_dir)
        .with_context(|| format!("read spool blob store `{}`", blobs_dir.display()))?
        .flatten()
    {
        let bp = bucket.path();
        if !bp.is_dir() {
            continue;
        }
        let Ok(entries) = fs::read_dir(&bp) else {
            continue;
        };
        for entry in entries.flatten() {
            let p = entry.path();
            if !p.is_file() {
                continue;
            }
            let Some(stem) = p.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let ext_ok = p
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("spool"));
            let sha = stem.to_ascii_lowercase();
            if !ext_ok || !is_valid_sha256_hex(&sha) {
                continue;
            }
            let file_size = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            match super::SpoolReader::inspect_blob_manifest_only(&p) {
                Ok(info) => {
                    out.push(CachedSpoolEntry {
                        file_sha256: sha,
                        path: p,
                        file_size,
                        pack_name: info.manifest.name,
                        kind: info.manifest.kind,
                        version: info.manifest.version,
                        citation: info.manifest.citation,
                        item_count: info.item_count,
                        compatible: info.compatible,
                        error: info.compat_error,
                    });
                }
                Err(e) => {
                    out.push(CachedSpoolEntry {
                        file_sha256: sha,
                        path: p,
                        file_size,
                        pack_name: String::new(),
                        kind: String::new(),
                        version: String::new(),
                        citation: None,
                        item_count: None,
                        compatible: false,
                        error: Some(e.to_string()),
                    });
                }
            }
        }
    }
    out.sort_by(|a, b| {
        a.pack_name
            .cmp(&b.pack_name)
            .then_with(|| b.version.cmp(&a.version))
            .then_with(|| a.file_sha256.cmp(&b.file_sha256))
    });
    Ok(out)
}

#[derive(Debug, Clone)]
pub enum SpoolPruneTarget {
    /// Remove only the explicit SHA-256 blobs (or unique hex prefixes >= 8 chars).
    Explicit(Vec<String>),
    /// Remove all cached blobs whose SHA-256 is not in `keep_sha256s`.
    NotIn(std::collections::BTreeSet<String>),
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct SpoolPruneOutcome {
    pub applied: bool,
    pub matched: Vec<CachedSpoolEntry>,
    pub freed_bytes: u64,
    pub missing_targets: Vec<String>,
}

fn remove_readonly_blob(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o644));
    }
    #[cfg(not(unix))]
    {
        if let Ok(md) = fs::metadata(path) {
            let mut perms = md.permissions();
            if perms.readonly() {
                perms.set_readonly(false);
                let _ = fs::set_permissions(path, perms);
            }
        }
    }
    fs::remove_file(path).with_context(|| format!("remove cached spool `{}`", path.display()))
}

/// Preview or delete cached `.spool` blobs from the machine-local store without touching any
/// workspace files. Purely operates on SHA-256 sets so `spool::store` stays independent of
/// `crate::workspace`.
pub fn prune_cached_spools(target: &SpoolPruneTarget, apply: bool) -> Result<SpoolPruneOutcome> {
    let root = spool_store_root()?;
    prune_cached_spools_in(&root, target, apply)
}

/// Preview or delete cached `.spool` blobs under a specific store root.
pub fn prune_cached_spools_in(
    root: &Path,
    target: &SpoolPruneTarget,
    apply: bool,
) -> Result<SpoolPruneOutcome> {
    let all = list_cached_spools_in(root)?;
    let mut matched = Vec::new();
    let mut missing_targets = Vec::new();
    match target {
        SpoolPruneTarget::Explicit(raw_list) => {
            let mut seen = std::collections::BTreeSet::new();
            for raw in raw_list {
                let norm = raw
                    .trim()
                    .trim_start_matches("sha256:")
                    .to_ascii_lowercase();
                if norm.len() < 8 || !norm.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                    bail!(
                        "invalid spool sha256 selector `{raw}` (pass at least 8 lowercase hex chars)"
                    );
                }
                let hits: Vec<&CachedSpoolEntry> = all
                    .iter()
                    .filter(|e| e.file_sha256.starts_with(&norm))
                    .collect();
                if hits.is_empty() {
                    missing_targets.push(raw.clone());
                } else if hits.len() > 1 {
                    bail!(
                        "ambiguous sha256 prefix `{raw}` matches {} cached spools; pass a longer prefix",
                        hits.len()
                    );
                } else if seen.insert(hits[0].file_sha256.clone()) {
                    matched.push(hits[0].clone());
                }
            }
        }
        SpoolPruneTarget::NotIn(keep) => {
            for e in all {
                if !keep.contains(&e.file_sha256) {
                    matched.push(e);
                }
            }
        }
    }
    let freed_bytes: u64 = matched.iter().map(|e| e.file_size).sum();
    if apply {
        for e in &matched {
            remove_readonly_blob(&e.path)?;
            if let Some(parent) = e.path.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
    }
    Ok(SpoolPruneOutcome {
        applied: apply,
        matched,
        freed_bytes,
        missing_targets,
    })
}
