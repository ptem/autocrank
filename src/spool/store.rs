use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum `.spool` download / upload size (8 GiB; accommodates multi-GB arXiv-scale corpora).
pub const MAX_SPOOL_DOWNLOAD_BYTES: u64 = 8 * 1024 * 1024 * 1024;

const DIGEST_CACHE_VERSION: u32 = 1;
const DIGEST_CACHE_MAX_BYTES: u64 = 512 * 1024;
const DIGEST_CACHE_MAX_ENTRIES: usize = 512;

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

/// Content-addressed blob path under an explicit store root:
/// `<store_root>/blobs/sha256/<ab>/<sha256>.spool`.
pub(crate) fn spool_blob_path_in(store_root: &Path, file_sha256: &str) -> Result<PathBuf> {
    let norm = file_sha256.trim().to_ascii_lowercase();
    if !is_valid_sha256_hex(&norm) {
        bail!("invalid spool sha256 `{file_sha256}`");
    }
    Ok(store_root
        .join("blobs")
        .join("sha256")
        .join(&norm[..2])
        .join(format!("{norm}.spool")))
}

/// Content-addressed blob path: `<store>/blobs/sha256/<ab>/<sha256>.spool`.
pub fn spool_blob_path(file_sha256: &str) -> Result<PathBuf> {
    let root = spool_store_root()?;
    spool_blob_path_in(&root, file_sha256)
}

/// Return the hydrated local `.spool` blob path under an explicit store root if present on disk.
pub(crate) fn find_hydrated_spool_blob_in(store_root: &Path, file_sha256: &str) -> Option<PathBuf> {
    let path = spool_blob_path_in(store_root, file_sha256).ok()?;
    path.is_file().then_some(path)
}

/// Return the hydrated local `.spool` blob path if present on disk.
pub fn find_hydrated_spool_blob(file_sha256: &str) -> Option<PathBuf> {
    let root = spool_store_root().ok()?;
    find_hydrated_spool_blob_in(&root, file_sha256)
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

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistentDigestEntry {
    dev: u64,
    ino: u64,
    len: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    ctime_secs: i64,
    ctime_nanos: i64,
    sha256: String,
    #[serde(default)]
    last_used_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PersistentDigestCache {
    version: u32,
    #[serde(default)]
    entries: BTreeMap<String, PersistentDigestEntry>,
}

impl Default for PersistentDigestCache {
    fn default() -> Self {
        Self {
            version: DIGEST_CACHE_VERSION,
            entries: BTreeMap::new(),
        }
    }
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn mem_digest_cache() -> &'static Mutex<HashMap<BlobDigestCacheKey, String>> {
    static CACHE: OnceLock<Mutex<HashMap<BlobDigestCacheKey, String>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn persistent_cache_path_in(store: &Path, canon_path: &Path) -> Option<PathBuf> {
    let blobs_dir = store.join("blobs").join("sha256");
    let blobs_canon = fs::canonicalize(&blobs_dir).unwrap_or(blobs_dir);
    if !canon_path.starts_with(&blobs_canon) {
        return None;
    }
    Some(store.join("digest-cache.json"))
}

fn persistent_cache_path_for_blob(canon_path: &Path) -> Option<PathBuf> {
    #[cfg(test)]
    if std::env::var("AUTOCRANK_SPOOL_DIR")
        .map(|s| s.trim().is_empty())
        .unwrap_or(true)
    {
        return None;
    }
    let store = spool_store_root().ok()?;
    persistent_cache_path_in(&store, canon_path)
}

fn read_persistent_digest_cache(cache_path: &Path) -> PersistentDigestCache {
    let Ok(bytes) = crate::fsutil::read_regular_file_bounded(cache_path, DIGEST_CACHE_MAX_BYTES)
    else {
        return PersistentDigestCache::default();
    };
    let Ok(parsed) = serde_json::from_slice::<PersistentDigestCache>(&bytes) else {
        return PersistentDigestCache::default();
    };
    if parsed.version != DIGEST_CACHE_VERSION {
        return PersistentDigestCache::default();
    }
    parsed
}

fn write_persistent_digest_cache(cache_path: &Path, cache: &mut PersistentDigestCache) {
    if let Ok(md) = fs::symlink_metadata(cache_path)
        && (md.file_type().is_symlink() || !md.is_file())
    {
        return;
    }
    if cache.entries.len() > DIGEST_CACHE_MAX_ENTRIES {
        let mut by_age: Vec<(u64, String)> = cache
            .entries
            .iter()
            .map(|(k, v)| (v.last_used_ms, k.clone()))
            .collect();
        by_age.sort();
        let drop_n = cache.entries.len() - DIGEST_CACHE_MAX_ENTRIES;
        for (_, k) in by_age.into_iter().take(drop_n) {
            cache.entries.remove(&k);
        }
    }
    cache.version = DIGEST_CACHE_VERSION;
    if let Ok(bytes) = serde_json::to_vec(cache) {
        let _ = crate::fsutil::atomic_write_private_bytes(cache_path, &bytes);
    }
}

fn entry_matches_key(entry: &PersistentDigestEntry, key: &BlobDigestCacheKey) -> bool {
    entry.dev == key.dev
        && entry.ino == key.ino
        && entry.len == key.len
        && entry.mtime_secs == key.mtime_secs
        && entry.mtime_nanos == key.mtime_nanos
        && entry.ctime_secs == key.ctime_secs
        && entry.ctime_nanos == key.ctime_nanos
        && is_valid_sha256_hex(&entry.sha256)
}

fn record_digest_in_caches(key: BlobDigestCacheKey, digest: &str, store_override: Option<&Path>) {
    {
        let mut guard = mem_digest_cache().lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= 128 {
            guard.clear();
        }
        guard.insert(key.clone(), digest.to_string());
    }
    let cache_path = match store_override {
        Some(store) => persistent_cache_path_in(store, &key.path),
        None => persistent_cache_path_for_blob(&key.path),
    };
    if let Some(cache_path) = cache_path {
        let mut disk = read_persistent_digest_cache(&cache_path);
        disk.entries.insert(
            key.path.to_string_lossy().into_owned(),
            PersistentDigestEntry {
                dev: key.dev,
                ino: key.ino,
                len: key.len,
                mtime_secs: key.mtime_secs,
                mtime_nanos: key.mtime_nanos,
                ctime_secs: key.ctime_secs,
                ctime_nanos: key.ctime_nanos,
                sha256: digest.to_string(),
                last_used_ms: now_unix_ms(),
            },
        );
        write_persistent_digest_cache(&cache_path, &mut disk);
    }
}

fn seed_blob_digest_cache_in(store: Option<&Path>, path: &Path, sha256: &str) {
    if !is_valid_sha256_hex(sha256) {
        return;
    }
    if let Ok(key) = blob_digest_cache_key(path) {
        record_digest_in_caches(key, sha256, store);
    }
}

fn evict_paths_from_digest_cache(root: &Path, removed: &[PathBuf]) {
    if removed.is_empty() {
        return;
    }
    let cache_path = root.join("digest-cache.json");
    if fs::symlink_metadata(&cache_path)
        .map(|m| m.file_type().is_symlink() || !m.is_file())
        .unwrap_or(true)
    {
        return;
    }
    let mut disk = read_persistent_digest_cache(&cache_path);
    let mut changed = false;
    for p in removed {
        let raw_k = p.to_string_lossy().into_owned();
        if disk.entries.remove(&raw_k).is_some() {
            changed = true;
        }
        if let Ok(canon) = fs::canonicalize(p) {
            let ck = canon.to_string_lossy().into_owned();
            if disk.entries.remove(&ck).is_some() {
                changed = true;
            }
        }
    }
    if changed {
        write_persistent_digest_cache(&cache_path, &mut disk);
    }
}

/// Verified SHA-256 cache keyed by `(canonical_path, dev, ino, len, mtime, ctime)` so immutable
/// `.spool` blobs (tens of MB to multi-GB) are hashed once across CLI invocations unless changed.
pub fn hash_file_sha256_cached(path: &Path) -> Result<String> {
    hash_file_sha256_cached_in(None, path)
}

pub(crate) fn hash_file_sha256_cached_in(
    store_override: Option<&Path>,
    path: &Path,
) -> Result<String> {
    let key = blob_digest_cache_key(path)?;
    if let Some(hit) = mem_digest_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
    {
        return Ok(hit);
    }
    let cache_path = match store_override {
        Some(store) => persistent_cache_path_in(store, &key.path),
        None => persistent_cache_path_for_blob(&key.path),
    };
    if let Some(cache_path) = cache_path {
        let disk = read_persistent_digest_cache(&cache_path);
        let path_key = key.path.to_string_lossy();
        if let Some(entry) = disk.entries.get(path_key.as_ref())
            && entry_matches_key(entry, &key)
        {
            let mut guard = mem_digest_cache().lock().unwrap_or_else(|e| e.into_inner());
            if guard.len() >= 128 {
                guard.clear();
            }
            guard.insert(key, entry.sha256.clone());
            return Ok(entry.sha256.clone());
        }
    }
    let digest = hash_file_sha256(&key.path)?;
    record_digest_in_caches(key, &digest, store_override);
    Ok(digest)
}

#[cfg(test)]
pub(crate) fn clear_mem_digest_cache_for_test() {
    mem_digest_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

#[cfg(unix)]
fn set_private_dir_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o700));
}

#[cfg(not(unix))]
fn set_private_dir_mode(_path: &Path) {}

/// Create `store` (setting `0o700` on Unix only when newly created so a pre-existing shared
/// `AUTOCRANK_SPOOL_DIR` retains its permissions) and each nested relative directory component
/// inside it with owner-only (`0o700`) permissions on Unix.
pub(crate) fn ensure_store_subdir_private(store: &Path, rel_parts: &[&str]) -> Result<PathBuf> {
    let store_existed = store.exists();
    fs::create_dir_all(store)
        .with_context(|| format!("create spool store root `{}`", store.display()))?;
    if !store_existed {
        set_private_dir_mode(store);
    }
    let mut cur = store.to_path_buf();
    for part in rel_parts {
        cur.push(part);
        let existed = cur.exists();
        fs::create_dir_all(&cur)
            .with_context(|| format!("create spool store directory `{}`", cur.display()))?;
        if !existed {
            set_private_dir_mode(&cur);
        }
    }
    Ok(cur)
}

#[cfg(unix)]
fn set_readonly_blob_mode(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o400));
}

#[cfg(not(unix))]
fn set_readonly_blob_mode(path: &Path) {
    if let Ok(mut perms) = fs::metadata(path).map(|m| m.permissions()) {
        perms.set_readonly(true);
        let _ = fs::set_permissions(path, perms);
    }
}

/// Stage a local `.spool` file into a private (`0o600`, `O_EXCL`) temporary file under
/// `<store>/tmp/` while computing its SHA-256 in one streaming pass. Call
/// `commit_staged_spool_in` only after verifying the staged SQLite `.spool`.
pub fn stage_spool_file(src_path: &Path) -> Result<(String, tempfile::NamedTempFile)> {
    let store = spool_store_root()?;
    stage_spool_file_in(&store, src_path)
}

pub(crate) fn stage_spool_file_in(
    store: &Path,
    src_path: &Path,
) -> Result<(String, tempfile::NamedTempFile)> {
    if !src_path.is_file() {
        bail!("spool file `{}` does not exist", src_path.display());
    }
    let tmp_dir = ensure_store_subdir_private(store, &["tmp"])?;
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
    Ok((sha, tmp))
}

/// Stream a public HTTPS `.spool` download into a private (`0o600`, `O_EXCL`) temporary file
/// under `<store>/tmp/` and verify optional `expected_sha256` without committing to `blobs/`.
pub async fn stage_spool_url(
    url_str: &str,
    expected_sha256: Option<&str>,
) -> Result<(String, tempfile::NamedTempFile)> {
    let store = spool_store_root()?;
    stage_spool_url_in(&store, url_str, expected_sha256).await
}

pub(crate) async fn stage_spool_url_in(
    store: &Path,
    url_str: &str,
    expected_sha256: Option<&str>,
) -> Result<(String, tempfile::NamedTempFile)> {
    let tmp_dir = ensure_store_subdir_private(store, &["tmp"])?;
    let (_bytes, sha, tmp) = crate::fetch::download_url_to_tempfile_sha256(
        url_str,
        &tmp_dir,
        MAX_SPOOL_DOWNLOAD_BYTES,
        60,
        "spool",
    )
    .await?;
    if let Some(exp) = expected_sha256
        && !exp.eq_ignore_ascii_case(&sha)
    {
        bail!("downloaded spool SHA-256 mismatch: expected `{exp}`, got `{sha}`");
    }
    Ok((sha, tmp))
}

/// Persist an already-validated staged `.spool` temporary file into its content-addressed
/// `<store>/blobs/sha256/<ab>/<sha256>.spool` path (`0o400`, atomic rename).
pub fn commit_staged_spool(staged: tempfile::NamedTempFile, sha: &str) -> Result<PathBuf> {
    let store = spool_store_root()?;
    commit_staged_spool_in(&store, staged, sha)
}

pub(crate) fn commit_staged_spool_in(
    store: &Path,
    staged: tempfile::NamedTempFile,
    sha: &str,
) -> Result<PathBuf> {
    let norm = sha.trim().to_ascii_lowercase();
    if !is_valid_sha256_hex(&norm) {
        bail!("invalid spool sha256 `{sha}`");
    }
    let bucket_dir = ensure_store_subdir_private(store, &["blobs", "sha256", &norm[..2]])?;
    let dest = bucket_dir.join(format!("{norm}.spool"));
    if dest.is_file() {
        if hash_file_sha256_cached_in(Some(store), &dest)
            .ok()
            .as_deref()
            == Some(norm.as_str())
        {
            drop(staged);
            set_readonly_blob_mode(&dest);
            return Ok(dest);
        }
        let _ = remove_readonly_blob(&dest);
    }
    staged
        .persist(&dest)
        .map_err(|e| anyhow!("persist spool blob: {}", e.error))?;
    set_readonly_blob_mode(&dest);
    seed_blob_digest_cache_in(Some(store), &dest, &norm);
    Ok(dest)
}

#[cfg(test)]
pub(crate) fn install_spool_file_into_store_in(
    store: &Path,
    src_path: &Path,
) -> Result<(String, PathBuf)> {
    let (sha, staged) = stage_spool_file_in(store, src_path)?;
    let dest = commit_staged_spool_in(store, staged, &sha)?;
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
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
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
                let lower = raw.trim().to_ascii_lowercase();
                let norm = lower.strip_prefix("sha256:").unwrap_or(&lower);
                if norm.len() < 8 || !norm.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
                    bail!(
                        "invalid spool sha256 selector `{raw}` (pass at least 8 lowercase hex chars)"
                    );
                }
                let hits: Vec<&CachedSpoolEntry> = all
                    .iter()
                    .filter(|e| e.file_sha256.starts_with(norm))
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
        let mut removed_paths = Vec::with_capacity(matched.len());
        for e in &matched {
            removed_paths.push(e.path.clone());
            if let Ok(canon) = fs::canonicalize(&e.path) {
                removed_paths.push(canon);
            }
            remove_readonly_blob(&e.path)?;
            if let Some(parent) = e.path.parent() {
                let _ = fs::remove_dir(parent);
            }
        }
        evict_paths_from_digest_cache(root, &removed_paths);
    }
    Ok(SpoolPruneOutcome {
        applied: apply,
        matched,
        freed_bytes,
        missing_targets,
    })
}
