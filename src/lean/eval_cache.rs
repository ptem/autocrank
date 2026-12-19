use super::{
    LeanImportClosure, MAX_LEAN_LOCAL_IMPORTS, compute_lean_closure_hash,
    expand_lakefile_candidates_on_disk, is_valid_lean_decl_name, module_derived_root,
    module_to_rel_lean, resolve_lean_workdir, workspace_rel_path,
};
use crate::merkle::sha256_bytes;
use crate::model::{CheckKind, CheckSpec};
use crate::workspace::safe_join;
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
    while *i < n {
        if bytes[*i].is_ascii_whitespace() {
            break;
        }
        if *i + 1 < n
            && ((bytes[*i] == b'-' && bytes[*i + 1] == b'-')
                || (bytes[*i] == b'/' && bytes[*i + 1] == b'-'))
        {
            break;
        }
        let ch_len = src[*i..].chars().next().map_or(1, char::len_utf8);
        *i += ch_len;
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
    lakefile_roots_by_workdir: HashMap<PathBuf, (bool, Vec<PathBuf>)>,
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
    ) -> Vec<PathBuf> {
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

        let (has_lakefile, base_roots) =
            if let Some(entry) = self.lakefile_roots_by_workdir.get(&workdir) {
                entry.clone()
            } else {
                let has_lf = workdir.join("lakefile.toml").is_file()
                    || workdir.join("lakefile.lean").is_file();
                let mut candidates = Vec::new();
                if has_lf {
                    expand_lakefile_candidates_on_disk(ws_canon, &workdir, &mut candidates);
                }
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
                    .insert(workdir.clone(), (has_lf, resolved.clone()));
                (has_lf, resolved)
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
        roots
    }

    fn lean_file_info(&mut self, canon_path: &Path) -> Option<CachedLeanFile> {
        if let Some(entry) = self.lean_files.get(canon_path) {
            return entry.clone();
        }
        let info = fs::read(canon_path).ok().map(|bytes| {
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
        let sha = fs::read(path).ok().map(|b| sha256_bytes(&b));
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

        let roots = self.source_roots(ws_root, &ws_canon, thread_dir, &main_canon, module);
        if roots.is_empty() {
            let empty = LeanImportClosure::default();
            self.closures.insert(cache_key, empty.clone());
            return empty;
        }

        let mut out = LeanImportClosure::default();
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
