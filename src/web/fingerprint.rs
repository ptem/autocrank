use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAX_FINGERPRINT_DEPTH: usize = 32;

type SpoolsTomlKey = (PathBuf, u64, u64, u32);
type SpoolsTomlMounts = Vec<(String, String)>;

fn cached_spools_toml_mounts(spools_toml: &Path) -> Option<SpoolsTomlMounts> {
    static CACHE: OnceLock<Mutex<HashMap<SpoolsTomlKey, Option<SpoolsTomlMounts>>>> =
        OnceLock::new();
    let md = fs::symlink_metadata(spools_toml).ok()?;
    if md.file_type().is_symlink() || !md.is_file() {
        return None;
    }
    let (secs, nanos) = md
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    let key = (spools_toml.to_path_buf(), md.len(), secs, nanos);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Ok(guard) = cache.lock()
        && let Some(hit) = guard.get(&key)
    {
        return hit.clone();
    }
    let parsed = fs::read_to_string(spools_toml)
        .ok()
        .and_then(|raw| toml::from_str::<crate::model::SpoolsConfig>(&raw).ok())
        .map(|cfg| {
            cfg.spools
                .into_iter()
                .map(|(mount, m)| (mount, m.file_sha256))
                .collect::<Vec<_>>()
        });
    if let Ok(mut guard) = cache.lock() {
        if guard.len() > 64 {
            guard.clear();
        }
        guard.insert(key, parsed.clone());
    }
    parsed
}

fn hash_file_metadata(md: &fs::Metadata, hasher: &mut DefaultHasher) {
    md.file_type().is_symlink().hash(hasher);
    md.len().hash(hasher);
    if let Ok(modified) = md.modified()
        && let Ok(dur) = modified.duration_since(std::time::UNIX_EPOCH)
    {
        dur.as_secs().hash(hasher);
        dur.subsec_nanos().hash(hasher);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        md.ino().hash(hasher);
        md.ctime().hash(hasher);
        md.ctime_nsec().hash(hasher);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DirFilter {
    All,
    LeanOnly,
    TexOnly,
}

fn hash_dir_metadata(dir: &Path, depth: usize, filter: DirFilter, hasher: &mut DefaultHasher) {
    if depth > MAX_FINGERPRINT_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
    paths.sort();
    for p in paths {
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if matches!(
            name,
            ".git"
                | "blobs"
                | "cache"
                | "gerby"
                | "target"
                | ".autocrank-worktrees"
                | ".lake"
                | "build"
                | "__pycache__"
                | ".venv"
                | ".direnv"
                | "node_modules"
        ) || name.ends_with(".synctex.gz")
            || matches!(
                p.extension().and_then(|e| e.to_str()),
                Some("aux" | "log" | "toc" | "out" | "bbl" | "blg" | "fls" | "fdb_latexmk")
            )
        {
            continue;
        }
        // Use `symlink_metadata` so directory symlinks (including cycles) are hashed
        // as metadata without recursing into their targets.
        if let Ok(md) = fs::symlink_metadata(&p) {
            let ft = md.file_type();
            if ft.is_dir() {
                if filter == DirFilter::All {
                    name.hash(hasher);
                }
                hash_dir_metadata(&p, depth + 1, filter, hasher);
            } else {
                let keep = match filter {
                    DirFilter::All => true,
                    DirFilter::LeanOnly => {
                        p.extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| e.eq_ignore_ascii_case("lean"))
                            || matches!(name, "lakefile.toml" | "lakefile.lean")
                    }
                    DirFilter::TexOnly => p
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("tex")),
                };
                if keep {
                    if filter == DirFilter::All {
                        name.hash(hasher);
                    } else {
                        p.hash(hasher);
                    }
                    hash_file_metadata(&md, hasher);
                }
            }
        }
    }
}

pub(crate) fn workspace_fingerprint(root: &Path) -> u64 {
    let mut hasher = DefaultHasher::new();
    for rel in [
        "project.toml",
        "conventions.toml",
        "spools.toml",
        "library/index.toml",
        "lakefile.toml",
        "lakefile.lean",
        "lean-toolchain",
        "drivers.toml",
        ".autocrank/drivers.toml",
        ".autocrank/local.toml",
    ] {
        let p = root.join(rel);
        if let Ok(md) = fs::symlink_metadata(&p) {
            rel.hash(&mut hasher);
            hash_file_metadata(&md, &mut hasher);
        }
    }
    let spools_toml = root.join("spools.toml");
    if let Some(mounts) = cached_spools_toml_mounts(&spools_toml) {
        "spool-blobs:".hash(&mut hasher);
        for (mount, file_sha256) in &mounts {
            mount.hash(&mut hasher);
            file_sha256.hash(&mut hasher);
            if let Ok(blob) = crate::spool::store::spool_blob_path(file_sha256)
                && let Ok(md) = fs::symlink_metadata(&blob)
            {
                hash_file_metadata(&md, &mut hasher);
            } else {
                "missing".hash(&mut hasher);
            }
        }
    }
    if let Some(user_drv) = crate::drivers::user_drivers_path()
        && let Ok(md) = fs::symlink_metadata(&user_drv)
    {
        "user-drivers:".hash(&mut hasher);
        hash_file_metadata(&md, &mut hasher);
    }
    if let Some(repo_cfg_dir) = crate::settings::repo_config_dir(root) {
        for name in ["local.toml", "drivers.toml", "trust.toml"] {
            let p = repo_cfg_dir.join(name);
            if let Ok(md) = fs::symlink_metadata(&p) {
                "repo-cfg:".hash(&mut hasher);
                name.hash(&mut hasher);
                hash_file_metadata(&md, &mut hasher);
            }
        }
    }
    for sub in [
        "threads",
        "formal",
        "manuscripts",
        "library/excerpts",
        "library/transcripts",
        ".evidence",
        ".ledger/runs",
    ] {
        hash_dir_metadata(&root.join(sub), 0, DirFilter::All, &mut hasher);
    }
    hash_dir_metadata(
        &root.join("library/tex"),
        0,
        DirFilter::TexOnly,
        &mut hasher,
    );
    // Track custom Lean source roots configured in root, `formal/`, or thread `lakefile.*`
    // (including local `[[require]]` packages and default-root Lean libraries).
    let (scan_root_lean, extra_lean_dirs) = crate::lean::extra_lean_fingerprint_roots(root);
    for dir in &extra_lean_dirs {
        "lean-root:".hash(&mut hasher);
        dir.hash(&mut hasher);
        hash_dir_metadata(dir, 0, DirFilter::All, &mut hasher);
    }
    if scan_root_lean && let Ok(entries) = fs::read_dir(root) {
        let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
        paths.sort();
        for p in paths {
            let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.starts_with('.')
                || matches!(
                    name,
                    "threads"
                        | "formal"
                        | "manuscripts"
                        | "library"
                        | "target"
                        | "build"
                        | "node_modules"
                        | "__pycache__"
                )
            {
                continue;
            }
            if let Ok(md) = fs::symlink_metadata(&p) {
                if md.file_type().is_dir() {
                    hash_dir_metadata(&p, 1, DirFilter::LeanOnly, &mut hasher);
                } else if p
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("lean"))
                {
                    "root-lean:".hash(&mut hasher);
                    name.hash(&mut hasher);
                    hash_file_metadata(&md, &mut hasher);
                }
            }
        }
    }
    // Hash top-level `library/blobs/` entries plus `.tex` files inside unpacked subdirs
    // so terminal `autocrank source fetch` or `.tex` edits invalidate cached details.
    let blobs_dir = root.join("library").join("blobs");
    if let Ok(entries) = fs::read_dir(&blobs_dir) {
        let mut blob_paths: Vec<PathBuf> =
            entries.filter_map(|e| e.ok().map(|x| x.path())).collect();
        blob_paths.sort();
        for p in blob_paths {
            if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
                "blob:".hash(&mut hasher);
                name.hash(&mut hasher);
            }
            if let Ok(md) = fs::symlink_metadata(&p) {
                hash_file_metadata(&md, &mut hasher);
                if md.file_type().is_dir() {
                    hash_dir_metadata(&p, 1, DirFilter::TexOnly, &mut hasher);
                }
            }
        }
    }
    hasher.finish()
}
