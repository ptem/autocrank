use std::collections::HashMap;
use std::collections::hash_map::DefaultHasher;
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const MAX_FINGERPRINT_DEPTH: usize = 32;

#[cfg(unix)]
type FileMetaStamp = (u64, u64, u32, u64, i64, i64);
#[cfg(not(unix))]
type FileMetaStamp = (u64, u64, u32);

fn file_meta_stamp(md: &fs::Metadata) -> FileMetaStamp {
    let (secs, nanos) = md
        .modified()
        .ok()
        .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| (d.as_secs(), d.subsec_nanos()))
        .unwrap_or((0, 0));
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        (md.len(), secs, nanos, md.ino(), md.ctime(), md.ctime_nsec())
    }
    #[cfg(not(unix))]
    {
        (md.len(), secs, nanos)
    }
}

type SpoolsTomlKey = (PathBuf, FileMetaStamp);
type SpoolsTomlMounts = Vec<(String, String)>;

fn cached_spools_toml_mounts(spools_toml: &Path) -> Option<SpoolsTomlMounts> {
    static CACHE: OnceLock<Mutex<HashMap<SpoolsTomlKey, Option<SpoolsTomlMounts>>>> =
        OnceLock::new();
    let md = fs::symlink_metadata(spools_toml).ok()?;
    if md.file_type().is_symlink() || !md.is_file() {
        return None;
    }
    let key = (spools_toml.to_path_buf(), file_meta_stamp(&md));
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
    Manuscripts,
    LeanBuildTree,
    LeanOnly,
    TexOnly,
}

fn should_skip_fingerprint_entry(
    p: &Path,
    name: &str,
    is_dir: bool,
    depth: usize,
    filter: DirFilter,
) -> bool {
    if matches!(
        name,
        ".git"
            | ".autocrank-worktrees"
            | ".lake"
            | "__pycache__"
            | ".venv"
            | ".direnv"
            | "node_modules"
    ) {
        return true;
    }
    if is_dir {
        if filter == DirFilter::Manuscripts && depth == 1 && name == "gerby" {
            return true;
        }
        if matches!(filter, DirFilter::LeanBuildTree | DirFilter::LeanOnly)
            && matches!(name, "target" | "build")
        {
            return true;
        }
        return false;
    }
    name.ends_with(".synctex.gz")
        || matches!(
            p.extension().and_then(|e| e.to_str()),
            Some("log" | "toc" | "out" | "bbl" | "blg" | "fls" | "fdb_latexmk")
        )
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
        // Use `symlink_metadata` so directory symlinks (including cycles) are hashed
        // as metadata without recursing into their targets.
        if let Ok(md) = fs::symlink_metadata(&p) {
            let ft = md.file_type();
            if should_skip_fingerprint_entry(&p, name, ft.is_dir(), depth, filter) {
                continue;
            }
            if ft.is_dir() {
                if matches!(
                    filter,
                    DirFilter::All | DirFilter::Manuscripts | DirFilter::LeanBuildTree
                ) {
                    name.hash(hasher);
                }
                hash_dir_metadata(&p, depth + 1, filter, hasher);
            } else {
                let keep = match filter {
                    DirFilter::All | DirFilter::Manuscripts | DirFilter::LeanBuildTree => true,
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
                    if matches!(
                        filter,
                        DirFilter::All | DirFilter::Manuscripts | DirFilter::LeanBuildTree
                    ) {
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
        "flake.nix",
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
    if let Some(user_ms_fmt) = crate::manuscript::format::user_manuscript_format_path()
        && let Ok(md) = fs::symlink_metadata(&user_ms_fmt)
    {
        "user-manuscript-fmt:".hash(&mut hasher);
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
    for (sub, filter) in [
        ("threads", DirFilter::All),
        ("formal", DirFilter::LeanBuildTree),
        ("manuscripts", DirFilter::Manuscripts),
        ("library/excerpts", DirFilter::All),
        ("library/transcripts", DirFilter::All),
        (".evidence", DirFilter::All),
        (".ledger/runs", DirFilter::All),
    ] {
        hash_dir_metadata(&root.join(sub), 0, filter, &mut hasher);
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
        hash_dir_metadata(dir, 0, DirFilter::LeanBuildTree, &mut hasher);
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
                if md.file_type().is_symlink() {
                    // Follow `--symlink` leaf PDF blobs so external target edits, replacements, or
                    // deletions invalidate cached PDF/detail views without recursing into symlinked dirs.
                    match fs::metadata(&p) {
                        Ok(target_md) if target_md.is_file() => {
                            "symlink-target:".hash(&mut hasher);
                            hash_file_metadata(&target_md, &mut hasher);
                        }
                        Ok(_) => "symlink-nonfile".hash(&mut hasher),
                        Err(_) => "symlink-dangling".hash(&mut hasher),
                    }
                } else if md.file_type().is_dir() {
                    hash_dir_metadata(&p, 1, DirFilter::TexOnly, &mut hasher);
                }
            }
        }
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fingerprint_and_conflict_scan_cover_target_slugs_aux_flake_and_symlink_pdfs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("threads/target/cards")).unwrap();
        fs::create_dir_all(root.join("manuscripts/p1/gerby")).unwrap();
        fs::create_dir_all(root.join("library/blobs")).unwrap();
        fs::write(root.join("threads/target/cards/c1.md"), "Initial\n").unwrap();
        fs::write(
            root.join("manuscripts/p1/paper.aux"),
            "\\newlabel{a}{{1}{1}}\n",
        )
        .unwrap();
        fs::write(root.join("flake.nix"), "{ }\n").unwrap();

        let ext = tempfile::tempdir().unwrap();
        let ext_pdf = ext.path().join("paper.pdf");
        fs::write(&ext_pdf, b"%PDF-1.4\n1\n").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&ext_pdf, root.join("library/blobs/p1.pdf")).unwrap();

        let fp0 = workspace_fingerprint(root);

        // Editing a card inside a thread named `target` MUST flip the fingerprint.
        fs::write(
            root.join("threads/target/cards/c1.md"),
            "<<<<<<< HEAD\nA\n=======\nB\n>>>>>>> other\n",
        )
        .unwrap();
        let fp1 = workspace_fingerprint(root);
        assert_ne!(fp1, fp0, "thread named `target` must not be ignored");
        let conflicts = crate::merge::scan_workspace_conflict_markers(root);
        assert!(
            conflicts.iter().any(|p| p == "threads/target/cards/c1.md"),
            "conflict scanner must inspect threads/target/: {conflicts:?}"
        );

        // Editing `paper.aux` MUST flip the fingerprint (pdf_anchors depends on it).
        fs::write(
            root.join("manuscripts/p1/paper.aux"),
            "\\newlabel{a}{{2}{2}}\n",
        )
        .unwrap();
        let fp2 = workspace_fingerprint(root);
        assert_ne!(fp2, fp1, "paper.aux edits must flip fingerprint");

        // Editing `flake.nix` MUST flip the fingerprint.
        fs::write(root.join("flake.nix"), "{ description = \"x\"; }\n").unwrap();
        let fp3 = workspace_fingerprint(root);
        assert_ne!(fp3, fp2, "flake.nix edits must flip fingerprint");

        // Editing generated `manuscripts/p1/gerby/` output must NOT flip the fingerprint.
        fs::write(root.join("manuscripts/p1/gerby/out.tex"), "gen\n").unwrap();
        assert_eq!(workspace_fingerprint(root), fp3);

        // Editing the external target of a `--symlink` PDF MUST flip the fingerprint.
        #[cfg(unix)]
        {
            fs::write(&ext_pdf, b"%PDF-1.4\nupdated-longer-payload\n").unwrap();
            let fp4 = workspace_fingerprint(root);
            assert_ne!(fp4, fp3, "--symlink PDF target edits must flip fingerprint");
        }
    }
}
