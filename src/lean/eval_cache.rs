use super::{
    LeanImportClosure, MAX_LEAN_LOCAL_IMPORTS, compute_lean_closure_hash,
    expand_lakefile_candidates_on_disk, is_valid_lean_decl_name, module_derived_root,
    module_to_rel_lean, resolve_lean_workdir, workspace_rel_path,
};
use crate::fsutil::{
    MAX_WORKSPACE_TEXT_FILE_BYTES, read_regular_file_bounded, safe_join, sha256_bytes,
};
use crate::model::{CheckKind, CheckSpec};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

fn is_header_or_decl_kw(t: &str) -> bool {
    matches!(
        t,
        "prelude"
            | "module"
            | "public"
            | "private"
            | "meta"
            | "import"
            | "namespace"
            | "section"
            | "mutual"
            | "open"
            | "set_option"
            | "universe"
            | "variable"
            | "theorem"
            | "lemma"
            | "def"
            | "abbrev"
            | "structure"
            | "class"
            | "inductive"
            | "instance"
            | "axiom"
            | "opaque"
            | "noncomputable"
            | "protected"
            | "macro"
            | "syntax"
            | "elab"
            | "notation"
    )
}

/// Read the next comment-free whitespace-delimited token from the Lean file header, tracking the
/// 0-based line index of its start. Returns `None` at EOF.
/// Handles `-- ...` line comments and nested `/- ... -/` block comments without allocating or
/// scanning past the header.
fn next_header_token<'a>(
    src: &'a str,
    i: &mut usize,
    line: &mut usize,
) -> Option<(usize, &'a str)> {
    let bytes = src.as_bytes();
    let n = bytes.len();

    // Skip whitespace and comments
    loop {
        while *i < n && bytes[*i].is_ascii_whitespace() {
            if bytes[*i] == b'\n' {
                *line += 1;
            }
            *i += 1;
        }
        if *i + 1 < n && bytes[*i] == b'-' && bytes[*i + 1] == b'-' {
            *i += 2;
            while *i < n && bytes[*i] != b'\n' {
                *i += 1;
            }
            continue;
        }
        if *i + 1 < n && bytes[*i] == b'/' && bytes[*i + 1] == b'-' {
            let mut depth = 1usize;
            *i += 2;
            while *i < n && depth > 0 {
                if *i + 1 < n && bytes[*i] == b'/' && bytes[*i + 1] == b'-' {
                    depth += 1;
                    *i += 2;
                } else if *i + 1 < n && bytes[*i] == b'-' && bytes[*i + 1] == b'/' {
                    depth -= 1;
                    *i += 2;
                } else {
                    if bytes[*i] == b'\n' {
                        *line += 1;
                    }
                    *i += 1;
                }
            }
            continue;
        }
        break;
    }

    if *i >= n {
        return None;
    }

    let tok_line = *line;
    let start = *i;
    let mut in_guillemet = false;
    while *i < n {
        let Some(ch) = src[*i..].chars().next() else {
            break;
        };
        if in_guillemet {
            if ch == '\n' {
                *line += 1;
            }
            if ch == '»' {
                in_guillemet = false;
            }
            *i += ch.len_utf8();
            continue;
        }
        if ch == '«' {
            in_guillemet = true;
            *i += ch.len_utf8();
            continue;
        }
        if bytes[*i].is_ascii_whitespace() {
            break;
        }
        if *i + 1 < n
            && ((bytes[*i] == b'-' && bytes[*i + 1] == b'-')
                || (bytes[*i] == b'/' && bytes[*i + 1] == b'-'))
        {
            break;
        }
        *i += ch.len_utf8();
    }
    Some((tok_line, &src[start..*i]))
}

/// Fast header-only Lean 4 `import` parser: stops at the first non-header token without
/// stripping comments from or tokenizing the rest of the file.
pub(super) fn parse_lean_imports_fast<'a>(src: &'a str) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    let mut i = 0usize;
    let mut line = 0usize;
    let mut peeked: Option<(usize, &'a str)> = None;

    let mut next_tok = |peeked: &mut Option<(usize, &'a str)>| -> Option<(usize, &'a str)> {
        if let Some(t) = peeked.take() {
            return Some(t);
        }
        next_header_token(src, &mut i, &mut line)
    };

    while let Some((tok_line, raw_tok)) = next_tok(&mut peeked) {
        let tok = raw_tok.trim_end_matches(';');
        if matches!(tok, "prelude" | "module") {
            continue;
        }

        // Optional Lean 4.22+ module import modifiers (`public` / `private` / `meta`) before `import`
        let mut cur = (tok_line, raw_tok);
        while matches!(cur.1.trim_end_matches(';'), "public" | "private" | "meta") {
            let Some(n) = next_tok(&mut peeked) else {
                return out;
            };
            cur = n;
        }

        if cur.1 == "import" {
            let Some(mut after) = next_tok(&mut peeked) else {
                break;
            };
            if after.1 == "all" {
                let Some(n) = next_tok(&mut peeked) else {
                    break;
                };
                after = n;
            }
            let (first_line, first_raw) = after;
            let first_mod = first_raw.trim_end_matches(';');
            if is_valid_lean_decl_name(first_mod) && !is_header_or_decl_kw(first_mod) {
                if seen.insert(first_mod.to_string()) {
                    out.push(first_mod.to_string());
                }
                if !first_raw.ends_with(';') {
                    while let Some(next_item) = next_tok(&mut peeked) {
                        if next_item.0 != first_line {
                            peeked = Some(next_item);
                            break;
                        }
                        let raw_next = next_item.1;
                        let cand = raw_next.trim_end_matches(';');
                        if is_header_or_decl_kw(cand) || !is_valid_lean_decl_name(cand) {
                            peeked = Some(next_item);
                            break;
                        }
                        if seen.insert(cand.to_string()) {
                            out.push(cand.to_string());
                        }
                        if raw_next.ends_with(';') {
                            break;
                        }
                    }
                }
                continue;
            }
            break;
        }

        // Non-import header terminator (e.g. `namespace`, `theorem`, `def`, `open`).
        break;
    }

    out
}

#[derive(Clone)]
struct CachedLeanFile {
    sha256: String,
    imports: Vec<String>,
}

/// Per-evaluation cache for Lean import closures and check-file SHA-256 hashes.
/// Avoids repeating disk reads, `canonicalize()`, `lakefile` parsing, and transitive import
/// crawls across hundreds of cards in a workspace evaluation or static export.
type DirectLocalDepsMap = HashMap<(Vec<PathBuf>, PathBuf), Vec<(PathBuf, String)>>;

#[derive(Default)]
pub struct LeanEvalCache {
    ws_canon_by_root: HashMap<PathBuf, Option<PathBuf>>,
    workdir_by_parent: HashMap<(PathBuf, PathBuf), PathBuf>,
    lakefile_roots_by_workdir: HashMap<PathBuf, (bool, bool, Vec<PathBuf>)>,
    non_lean_sha: HashMap<PathBuf, Option<String>>,
    lean_files: HashMap<PathBuf, Option<CachedLeanFile>>,
    module_probe: HashMap<(PathBuf, String), Option<(PathBuf, String)>>,
    direct_local_deps: DirectLocalDepsMap,
    closures: HashMap<(PathBuf, Option<String>), LeanImportClosure>,
}

impl LeanEvalCache {
    fn ws_canon(&mut self, ws_root: &Path) -> Option<PathBuf> {
        if let Some(cached) = self.ws_canon_by_root.get(ws_root) {
            return cached.clone();
        }
        let canon = ws_root.canonicalize().ok();
        self.ws_canon_by_root
            .insert(ws_root.to_path_buf(), canon.clone());
        canon
    }

    fn source_roots(
        &mut self,
        ws_root: &Path,
        ws_canon: &Path,
        thread_dir: &Path,
        main_canon: &Path,
        module: Option<&str>,
    ) -> (Vec<PathBuf>, bool) {
        let parent_key = main_canon
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| thread_dir.to_path_buf());
        let wd_key = (thread_dir.to_path_buf(), parent_key.clone());
        let workdir = if let Some(wd) = self.workdir_by_parent.get(&wd_key) {
            wd.clone()
        } else {
            let wd = resolve_lean_workdir(ws_root, thread_dir, main_canon);
            self.workdir_by_parent.insert(wd_key, wd.clone());
            wd
        };

        let (has_lakefile, lake_truncated, base_roots) =
            if let Some(entry) = self.lakefile_roots_by_workdir.get(&workdir) {
                entry.clone()
            } else {
                let has_lf = workdir.join("lakefile.toml").is_file()
                    || workdir.join("lakefile.lean").is_file();
                let mut candidates = Vec::new();
                let truncated = if has_lf {
                    expand_lakefile_candidates_on_disk(ws_canon, &workdir, &mut candidates)
                } else {
                    false
                };
                candidates.push(workdir.clone());
                let mut resolved = Vec::new();
                let mut seen = BTreeSet::new();
                for cand in candidates {
                    if let Ok(c) = cand.canonicalize()
                        && c.is_dir()
                        && c.starts_with(ws_canon)
                        && seen.insert(c.clone())
                    {
                        resolved.push(c);
                    }
                }
                self.lakefile_roots_by_workdir
                    .insert(workdir.clone(), (has_lf, truncated, resolved.clone()));
                (has_lf, truncated, resolved)
            };

        let mut roots = Vec::with_capacity(base_roots.len() + 2);
        let mut seen = BTreeSet::new();
        if let Some(mod_root) = module_derived_root(main_canon, module)
            && let Ok(c) = mod_root.canonicalize()
            && c.is_dir()
            && c.starts_with(ws_canon)
            && seen.insert(c.clone())
        {
            roots.push(c);
        }
        for r in base_roots {
            if seen.insert(r.clone()) {
                roots.push(r);
            }
        }
        if !has_lakefile
            && let Ok(c) = parent_key.canonicalize()
            && c.is_dir()
            && c.starts_with(ws_canon)
            && seen.insert(c.clone())
        {
            roots.push(c);
        }
        (roots, lake_truncated)
    }

    fn lean_file_info(&mut self, canon_path: &Path) -> Option<CachedLeanFile> {
        if let Some(entry) = self.lean_files.get(canon_path) {
            return entry.clone();
        }
        let info = read_regular_file_bounded(canon_path, MAX_WORKSPACE_TEXT_FILE_BYTES)
            .ok()
            .map(|bytes| {
                let sha256 = sha256_bytes(&bytes);
                let imports = std::str::from_utf8(&bytes)
                    .map(parse_lean_imports_fast)
                    .unwrap_or_default();
                CachedLeanFile { sha256, imports }
            });
        self.lean_files
            .insert(canon_path.to_path_buf(), info.clone());
        info
    }

    fn non_lean_file_sha(&mut self, path: &Path) -> Option<String> {
        if let Some(entry) = self.non_lean_sha.get(path) {
            return entry.clone();
        }
        let sha = read_regular_file_bounded(path, MAX_WORKSPACE_TEXT_FILE_BYTES)
            .ok()
            .map(|b| sha256_bytes(&b));
        self.non_lean_sha.insert(path.to_path_buf(), sha.clone());
        sha
    }

    fn probe_module_under_root(
        &mut self,
        ws_canon: &Path,
        root: &Path,
        imp_mod: &str,
        rel_lean: &Path,
    ) -> Option<(PathBuf, String)> {
        let key = (root.to_path_buf(), imp_mod.to_string());
        if let Some(entry) = self.module_probe.get(&key) {
            return entry.clone();
        }
        let cand = root.join(rel_lean);
        let found =
            if cand.is_file() {
                cand.canonicalize().ok().and_then(|cand_c| {
                    if !cand_c.starts_with(ws_canon) {
                        return None;
                    }
                    if cand_c.strip_prefix(ws_canon).ok().is_some_and(|r| {
                        r.components().any(|c| c.as_os_str() == OsStr::new(".lake"))
                    }) {
                        return None;
                    }
                    workspace_rel_path(ws_canon, &cand_c).map(|ws_rel| (cand_c, ws_rel))
                })
            } else {
                None
            };
        self.module_probe.insert(key, found.clone());
        found
    }

    fn direct_local_imports(
        &mut self,
        ws_canon: &Path,
        roots: &[PathBuf],
        file_canon: &Path,
    ) -> Vec<(PathBuf, String)> {
        let key = (roots.to_vec(), file_canon.to_path_buf());
        if let Some(cached) = self.direct_local_deps.get(&key) {
            return cached.clone();
        }
        let mut out = Vec::new();
        if let Some(info) = self.lean_file_info(file_canon) {
            for imp_mod in info.imports {
                let Some(rel_lean) = module_to_rel_lean(&imp_mod) else {
                    continue;
                };
                for root in roots {
                    if let Some(hit) =
                        self.probe_module_under_root(ws_canon, root, &imp_mod, &rel_lean)
                    {
                        out.push(hit);
                        break;
                    }
                }
            }
        }
        self.direct_local_deps.insert(key, out.clone());
        out
    }

    /// Cached equivalent of `resolve_local_lean_imports`.
    pub fn resolve_local_lean_imports(
        &mut self,
        ws_root: &Path,
        thread_dir: &Path,
        check_path: &Path,
        module: Option<&str>,
    ) -> LeanImportClosure {
        let Some(ws_canon) = self.ws_canon(ws_root) else {
            return LeanImportClosure::default();
        };
        let Ok(main_canon) = check_path.canonicalize() else {
            return LeanImportClosure::default();
        };
        if !main_canon.is_file() || !main_canon.starts_with(&ws_canon) {
            return LeanImportClosure::default();
        }
        let cache_key = (main_canon.clone(), module.map(str::to_string));
        if let Some(cached) = self.closures.get(&cache_key) {
            return cached.clone();
        }

        let (roots, lake_truncated) =
            self.source_roots(ws_root, &ws_canon, thread_dir, &main_canon, module);
        if roots.is_empty() {
            let empty = LeanImportClosure {
                truncated: lake_truncated,
                ..Default::default()
            };
            self.closures.insert(cache_key, empty.clone());
            return empty;
        }

        let mut out = LeanImportClosure {
            truncated: lake_truncated,
            ..Default::default()
        };
        let mut visited: BTreeSet<PathBuf> = BTreeSet::new();
        visited.insert(main_canon.clone());
        let mut queue: VecDeque<PathBuf> = VecDeque::new();
        queue.push_back(main_canon);

        while let Some(cur) = queue.pop_front() {
            for (cand_c, ws_rel) in self.direct_local_imports(&ws_canon, &roots, &cur) {
                if !visited.insert(cand_c.clone()) {
                    continue;
                }
                if out.imports.len() >= MAX_LEAN_LOCAL_IMPORTS {
                    out.truncated = true;
                    out.import_paths.sort();
                    self.closures.insert(cache_key, out.clone());
                    return out;
                }
                if let Some(dep_info) = self.lean_file_info(&cand_c) {
                    out.imports.insert(ws_rel, dep_info.sha256);
                    out.import_paths.push(cand_c.clone());
                    queue.push_back(cand_c);
                }
            }
        }

        out.import_paths.sort();
        self.closures.insert(cache_key, out.clone());
        out
    }

    /// Cached equivalent of `compute_check_file_hash_and_imports`.
    pub fn compute_check_file_hash_and_imports(
        &mut self,
        ws_root: &Path,
        thread_dir: &Path,
        spec: &CheckSpec,
    ) -> Option<(String, BTreeMap<String, String>)> {
        let check_path = safe_join(thread_dir, &spec.path).ok()?;
        if !check_path.is_file() {
            return None;
        }
        if spec.kind != CheckKind::FormalProof {
            let sha = self.non_lean_file_sha(&check_path)?;
            return Some((sha, BTreeMap::new()));
        }
        let main_canon = check_path.canonicalize().ok()?;
        let main_sha = self.lean_file_info(&main_canon)?.sha256;
        let closure = self.resolve_local_lean_imports(
            ws_root,
            thread_dir,
            &main_canon,
            spec.module.as_deref(),
        );
        let digest = compute_lean_closure_hash(&main_sha, &closure.imports);
        Some((digest, closure.imports))
    }

    /// Cached equivalent of `compute_check_file_hash`.
    pub fn compute_check_file_hash(
        &mut self,
        ws_root: &Path,
        thread_dir: &Path,
        spec: &CheckSpec,
    ) -> Option<String> {
        self.compute_check_file_hash_and_imports(ws_root, thread_dir, spec)
            .map(|(h, _)| h)
    }
}

fn has_lakefile(dir: &Path) -> bool {
    dir.join("lakefile.toml").is_file() || dir.join("lakefile.lean").is_file()
}

/// Collect Lake source roots outside the standard fingerprinted workspace subtrees (`threads/`,
/// `formal/`, `manuscripts/`, `library/`, `.evidence/`, `.ledger/`) from root, `formal/`, and
/// thread `lakefile.toml` / `lakefile.lean` configurations.
///
/// Returns `(scan_ws_root_lean, extra_subdirs)` where `scan_ws_root_lean` is true if any lakefile
/// uses the workspace root itself as a Lean source root, and `extra_subdirs` is a sorted list of
/// non-overlapping canonical directories strictly inside `ws_root`.
pub(crate) fn extra_lean_fingerprint_roots(ws_root: &Path) -> (bool, Vec<PathBuf>) {
    let mut workdirs: Vec<PathBuf> = Vec::new();
    if has_lakefile(ws_root) {
        workdirs.push(ws_root.to_path_buf());
    }
    let root_formal = ws_root.join("formal");
    if has_lakefile(&root_formal) {
        workdirs.push(root_formal);
    }
    let threads_dir = ws_root.join("threads");
    if let Ok(entries) = fs::read_dir(&threads_dir) {
        let mut tdirs: Vec<PathBuf> = entries
            .filter_map(|e| {
                let e = e.ok()?;
                let ft = e.file_type().ok()?;
                ft.is_dir().then(|| e.path())
            })
            .collect();
        tdirs.sort();
        for td in tdirs {
            if has_lakefile(&td) {
                workdirs.push(td.clone());
            }
            let tf = td.join("formal");
            if has_lakefile(&tf) {
                workdirs.push(tf);
            }
        }
    }
    if workdirs.is_empty() {
        return (false, Vec::new());
    }
    let Ok(ws_canon) = ws_root.canonicalize() else {
        return (false, Vec::new());
    };
    let covered: Vec<PathBuf> = [
        "threads",
        "formal",
        "manuscripts",
        "library",
        ".evidence",
        ".ledger",
    ]
    .into_iter()
    .map(|sub| ws_canon.join(sub))
    .collect();

    let mut scan_ws_root_lean = false;
    let mut raw_dirs: BTreeSet<PathBuf> = BTreeSet::new();
    for wd in workdirs {
        for root_dir in super::lake_source_roots_for_workdir(ws_root, &wd) {
            if root_dir == ws_canon {
                scan_ws_root_lean = true;
            } else if !covered.iter().any(|c| root_dir.starts_with(c)) {
                raw_dirs.insert(root_dir);
            }
        }
    }

    // Deduplicate nested subdirs (e.g. keep `shared_pkg/` without re-walking `shared_pkg/src/`).
    let mut extra_subdirs: Vec<PathBuf> = Vec::new();
    for dir in raw_dirs {
        if !extra_subdirs.iter().any(|parent| dir.starts_with(parent)) {
            extra_subdirs.push(dir);
        }
    }
    (scan_ws_root_lean, extra_subdirs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::workspace_fingerprint;

    #[test]
    fn workspace_fingerprint_tracks_custom_root_and_required_lean_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("threads/t1/cards")).unwrap();
        fs::create_dir_all(root.join("MyLib")).unwrap();
        fs::create_dir_all(root.join("shared_pkg/src")).unwrap();
        fs::create_dir_all(root.join(".lake/build")).unwrap();
        fs::write(root.join("project.toml"), "name = \"lean-fp\"\n").unwrap();
        fs::write(
            root.join("lakefile.toml"),
            "name = \"proj\"\n\n[[lean_lib]]\nname = \"MyLib\"\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/lakefile.toml"),
            "name = \"t1\"\n\n[[require]]\nname = \"shared_pkg\"\npath = \"../../shared_pkg\"\n",
        )
        .unwrap();
        fs::write(
            root.join("shared_pkg/lakefile.toml"),
            "name = \"shared_pkg\"\nsrcDir = \"src\"\n",
        )
        .unwrap();
        fs::write(root.join("MyLib/Helper.lean"), "def h : Nat := 1\n").unwrap();
        fs::write(root.join("shared_pkg/src/Core.lean"), "def c : Nat := 1\n").unwrap();
        fs::write(root.join("README.md"), "initial\n").unwrap();

        let fp0 = workspace_fingerprint(root);

        // Unrelated root README.md and `.lake/` build outputs must NOT flip the fingerprint.
        fs::write(root.join("README.md"), "edited prose\n").unwrap();
        fs::write(root.join(".lake/build/out.olean"), "bytes").unwrap();
        assert_eq!(workspace_fingerprint(root), fp0);

        // Editing a custom root Lean file (`MyLib/Helper.lean`) MUST flip the fingerprint.
        fs::write(root.join("MyLib/Helper.lean"), "def h : Nat := 222\n").unwrap();
        let fp1 = workspace_fingerprint(root);
        assert_ne!(fp1, fp0);

        // Editing a `[[require]]` local package Lean file (`shared_pkg/src/Core.lean`) MUST flip it.
        fs::write(
            root.join("shared_pkg/src/Core.lean"),
            "def c : Nat := 9999\n",
        )
        .unwrap();
        let fp2 = workspace_fingerprint(root);
        assert_ne!(fp2, fp1);
    }
}
