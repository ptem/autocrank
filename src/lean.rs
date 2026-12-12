use crate::merkle::{CardKey, parse_card_ref, sha256_file};
use crate::model::{CardKind, CheckKind, CheckSpec, ClaimDoc, Lifecycle};
use crate::workspace::{ThreadData, Workspace, git_show_workspace_file, safe_join};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::ffi::OsStr;
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const MAX_LEAN_LOCAL_IMPORTS: usize = 256;
pub const STANDARD_LEAN_AXIOMS: &[&str] = &["propext", "Classical.choice", "Quot.sound"];

#[derive(Debug, Clone, Default)]
pub struct LeanImportClosure {
    /// Sorted map of canonical workspace-relative path (`/`-normalized) -> SHA-256 hex
    /// for every transitive local `.lean` import (excluding the main `check_path` itself).
    pub imports: BTreeMap<String, String>,
    /// Canonical filesystem paths of resolved imports in deterministic order.
    pub import_paths: Vec<PathBuf>,
    /// True when the BFS hit `MAX_LEAN_LOCAL_IMPORTS`.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeanDeclLocation {
    pub fqn: String,
    pub short_name: String,
    pub kind: String,
    /// 1-based line number in the `.lean` source file.
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeanDeclOwner {
    pub thread: String,
    pub card_id: String,
    pub card_title: String,
    pub card_kind: CardKind,
    /// Canonical workspace-relative path (`/`-normalized), if the bound file exists inside workspace.
    pub ws_rel_file: Option<String>,
    /// 1-based line number where the declaration appears in `ws_rel_file`, if located.
    pub line: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeanAdvisory {
    pub card: String,
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct LeanDeclIndex {
    /// Lean FQN -> owning active cards (sorted deterministically by thread/card).
    pub by_decl: BTreeMap<String, Vec<LeanDeclOwner>>,
    /// Workspace-relative `.lean` path -> `(fqn, owner)` list.
    pub by_file: BTreeMap<String, Vec<(String, LeanDeclOwner)>>,
}

/// Normalize a path inside `ws_root` into a canonical `/` separated workspace-relative string.
pub fn workspace_rel_path(ws_root: &Path, abs_path: &Path) -> Option<String> {
    let root_c = ws_root.canonicalize().ok()?;
    let path_c = abs_path.canonicalize().ok()?;
    let rel = path_c.strip_prefix(&root_c).ok()?;
    let parts: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// Validate a Lean declaration identifier stored in `frontmatter.lean_decls`.
/// Permits Unicode letters/digits (e.g. `λ₁`, `L₂`), `_`, `'`, `.`, and `«...»` guillemet segments,
/// while rejecting empty segments, whitespace, and control characters.
pub fn is_valid_lean_decl_name(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let mut in_guillemet = false;
    let mut seg_len = 0usize;
    for ch in trimmed.chars() {
        if ch.is_control() {
            return false;
        }
        if in_guillemet {
            if ch == '»' {
                in_guillemet = false;
            }
            seg_len += 1;
            continue;
        }
        if ch == '«' {
            in_guillemet = true;
            seg_len += 1;
            continue;
        }
        if ch == '.' {
            if seg_len == 0 {
                return false;
            }
            seg_len = 0;
            continue;
        }
        if ch.is_whitespace() || matches!(ch, ':' | '(' | ')' | '[' | ']' | '{' | '}' | '"') {
            return false;
        }
        seg_len += 1;
    }
    !in_guillemet && seg_len > 0
}

fn is_lean_ident_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '\'' | '!' | '?')
}

/// Strip Lean 4 `-- ...` line comments and nested `/- ... -/` block comments while preserving
/// exact newline counts, string literals (with UTF-8-safe escapes and nested `!"..."` `{...}`
/// interpolations), Lean `r#"..."#` raw strings, char literals (`'"'`, `'\n'`), and `«...»`
/// guillemet identifiers.
pub fn strip_lean_comments(src: &str) -> String {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum StrFrame {
        Plain,
        /// Interpolated string (`s!"..."`, `m!"..."`, `!"..."`).
        /// `brace_depth == 0` means inside literal string text; `brace_depth > 0` means inside
        /// an interpolated `{ ... }` Lean expression where code, comments, nested strings, and
        /// nested `{ ... }` blocks are active until `brace_depth` returns to `0`.
        Interp {
            brace_depth: usize,
        },
    }

    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    let mut block_depth = 0usize;
    let mut str_stack: Vec<StrFrame> = Vec::new();
    let mut in_guillemet = false;
    let mut raw_str_hashes: Option<usize> = None;
    let mut prev_ident_char = false;

    while i < bytes.len() {
        if block_depth > 0 {
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'-' {
                block_depth += 1;
                i += 2;
            } else if i + 1 < bytes.len() && bytes[i] == b'-' && bytes[i + 1] == b'/' {
                block_depth -= 1;
                i += 2;
                out.push(' ');
            } else {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            prev_ident_char = false;
            continue;
        }

        if let Some(hashes) = raw_str_hashes {
            let Some(ch) = src[i..].chars().next() else {
                break;
            };
            if ch == '"' {
                let mut k = 0usize;
                while i + 1 + k < bytes.len() && bytes[i + 1 + k] == b'#' && k < hashes {
                    k += 1;
                }
                out.push('"');
                for _ in 0..k {
                    out.push('#');
                }
                i += 1 + k;
                if k == hashes {
                    raw_str_hashes = None;
                }
                prev_ident_char = false;
                continue;
            }
            out.push(ch);
            i += ch.len_utf8();
            prev_ident_char = false;
            continue;
        }

        if in_guillemet {
            let Some(ch) = src[i..].chars().next() else {
                break;
            };
            out.push(ch);
            i += ch.len_utf8();
            if ch == '»' {
                in_guillemet = false;
                prev_ident_char = true;
            }
            continue;
        }

        let in_str_text = matches!(
            str_stack.last(),
            Some(StrFrame::Plain | StrFrame::Interp { brace_depth: 0 })
        );
        if in_str_text {
            let Some(ch) = src[i..].chars().next() else {
                break;
            };
            if ch == '\\' {
                out.push('\\');
                i += 1;
                if let Some(esc) = src[i..].chars().next() {
                    out.push(esc);
                    i += esc.len_utf8();
                }
                prev_ident_char = false;
                continue;
            }
            if ch == '{'
                && let Some(StrFrame::Interp { brace_depth }) = str_stack.last_mut()
                && *brace_depth == 0
            {
                *brace_depth = 1;
                out.push('{');
                i += 1;
                prev_ident_char = false;
                continue;
            }
            out.push(ch);
            i += ch.len_utf8();
            if ch == '"' {
                str_stack.pop();
            }
            prev_ident_char = false;
            continue;
        }

        let Some(ch) = src[i..].chars().next() else {
            break;
        };

        // Inside an interpolated `{ ... }` code expression: track nested `{` / `}` braces so the
        // closing `}` returns to the enclosing interpolated string literal.
        if let Some(StrFrame::Interp { brace_depth }) = str_stack.last_mut()
            && *brace_depth > 0
        {
            if ch == '{' {
                *brace_depth += 1;
                out.push('{');
                i += 1;
                prev_ident_char = false;
                continue;
            }
            if ch == '}' {
                *brace_depth -= 1;
                out.push('}');
                i += 1;
                prev_ident_char = false;
                continue;
            }
        }

        // Lean 4 raw string literal: `r#"..."#` (only when `r` is not continuing an identifier)
        if ch == 'r' && !prev_ident_char && i + 2 < bytes.len() && bytes[i + 1] == b'#' {
            let mut k = 0usize;
            while i + 1 + k < bytes.len() && bytes[i + 1 + k] == b'#' {
                k += 1;
            }
            if k > 0 && i + 1 + k < bytes.len() && bytes[i + 1 + k] == b'"' {
                out.push('r');
                for _ in 0..k {
                    out.push('#');
                }
                out.push('"');
                i += 1 + k + 1;
                raw_str_hashes = Some(k);
                prev_ident_char = false;
                continue;
            }
        }

        // Lean 4 char literal (`'a'`, `'"'`, `'\n'`, `'\u{...}'`): only when `'` does NOT follow an ident char (so `x'` primes stay intact)
        if ch == '\'' && !prev_ident_char && i + 2 < bytes.len() {
            let mut j = i + 1;
            if bytes[j] == b'\\' {
                j += 1;
                if let Some(esc) = src[j..].chars().next() {
                    j += esc.len_utf8();
                    // Handle hex/unicode escape bodies like `\x41` or `\u{...}` up to closing `'` on same line
                    while j < bytes.len() && bytes[j] != b'\'' && bytes[j] != b'\n' && j - i <= 16 {
                        let Some(c2) = src[j..].chars().next() else {
                            break;
                        };
                        j += c2.len_utf8();
                    }
                }
            } else if bytes[j] != b'\n'
                && bytes[j] != b'\''
                && let Some(lit) = src[j..].chars().next()
            {
                j += lit.len_utf8();
            }
            if j < bytes.len() && bytes[j] == b'\'' {
                out.push_str(&src[i..=j]);
                i = j + 1;
                prev_ident_char = false;
                continue;
            }
        }

        if ch == '«' {
            in_guillemet = true;
            out.push('«');
            i += ch.len_utf8();
            prev_ident_char = false;
            continue;
        }

        // Lean 4 interpolated string literal (`s!"..."`, `m!"..."`, `f!"..."`, `!"..."`).
        if ch == '!' && i + 1 < bytes.len() && bytes[i + 1] == b'"' {
            str_stack.push(StrFrame::Interp { brace_depth: 0 });
            out.push_str("!\"");
            i += 2;
            prev_ident_char = false;
            continue;
        }

        if ch == '"' {
            str_stack.push(StrFrame::Plain);
            out.push('"');
            i += 1;
            prev_ident_char = false;
            continue;
        }

        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'-' {
            block_depth = 1;
            i += 2;
            prev_ident_char = false;
            continue;
        }

        if i + 1 < bytes.len() && bytes[i] == b'-' && bytes[i + 1] == b'-' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            prev_ident_char = false;
            continue;
        }

        out.push(ch);
        i += ch.len_utf8();
        prev_ident_char = is_lean_ident_char(ch);
    }
    out
}

/// Parse top-of-file Lean 4 `import` statements as a newline-agnostic header token stream
/// (handling multiline `public`/`private`/`meta`/`import`/`all` and multi-module same-line
/// imports), stopping at the first non-header declaration or command.
pub fn parse_lean_imports(src: &str) -> Vec<String> {
    let cleaned = strip_lean_comments(src);
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();

    // Tokenize with 0-based line indices so multiline `public\nimport\n  MyProj.Secret` parses
    // cleanly while same-line `import A B` remains supported and never swallows a following
    // declaration line like `theorem foo`.
    let mut tokens: Vec<(usize, &str)> = Vec::new();
    for (line_idx, line) in cleaned.lines().enumerate() {
        for tok in line.split_whitespace() {
            tokens.push((line_idx, tok));
        }
    }

    let is_header_or_decl_kw = |t: &str| {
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
    };

    let mut idx = 0usize;
    while idx < tokens.len() {
        let tok = tokens[idx].1.trim_end_matches(';');
        if matches!(tok, "prelude" | "module") {
            idx += 1;
            continue;
        }
        // Optional Lean 4.22+ module import modifiers before `import` (may span lines)
        let mod_start = idx;
        while idx < tokens.len()
            && matches!(
                tokens[idx].1.trim_end_matches(';'),
                "public" | "private" | "meta"
            )
        {
            idx += 1;
        }
        if idx < tokens.len() && tokens[idx].1 == "import" {
            idx += 1;
            if idx < tokens.len() && tokens[idx].1 == "all" {
                idx += 1;
            }
            if idx >= tokens.len() {
                break;
            }
            let (first_line, first_raw) = tokens[idx];
            let first_mod = first_raw.trim_end_matches(';');
            if is_valid_lean_decl_name(first_mod) && !is_header_or_decl_kw(first_mod) {
                if seen.insert(first_mod.to_string()) {
                    out.push(first_mod.to_string());
                }
                idx += 1;
                if !first_raw.ends_with(';') {
                    // Consume any additional space-separated module names on the SAME line.
                    while idx < tokens.len() && tokens[idx].0 == first_line {
                        let raw_next = tokens[idx].1;
                        let cand = raw_next.trim_end_matches(';');
                        if is_header_or_decl_kw(cand) || !is_valid_lean_decl_name(cand) {
                            break;
                        }
                        if seen.insert(cand.to_string()) {
                            out.push(cand.to_string());
                        }
                        idx += 1;
                        if raw_next.ends_with(';') {
                            break;
                        }
                    }
                }
                continue;
            }
            break;
        }
        // Not an `import` (e.g., `public theorem ...` after header); header ends here.
        let _ = mod_start;
        break;
    }

    out
}

/// Resolve the Lake project working directory for a `.lean` check (matching `runners.rs`),
/// walking ancestors from `check_path.parent()` up to `ws_root` so nested `formal/lakefile.toml`
/// projects are detected alongside thread-root and workspace-root Lake projects.
pub fn resolve_lean_workdir(ws_root: &Path, thread_dir: &Path, check_path: &Path) -> PathBuf {
    let ws_canon = ws_root.canonicalize().ok();
    let mut cur = check_path.parent().map(Path::to_path_buf);
    while let Some(dir) = cur {
        let within_ws = match (&ws_canon, dir.canonicalize().ok()) {
            (Some(w), Some(d)) => d.starts_with(w),
            _ => dir.starts_with(ws_root),
        };
        if !within_ws {
            break;
        }
        if dir.join("lakefile.lean").is_file() || dir.join("lakefile.toml").is_file() {
            return dir;
        }
        if ws_canon
            .as_ref()
            .is_some_and(|w| dir.canonicalize().ok().as_ref() == Some(w))
            || dir == ws_root
        {
            break;
        }
        cur = dir.parent().map(Path::to_path_buf);
    }
    if thread_dir.join("lakefile.lean").is_file() || thread_dir.join("lakefile.toml").is_file() {
        thread_dir.to_path_buf()
    } else if ws_root.join("lakefile.lean").is_file() || ws_root.join("lakefile.toml").is_file() {
        ws_root.to_path_buf()
    } else {
        check_path.parent().unwrap_or(thread_dir).to_path_buf()
    }
}

fn parse_lakefile_src_dirs_from_texts(
    lakefile_toml: Option<&str>,
    lakefile_lean: Option<&str>,
) -> Vec<PathBuf> {
    let mut rel_dirs: Vec<PathBuf> = Vec::new();
    let mut push_rel = |p: PathBuf| {
        if !p.as_os_str().is_empty() && !rel_dirs.contains(&p) {
            rel_dirs.push(p);
        }
    };

    if let Some(raw) = lakefile_toml
        && let Ok(val) = toml::from_str::<toml::Value>(raw)
    {
        let pkg_src = val
            .get("srcDir")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != ".")
            .map(PathBuf::from);
        if let Some(ref ps) = pkg_src {
            push_rel(ps.clone());
        }
        for key in ["lean_lib", "lean_exe"] {
            if let Some(arr) = val.get(key).and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(lib_src) = item
                        .get("srcDir")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && *s != ".")
                    {
                        let joined = match pkg_src {
                            Some(ref ps) => ps.join(lib_src),
                            None => PathBuf::from(lib_src),
                        };
                        push_rel(joined);
                    }
                }
            }
        }
        // Local path dependencies (`[[require]] path = "..."`)
        if let Some(reqs) = val.get("require").and_then(|v| v.as_array()) {
            for req in reqs {
                if let Some(req_path) = req
                    .get("path")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !Path::new(s).is_absolute())
                {
                    push_rel(PathBuf::from(req_path));
                }
            }
        }
    }

    if let Some(raw) = lakefile_lean {
        let cleaned = strip_lean_comments(raw);
        let mut found_dirs: Vec<String> = Vec::new();
        for line in cleaned.lines() {
            let mut rest = line;
            while let Some(pos) = rest.find("srcDir") {
                rest = &rest[pos + "srcDir".len()..];
                let after = rest.trim_start();
                if let Some(after_assign) = after.strip_prefix(":=") {
                    let after_q = after_assign.trim_start();
                    if let Some(inner) = after_q.strip_prefix('"')
                        && let Some(end_q) = inner.find('"')
                    {
                        let dir = inner[..end_q].trim();
                        if !dir.is_empty() && dir != "." {
                            found_dirs.push(dir.to_string());
                        }
                    }
                }
            }
            // Local Lake path dependency: `require <name> from "<path>"` (excluding `from git "..."`)
            let trimmed = line.trim();
            if let Some(after_req) = trimmed.strip_prefix("require")
                && after_req.starts_with(char::is_whitespace)
                && let Some(from_idx) = after_req.find(" from ")
            {
                let after_from = after_req[from_idx + " from ".len()..].trim_start();
                if let Some(inner) = after_from.strip_prefix('"')
                    && let Some(end_q) = inner.find('"')
                {
                    let req_path = inner[..end_q].trim();
                    if !req_path.is_empty() && !Path::new(req_path).is_absolute() {
                        push_rel(PathBuf::from(req_path));
                    }
                }
            }
        }
        if let Some(first) = found_dirs.first() {
            let pkg = PathBuf::from(first);
            push_rel(pkg.clone());
            for extra in found_dirs.iter().skip(1) {
                push_rel(pkg.join(extra));
                push_rel(PathBuf::from(extra));
            }
        }
    }

    rel_dirs
}

fn expand_lakefile_candidates_on_disk(
    ws_canon: &Path,
    workdir: &Path,
    candidates: &mut Vec<PathBuf>,
) {
    let toml_txt = fs::read_to_string(workdir.join("lakefile.toml")).ok();
    let lean_txt = fs::read_to_string(workdir.join("lakefile.lean")).ok();
    for rel in parse_lakefile_src_dirs_from_texts(toml_txt.as_deref(), lean_txt.as_deref()) {
        let joined = workdir.join(&rel);
        candidates.push(joined.clone());
        // If a local `[[require]]` directory itself has a lakefile, include its configured srcDirs
        // (strictly confined inside `ws_canon`).
        if let Ok(req_canon) = joined.canonicalize()
            && req_canon.is_dir()
            && req_canon.starts_with(ws_canon)
        {
            let sub_toml = fs::read_to_string(req_canon.join("lakefile.toml")).ok();
            let sub_lean = fs::read_to_string(req_canon.join("lakefile.lean")).ok();
            if sub_toml.is_some() || sub_lean.is_some() {
                for sub_rel in
                    parse_lakefile_src_dirs_from_texts(sub_toml.as_deref(), sub_lean.as_deref())
                {
                    candidates.push(req_canon.join(sub_rel));
                }
            }
        }
    }
}

fn module_derived_root(check_path: &Path, module: Option<&str>) -> Option<PathBuf> {
    let mod_name = module?.trim();
    if mod_name.is_empty() {
        return None;
    }
    let segs: Vec<&str> = mod_name.split('.').collect();
    let mut cur = check_path;
    for (idx, seg) in segs.iter().rev().enumerate() {
        let expected = if idx == 0 {
            format!("{seg}.lean")
        } else {
            (*seg).to_string()
        };
        let fname = cur.file_name()?.to_str()?;
        if fname != expected {
            return None;
        }
        cur = cur.parent()?;
    }
    Some(cur.to_path_buf())
}

/// Canonicalized Lake source roots configured by `lakefile.toml` / `lakefile.lean` (plus `workdir`)
/// confined inside `ws_root`, without `module_derived_root` fallback.
pub(crate) fn lake_source_roots_for_workdir(ws_root: &Path, workdir: &Path) -> Vec<PathBuf> {
    let Ok(ws_canon) = ws_root.canonicalize() else {
        return Vec::new();
    };
    let mut candidates: Vec<PathBuf> = Vec::new();
    expand_lakefile_candidates_on_disk(&ws_canon, workdir, &mut candidates);
    candidates.push(workdir.to_path_buf());

    let mut roots: Vec<PathBuf> = Vec::new();
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    for cand in candidates {
        if let Ok(c) = cand.canonicalize()
            && c.is_dir()
            && c.starts_with(&ws_canon)
            && seen.insert(c.clone())
        {
            roots.push(c);
        }
    }
    roots
}

fn resolve_lean_source_roots(
    ws_root: &Path,
    thread_dir: &Path,
    check_path: &Path,
    module: Option<&str>,
) -> Vec<PathBuf> {
    let Ok(ws_canon) = ws_root.canonicalize() else {
        return Vec::new();
    };
    let workdir = resolve_lean_workdir(ws_root, thread_dir, check_path);
    let has_lakefile =
        workdir.join("lakefile.toml").is_file() || workdir.join("lakefile.lean").is_file();

    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(mod_root) = module_derived_root(check_path, module) {
        candidates.push(mod_root);
    }
    if has_lakefile {
        expand_lakefile_candidates_on_disk(&ws_canon, &workdir, &mut candidates);
        candidates.push(workdir.clone());
    } else {
        candidates.push(workdir.clone());
        if let Some(parent) = check_path.parent() {
            candidates.push(parent.to_path_buf());
        }
    }

    let mut roots: Vec<PathBuf> = Vec::new();
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    for cand in candidates {
        if let Ok(c) = cand.canonicalize()
            && c.is_dir()
            && c.starts_with(&ws_canon)
            && seen.insert(c.clone())
        {
            roots.push(c);
        }
    }
    roots
}

fn module_to_rel_lean(module: &str) -> Option<PathBuf> {
    let mut rel = PathBuf::new();
    let segs: Vec<&str> = module.split('.').collect();
    if segs.is_empty() {
        return None;
    }
    for (i, seg) in segs.iter().enumerate() {
        if seg.is_empty() || *seg == "." || *seg == ".." || seg.contains('/') || seg.contains('\\')
        {
            return None;
        }
        if i + 1 == segs.len() {
            rel.push(format!("{seg}.lean"));
        } else {
            rel.push(seg);
        }
    }
    Some(rel)
}

/// Resolve all transitive local `.lean` files imported by `check_path` within `ws_root`.
/// External packages (`Mathlib.*`, `Std.*`, `Init.*`, `Lean.*`) and `.lake/` are skipped.
pub fn resolve_local_lean_imports(
    ws_root: &Path,
    thread_dir: &Path,
    check_path: &Path,
    module: Option<&str>,
) -> LeanImportClosure {
    let mut out = LeanImportClosure::default();
    let Ok(ws_canon) = ws_root.canonicalize() else {
        return out;
    };
    let Ok(main_canon) = check_path.canonicalize() else {
        return out;
    };
    if !main_canon.is_file() || !main_canon.starts_with(&ws_canon) {
        return out;
    }

    let roots = resolve_lean_source_roots(ws_root, thread_dir, &main_canon, module);
    if roots.is_empty() {
        return out;
    }

    let mut visited: BTreeSet<PathBuf> = BTreeSet::new();
    visited.insert(main_canon.clone());
    let mut queue: VecDeque<PathBuf> = VecDeque::new();
    queue.push_back(main_canon);

    while let Some(cur) = queue.pop_front() {
        let Ok(raw) = fs::read_to_string(&cur) else {
            continue;
        };
        for imp_mod in parse_lean_imports(&raw) {
            let Some(rel_lean) = module_to_rel_lean(&imp_mod) else {
                continue;
            };
            for root in &roots {
                let cand = root.join(&rel_lean);
                if !cand.is_file() {
                    continue;
                }
                let Ok(cand_c) = cand.canonicalize() else {
                    continue;
                };
                if !cand_c.starts_with(&ws_canon) {
                    continue;
                }
                // Never descend into `.lake` packages
                if cand_c
                    .strip_prefix(&ws_canon)
                    .ok()
                    .is_some_and(|r| r.components().any(|c| c.as_os_str() == OsStr::new(".lake")))
                {
                    continue;
                }
                if !visited.insert(cand_c.clone()) {
                    break;
                }
                if out.imports.len() >= MAX_LEAN_LOCAL_IMPORTS {
                    out.truncated = true;
                    out.import_paths.sort();
                    return out;
                }
                if let (Some(ws_rel), Some(sha)) =
                    (workspace_rel_path(&ws_canon, &cand_c), sha256_file(&cand_c))
                {
                    out.imports.insert(ws_rel, sha);
                    out.import_paths.push(cand_c.clone());
                    queue.push_back(cand_c);
                }
                break;
            }
        }
    }

    out.import_paths.sort();
    out
}

/// Deterministic check file hash for a `CheckSpec` given `main_sha` and resolved local imports.
/// When `imports` is empty, returns `main_sha` verbatim for 100% compatibility with standalone
/// `.lean` receipts and non-Lean checks.
pub fn compute_lean_closure_hash(main_sha: &str, imports: &BTreeMap<String, String>) -> String {
    if imports.is_empty() {
        return main_sha.to_string();
    }
    let mut h = Sha256::new();
    h.update(b"autocrank-lean-closure-v1\n");
    h.update(format!("MAIN:{main_sha}\n").as_bytes());
    for (rel, sha) in imports {
        h.update(format!("IMP:{rel}:{sha}\n").as_bytes());
    }
    hex::encode(h.finalize())
}

/// Compute the canonical on-disk hash (and local Lean import map, if any) for a bound `CheckSpec`.
/// Returns `None` if `spec.path` is missing or escapes `thread_dir`.
pub fn compute_check_file_hash_and_imports(
    ws_root: &Path,
    thread_dir: &Path,
    spec: &CheckSpec,
) -> Option<(String, BTreeMap<String, String>)> {
    let check_path = safe_join(thread_dir, &spec.path).ok()?;
    if !check_path.is_file() {
        return None;
    }
    let main_sha = sha256_file(&check_path)?;
    if spec.kind != CheckKind::FormalProof {
        return Some((main_sha, BTreeMap::new()));
    }
    let closure =
        resolve_local_lean_imports(ws_root, thread_dir, &check_path, spec.module.as_deref());
    let digest = compute_lean_closure_hash(&main_sha, &closure.imports);
    Some((digest, closure.imports))
}

/// Convenience wrapper returning only the canonical check file hash (closure hash for multi-file
/// `FormalProof` checks, raw `sha256_file` otherwise).
pub fn compute_check_file_hash(
    ws_root: &Path,
    thread_dir: &Path,
    spec: &CheckSpec,
) -> Option<String> {
    compute_check_file_hash_and_imports(ws_root, thread_dir, spec).map(|(h, _)| h)
}

fn normalize_rel_str(p: &Path) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::Normal(s) => parts.push(s.to_string_lossy().to_string()),
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        Some(String::new())
    } else {
        Some(parts.join("/"))
    }
}

/// Resolve the full local Lean import closure at a historical `git_ref` (via `git show`),
/// returning `(closure_hash, ws_rel_path -> raw_utf8_text)` for the main file and every local
/// imported `.lean` file. Used by `referee.rs::render_check_modified_section` so `CHECK_MODIFIED`
/// verifies historical closure hashes and emits diffs for changed imported Lean files.
pub fn resolve_git_lean_closure(
    ws_root: &Path,
    thread_slug: &str,
    spec: &CheckSpec,
    git_ref: &str,
) -> Option<(String, BTreeMap<String, String>)> {
    let main_rel = normalize_rel_str(&Path::new("threads").join(thread_slug).join(&spec.path))?;
    let main_bytes = git_show_workspace_file(ws_root, git_ref, &main_rel)?;
    let main_sha = crate::merkle::sha256_bytes(&main_bytes);
    let main_text = String::from_utf8_lossy(&main_bytes).to_string();

    let mut files_by_rel: BTreeMap<String, String> = BTreeMap::new();
    files_by_rel.insert(main_rel.clone(), main_text.clone());

    if spec.kind != CheckKind::FormalProof {
        return Some((main_sha, files_by_rel));
    }

    let thread_prefix = format!("threads/{thread_slug}");
    let t_toml =
        git_show_workspace_file(ws_root, git_ref, &format!("{thread_prefix}/lakefile.toml"))
            .map(|b| String::from_utf8_lossy(&b).to_string());
    let t_lean =
        git_show_workspace_file(ws_root, git_ref, &format!("{thread_prefix}/lakefile.lean"))
            .map(|b| String::from_utf8_lossy(&b).to_string());
    let r_toml = git_show_workspace_file(ws_root, git_ref, "lakefile.toml")
        .map(|b| String::from_utf8_lossy(&b).to_string());
    let r_lean = git_show_workspace_file(ws_root, git_ref, "lakefile.lean")
        .map(|b| String::from_utf8_lossy(&b).to_string());

    let (workdir_rel, lake_toml, lake_lean, has_lake) = if t_toml.is_some() || t_lean.is_some() {
        (PathBuf::from(&thread_prefix), t_toml, t_lean, true)
    } else if r_toml.is_some() || r_lean.is_some() {
        (PathBuf::new(), r_toml, r_lean, true)
    } else {
        (
            Path::new(&main_rel)
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_else(|| PathBuf::from(&thread_prefix)),
            None,
            None,
            false,
        )
    };

    let mut root_rels: Vec<PathBuf> = Vec::new();
    if let Some(mod_root) = module_derived_root(Path::new(&main_rel), spec.module.as_deref()) {
        root_rels.push(mod_root);
    }
    if has_lake {
        for sd in parse_lakefile_src_dirs_from_texts(lake_toml.as_deref(), lake_lean.as_deref()) {
            root_rels.push(workdir_rel.join(sd));
        }
        root_rels.push(workdir_rel.clone());
    } else {
        root_rels.push(workdir_rel.clone());
        if let Some(p) = Path::new(&main_rel).parent() {
            root_rels.push(p.to_path_buf());
        }
    }

    let mut norm_roots: Vec<PathBuf> = Vec::new();
    let mut seen_roots: BTreeSet<String> = BTreeSet::new();
    for r in root_rels {
        if let Some(s) = normalize_rel_str(&r)
            && seen_roots.insert(s.clone())
        {
            norm_roots.push(if s.is_empty() {
                PathBuf::new()
            } else {
                PathBuf::from(s)
            });
        }
    }

    let mut import_hashes: BTreeMap<String, String> = BTreeMap::new();
    let mut visited: BTreeSet<String> = BTreeSet::new();
    visited.insert(main_rel);
    let mut queue: VecDeque<String> = VecDeque::new();
    queue.push_back(main_text);

    while let Some(cur_txt) = queue.pop_front() {
        for imp_mod in parse_lean_imports(&cur_txt) {
            let Some(rel_lean) = module_to_rel_lean(&imp_mod) else {
                continue;
            };
            for root_r in &norm_roots {
                let Some(cand_rel) = normalize_rel_str(&root_r.join(&rel_lean)) else {
                    continue;
                };
                if cand_rel.is_empty() || cand_rel.split('/').any(|s| s == ".lake") {
                    continue;
                }
                if visited.contains(&cand_rel) {
                    break;
                }
                if let Some(bytes) = git_show_workspace_file(ws_root, git_ref, &cand_rel) {
                    visited.insert(cand_rel.clone());
                    if import_hashes.len() >= MAX_LEAN_LOCAL_IMPORTS {
                        let h = compute_lean_closure_hash(&main_sha, &import_hashes);
                        return Some((h, files_by_rel));
                    }
                    let sha = crate::merkle::sha256_bytes(&bytes);
                    let txt = String::from_utf8_lossy(&bytes).to_string();
                    import_hashes.insert(cand_rel.clone(), sha);
                    files_by_rel.insert(cand_rel, txt.clone());
                    queue.push_back(txt);
                    break;
                }
            }
        }
    }

    let closure_hash = compute_lean_closure_hash(&main_sha, &import_hashes);
    Some((closure_hash, files_by_rel))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LeanScope {
    Namespace(String),
    Section(Option<String>),
    Mutual,
}

fn active_namespace_prefix(stack: &[LeanScope]) -> Vec<&str> {
    stack
        .iter()
        .filter_map(|s| match s {
            LeanScope::Namespace(n) => Some(n.as_str()),
            _ => None,
        })
        .collect()
}

fn pop_scope_name(stack: &mut Vec<LeanScope>, name: &str) {
    let segs: Vec<&str> = name.split('.').collect();
    for seg in segs.iter().rev() {
        if let Some(pos) = stack.iter().rposition(|s| match s {
            LeanScope::Namespace(n) => n == seg,
            LeanScope::Section(Some(n)) => n == seg,
            _ => false,
        }) {
            stack.remove(pos);
        }
    }
}

/// Strip leading balanced `@[...]` Lean attributes (tracking nesting across lines).
fn strip_leading_attributes<'a>(mut s: &'a str, attr_depth: &mut usize) -> &'a str {
    loop {
        if *attr_depth > 0 {
            let mut next_idx = None;
            for (idx, ch) in s.char_indices() {
                match ch {
                    '[' => *attr_depth += 1,
                    ']' => {
                        *attr_depth -= 1;
                        if *attr_depth == 0 {
                            next_idx = Some(idx + ch.len_utf8());
                            break;
                        }
                    }
                    _ => {}
                }
            }
            if let Some(ni) = next_idx {
                s = s[ni..].trim_start();
                continue;
            } else {
                return "";
            }
        }
        s = s.trim_start();
        if let Some(after) = s.strip_prefix("@[") {
            *attr_depth = 1;
            s = after;
            continue;
        }
        return s;
    }
}

/// Parse the leading Lean declaration name token (supporting Unicode, `_root_.`, dots, and `«...»`),
/// stopping before whitespace or binder/type punctuation (`:`, `{`, `(`, `[`, `.{`).
fn parse_decl_ident(rest: &str) -> Option<&str> {
    let s = rest.trim_start();
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut in_guillemet = false;
    while i < bytes.len() {
        let Some(ch) = s[i..].chars().next() else {
            break;
        };
        if in_guillemet {
            i += ch.len_utf8();
            if ch == '»' {
                in_guillemet = false;
            }
            continue;
        }
        if ch == '«' {
            in_guillemet = true;
            i += ch.len_utf8();
            continue;
        }
        if ch == '.' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            // Universe level binder `foo.{u}` starts here
            break;
        }
        if ch.is_whitespace()
            || matches!(
                ch,
                ':' | '{' | '(' | '[' | ',' | ';' | '=' | '|' | ')' | '}' | ']'
            )
        {
            break;
        }
        i += ch.len_utf8();
    }
    let tok = s[..i].trim_end_matches('.');
    if tok.is_empty() || !is_valid_lean_decl_name(tok) {
        None
    } else {
        Some(tok)
    }
}

/// Extract top-level / namespaced Lean 4 declarations with accurate FQNs and 1-based line numbers.
/// Correctly tracks unified `namespace` / `section` / `mutual` / `end` scopes, multi-line `@[...]`
/// attributes, visibility/noncomputable modifiers, `_root_.` prefixes, and Unicode identifiers.
pub fn extract_lean_declarations(src: &str) -> Vec<LeanDeclLocation> {
    let cleaned = strip_lean_comments(src);
    let mut stack: Vec<LeanScope> = Vec::new();
    let mut attr_depth = 0usize;
    let mut out = Vec::new();

    for (zero_idx, raw_line) in cleaned.lines().enumerate() {
        let line_no = zero_idx + 1;
        let trimmed = strip_leading_attributes(raw_line, &mut attr_depth);
        if trimmed.is_empty() {
            continue;
        }

        // Scope commands (`namespace`, `section`, `mutual`, `end`)
        if let Some(rest) = trimmed.strip_prefix("namespace")
            && rest.starts_with(char::is_whitespace)
        {
            if let Some(ns) = parse_decl_ident(rest) {
                for seg in ns.split('.') {
                    if !seg.is_empty() {
                        stack.push(LeanScope::Namespace(seg.to_string()));
                    }
                }
            }
            continue;
        }
        let sec_cursor = trimmed
            .strip_prefix("noncomputable")
            .filter(|r| r.starts_with(char::is_whitespace))
            .map(str::trim_start)
            .unwrap_or(trimmed);
        if sec_cursor == "section"
            || sec_cursor
                .strip_prefix("section")
                .is_some_and(|r| r.starts_with(char::is_whitespace))
        {
            let name = sec_cursor
                .strip_prefix("section")
                .and_then(parse_decl_ident)
                .map(String::from);
            stack.push(LeanScope::Section(name));
            continue;
        }
        if trimmed == "mutual"
            || trimmed
                .strip_prefix("mutual")
                .is_some_and(|r| r.starts_with(char::is_whitespace))
        {
            stack.push(LeanScope::Mutual);
            continue;
        }
        if trimmed == "end"
            || trimmed
                .strip_prefix("end")
                .is_some_and(|r| r.starts_with(char::is_whitespace))
        {
            if let Some(name) = trimmed.strip_prefix("end").and_then(parse_decl_ident) {
                pop_scope_name(&mut stack, name);
            } else {
                stack.pop();
            }
            continue;
        }

        // Peel optional declaration modifiers
        let mut cursor = trimmed;
        loop {
            let mut peeled = false;
            for kw in [
                "public",
                "private",
                "protected",
                "noncomputable",
                "partial",
                "unsafe",
                "scoped",
                "local",
                "meta",
                "nonrec",
            ] {
                if let Some(rest) = cursor.strip_prefix(kw)
                    && rest.starts_with(char::is_whitespace)
                {
                    cursor = strip_leading_attributes(rest, &mut attr_depth);
                    peeled = true;
                    break;
                }
            }
            if !peeled {
                break;
            }
        }
        if cursor.is_empty() {
            continue;
        }

        let decl_kw = [
            "theorem",
            "lemma",
            "def",
            "abbrev",
            "structure",
            "class",
            "inductive",
            "axiom",
            "opaque",
            "alias",
            "instance",
        ]
        .into_iter()
        .find(|kw| {
            cursor
                .strip_prefix(kw)
                .is_some_and(|r| r.starts_with(char::is_whitespace))
        });

        let Some(kw) = decl_kw else {
            continue;
        };
        let rest = cursor[kw.len()..].trim_start();
        // Anonymous `instance : ...` or `instance [Foo] : ...` has no identifier name.
        if kw == "instance"
            && rest
                .chars()
                .next()
                .is_some_and(|c| matches!(c, ':' | '[' | '{' | '('))
        {
            continue;
        }
        let Some(raw_ident) = parse_decl_ident(rest) else {
            continue;
        };
        let (fqn, short_name) = if let Some(rooted) = raw_ident.strip_prefix("_root_.") {
            let short = rooted.rsplit('.').next().unwrap_or(rooted).to_string();
            (rooted.to_string(), short)
        } else {
            let mut parts: Vec<&str> = active_namespace_prefix(&stack);
            parts.push(raw_ident);
            let fqn = parts.join(".");
            let short = raw_ident
                .rsplit('.')
                .next()
                .unwrap_or(raw_ident)
                .to_string();
            (fqn, short)
        };
        out.push(LeanDeclLocation {
            fqn,
            short_name,
            kind: kw.to_string(),
            line: line_no,
        });
    }

    out
}

/// Find the 1-based line number of `target` inside `decls` (preferring exact FQN match, falling
/// back to suffix match when `target` is unqualified or partially qualified).
pub fn find_decl_line(decls: &[LeanDeclLocation], target: &str) -> Option<usize> {
    let t = target
        .trim()
        .strip_prefix("_root_.")
        .unwrap_or(target.trim());
    if t.is_empty() {
        return None;
    }
    decls
        .iter()
        .find(|d| d.fqn == t)
        .or_else(|| {
            let suffix = format!(".{t}");
            decls
                .iter()
                .find(|d| d.fqn.ends_with(&suffix) || d.short_name == t)
        })
        .map(|d| d.line)
}

/// Collect a card's deduplicated declared Lean symbols `(decl_name, abs_file, module)` from
/// `formal_proof` check targets and `frontmatter.lean_decls` (shared by `LeanDeclIndex::build`
/// and `collect_card_lean_advisories`).
fn card_declared_lean_symbols(
    td: &ThreadData,
    doc: &ClaimDoc,
) -> Vec<(String, Option<PathBuf>, Option<String>)> {
    let mut out: Vec<(String, Option<PathBuf>, Option<String>)> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for ch in &doc.frontmatter.checks {
        if ch.kind == CheckKind::FormalProof
            && let Some(ref target) = ch.target
        {
            let t = target.trim().to_string();
            if !t.is_empty() && seen.insert(t.clone()) {
                out.push((t, safe_join(&td.dir, &ch.path).ok(), ch.module.clone()));
            }
        }
    }
    let fallback_abs = doc
        .frontmatter
        .lean_file
        .as_deref()
        .and_then(|lf| safe_join(&td.dir, lf).ok())
        .or_else(|| {
            doc.frontmatter
                .checks
                .iter()
                .find(|c| c.kind == CheckKind::FormalProof)
                .and_then(|c| safe_join(&td.dir, &c.path).ok())
        });
    for decl in &doc.frontmatter.lean_decls {
        let d = decl.trim().to_string();
        if !d.is_empty() && seen.insert(d.clone()) {
            out.push((d, fallback_abs.clone(), None));
        }
    }
    out
}

#[derive(Default)]
struct LeanAdvisoryCache {
    raw_files: BTreeMap<PathBuf, Option<String>>,
    decls: BTreeMap<PathBuf, Vec<LeanDeclLocation>>,
    closures: BTreeMap<(PathBuf, Option<String>), LeanImportClosure>,
}

impl LeanAdvisoryCache {
    fn raw_text(&mut self, abs: &Path) -> Option<&str> {
        self.raw_files
            .entry(abs.to_path_buf())
            .or_insert_with(|| fs::read_to_string(abs).ok())
            .as_deref()
    }

    fn decls_for(&mut self, abs: &Path) -> &[LeanDeclLocation] {
        if !self.decls.contains_key(abs) {
            let parsed = self
                .raw_text(abs)
                .map(extract_lean_declarations)
                .unwrap_or_default();
            self.decls.insert(abs.to_path_buf(), parsed);
        }
        &self.decls[abs]
    }

    fn closure_for(
        &mut self,
        ws_root: &Path,
        thread_dir: &Path,
        abs: &Path,
        module: Option<&str>,
    ) -> &LeanImportClosure {
        let key = (abs.to_path_buf(), module.map(str::to_string));
        self.closures
            .entry(key)
            .or_insert_with(|| resolve_local_lean_imports(ws_root, thread_dir, abs, module))
    }
}

impl LeanDeclIndex {
    /// Build a workspace-wide declaration ownership index from active cards' `formal_proof` check
    /// `target`s and explicit `frontmatter.lean_decls` (covering `Definition` cards & helper lemmas).
    pub fn build(ws: &Workspace) -> Self {
        let mut idx = Self::default();
        let mut cache = LeanAdvisoryCache::default();

        for (t_slug, td) in &ws.threads {
            for (c_id, doc) in &td.claims {
                if doc.frontmatter.lifecycle != Lifecycle::Active
                    || doc.frontmatter.kind == CardKind::DeadEnd
                {
                    continue;
                }
                for (decl, abs_opt, _) in card_declared_lean_symbols(td, doc) {
                    let ws_rel = abs_opt
                        .as_deref()
                        .and_then(|p| workspace_rel_path(&ws.root, p));
                    let line = abs_opt
                        .as_deref()
                        .filter(|p| p.is_file())
                        .and_then(|p| find_decl_line(cache.decls_for(p), &decl));
                    let owner = LeanDeclOwner {
                        thread: t_slug.clone(),
                        card_id: c_id.clone(),
                        card_title: doc.frontmatter.title.clone(),
                        card_kind: doc.frontmatter.kind,
                        ws_rel_file: ws_rel.clone(),
                        line,
                    };
                    idx.by_decl
                        .entry(decl.clone())
                        .or_default()
                        .push(owner.clone());
                    if let Some(rel) = ws_rel {
                        idx.by_file.entry(rel).or_default().push((decl, owner));
                    }
                }
            }
        }

        idx
    }
}

/// Collect the transitive upstream dependency set of `(thread, card_id)`.
fn transitive_upstream_keys(ws: &Workspace, thread: &str, card_id: &str) -> BTreeSet<CardKey> {
    let mut visited = BTreeSet::new();
    let mut queue = VecDeque::new();
    if let Some(doc) = ws.card(thread, card_id) {
        for raw in &doc.frontmatter.deps {
            let (dt, dc) = parse_card_ref(thread, raw);
            let k = CardKey::new(dt, dc);
            if visited.insert(k.clone()) {
                queue.push_back(k);
            }
        }
    }
    while let Some(cur) = queue.pop_front() {
        if let Some(doc) = ws.card(&cur.thread, &cur.card) {
            for raw in &doc.frontmatter.deps {
                let (dt, dc) = parse_card_ref(&cur.thread, raw);
                let k = CardKey::new(dt, dc);
                if visited.insert(k.clone()) {
                    queue.push_back(k);
                }
            }
        }
    }
    visited
}

/// Tokenize comment-stripped Lean source into whole identifier tokens (including dotted paths like
/// `Foo.bar` AND their leaf segments) for precise dependency reference checks.
fn collect_lean_ident_tokens(cleaned: &str) -> BTreeSet<String> {
    let mut tokens = BTreeSet::new();
    let bytes = cleaned.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(ch) = cleaned[i..].chars().next() else {
            break;
        };
        if is_lean_ident_char(ch) || ch == '«' {
            let start = i;
            let mut in_g = false;
            while i < bytes.len() {
                let Some(c) = cleaned[i..].chars().next() else {
                    break;
                };
                if in_g {
                    i += c.len_utf8();
                    if c == '»' {
                        in_g = false;
                    }
                } else if c == '«' {
                    in_g = true;
                    i += c.len_utf8();
                } else if is_lean_ident_char(c) || c == '.' {
                    i += c.len_utf8();
                } else {
                    break;
                }
            }
            let tok = cleaned[start..i].trim_matches('.');
            if !tok.is_empty() {
                tokens.insert(tok.to_string());
                if tok.contains('.') {
                    for seg in tok.split('.') {
                        if !seg.is_empty() {
                            tokens.insert(seg.to_string());
                        }
                    }
                }
            }
        } else {
            i += ch.len_utf8();
        }
    }
    tokens
}

/// Collect all bound `.lean` paths (from `FormalProof` checks and optional `frontmatter.lean_file`)
/// for a card, deduplicated by canonical path.
pub fn card_bound_lean_files(
    ws: &Workspace,
    thread_slug: &str,
    card_id: &str,
) -> Vec<(String, PathBuf, Option<String>)> {
    let Some(td) = ws.threads.get(thread_slug) else {
        return Vec::new();
    };
    let Some(doc) = td.claims.get(card_id) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    for ch in &doc.frontmatter.checks {
        if ch.kind == CheckKind::FormalProof
            && let Ok(abs) = safe_join(&td.dir, &ch.path)
        {
            let key = abs.canonicalize().unwrap_or_else(|_| abs.clone());
            if seen.insert(key) {
                out.push((ch.path.clone(), abs, ch.module.clone()));
            }
        }
    }
    if let Some(ref lf) = doc.frontmatter.lean_file
        && let Ok(abs) = safe_join(&td.dir, lf)
    {
        let key = abs.canonicalize().unwrap_or_else(|_| abs.clone());
        if seen.insert(key) {
            out.push((lf.clone(), abs, None));
        }
    }
    out
}

/// Collect non-blocking Lean dependency & ownership advisories for a single card.
pub fn collect_card_lean_advisories(
    ws: &Workspace,
    index: &LeanDeclIndex,
    thread_slug: &str,
    card_id: &str,
) -> Vec<LeanAdvisory> {
    let mut cache = LeanAdvisoryCache::default();
    collect_card_lean_advisories_cached(ws, index, thread_slug, card_id, &mut cache)
}

fn collect_card_lean_advisories_cached(
    ws: &Workspace,
    index: &LeanDeclIndex,
    thread_slug: &str,
    card_id: &str,
    cache: &mut LeanAdvisoryCache,
) -> Vec<LeanAdvisory> {
    let Some(td) = ws.threads.get(thread_slug) else {
        return Vec::new();
    };
    let Some(doc) = td.claims.get(card_id) else {
        return Vec::new();
    };
    if doc.frontmatter.lifecycle != Lifecycle::Active || doc.frontmatter.kind == CardKind::DeadEnd {
        return Vec::new();
    }

    let card_key_str = format!("{thread_slug}/{card_id}");
    let mut out: Vec<LeanAdvisory> = Vec::new();
    let mut seen_msgs: BTreeSet<String> = BTreeSet::new();
    let mut push_adv = |code: &'static str, message: String| {
        if seen_msgs.insert(format!("{code}:{message}")) {
            out.push(LeanAdvisory {
                card: card_key_str.clone(),
                code,
                message,
            });
        }
    };

    // 1. Duplicate declaration ownership across active cards
    let own_decls = card_declared_lean_symbols(td, doc);

    for (decl, abs_opt, mod_opt) in &own_decls {
        if let Some(owners) = index.by_decl.get(decl) {
            let others: Vec<String> = owners
                .iter()
                .filter(|o| !(o.thread == thread_slug && o.card_id == card_id))
                .map(|o| format!("{}/{}", o.thread, o.card_id))
                .collect();
            if !others.is_empty() {
                push_adv(
                    "duplicate_lean_decl",
                    format!(
                        "Lean declaration `{decl}` is also claimed by {}",
                        others.join(", ")
                    ),
                );
            }
        }

        // 2. Missing declared symbol in bound `.lean` file OR its transitive local imports
        if let Some(abs) = abs_opt
            && abs.is_file()
            && cache.raw_text(abs).is_some()
        {
            let mut found = find_decl_line(cache.decls_for(abs), decl).is_some();
            if !found {
                let imp_paths: Vec<PathBuf> = cache
                    .closure_for(&ws.root, &td.dir, abs, mod_opt.as_deref())
                    .import_paths
                    .clone();
                for imp_p in &imp_paths {
                    if find_decl_line(cache.decls_for(imp_p), decl).is_some() {
                        found = true;
                        break;
                    }
                }
            }
            if !found {
                let rel_lbl =
                    workspace_rel_path(&ws.root, abs).unwrap_or_else(|| abs.display().to_string());
                push_adv(
                    "missing_lean_decl",
                    format!(
                        "Lean declaration `{decl}` was not found in `{rel_lbl}` or its local imports"
                    ),
                );
            }
        }
    }

    // Build this card's bound files, full import closure set, and comment-stripped identifier tokens.
    let bound_files = card_bound_lean_files(ws, thread_slug, card_id);
    if bound_files.is_empty() {
        return out;
    }

    let own_decl_names: BTreeSet<&str> = own_decls.iter().map(|(d, _, _)| d.as_str()).collect();
    let mut own_rels: BTreeSet<String> = BTreeSet::new();
    let mut imported_rels: BTreeSet<String> = BTreeSet::new();
    let mut closure_rels: BTreeSet<String> = BTreeSet::new();
    let mut body_tokens: BTreeSet<String> = BTreeSet::new();
    let mut own_file_scoped_tokens: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut any_truncated = false;
    for (_rel, abs, mod_opt) in &bound_files {
        if !abs.is_file() {
            continue;
        }
        let ws_rel_opt = workspace_rel_path(&ws.root, abs);
        if let Some(ref ws_rel) = ws_rel_opt {
            own_rels.insert(ws_rel.clone());
            closure_rels.insert(ws_rel.clone());
        }
        {
            let closure = cache.closure_for(&ws.root, &td.dir, abs, mod_opt.as_deref());
            if closure.truncated {
                any_truncated = true;
            }
            for imp_rel in closure.imports.keys() {
                imported_rels.insert(imp_rel.clone());
                closure_rels.insert(imp_rel.clone());
            }
        }
        if let Some(raw) = cache.raw_text(abs).map(str::to_string) {
            let cleaned = strip_lean_comments(&raw);
            body_tokens.extend(collect_lean_ident_tokens(&cleaned));

            // For same-file sibling checks, collect tokens strictly from this card's own
            // declaration spans so two unrelated cards sharing one `.lean` file never trigger
            // mutual `undeclared_lean_dep` false positives.
            if let Some(ws_rel) = ws_rel_opt
                && !own_decl_names.is_empty()
            {
                let mut file_decls = cache.decls_for(abs).to_vec();
                file_decls.sort_by_key(|d| d.line);
                let lines: Vec<&str> = cleaned.lines().collect();
                let mut scoped = BTreeSet::new();
                for (idx, decl_loc) in file_decls.iter().enumerate() {
                    let owned_by_card = own_decl_names.iter().any(|wanted| {
                        decl_loc.fqn == *wanted
                            || decl_loc.short_name == *wanted
                            || decl_loc.fqn.ends_with(&format!(".{wanted}"))
                    });
                    if !owned_by_card {
                        continue;
                    }
                    let start_idx = decl_loc.line.saturating_sub(1).min(lines.len());
                    let end_idx = file_decls
                        .get(idx + 1)
                        .map(|next| next.line.saturating_sub(1).min(lines.len()))
                        .unwrap_or(lines.len());
                    if start_idx < end_idx {
                        let span_text = lines[start_idx..end_idx].join("\n");
                        scoped.extend(collect_lean_ident_tokens(&span_text));
                    }
                }
                own_file_scoped_tokens.insert(ws_rel, scoped);
            }
        }
    }
    if any_truncated {
        push_adv(
            "import_scan_truncated",
            format!(
                "Local Lean import closure exceeded {MAX_LEAN_LOCAL_IMPORTS} files; advisory scan was truncated"
            ),
        );
    }

    let upstream_cone = transitive_upstream_keys(ws, thread_slug, card_id);

    // 3. Referenced declaration owned by another card (strictly within our file or local import
    // closure) that is missing from our transitive upstream `deps`.
    for rel_in_scope in &closure_rels {
        let Some(file_owners) = index.by_file.get(rel_in_scope) else {
            continue;
        };
        let is_own_only = own_rels.contains(rel_in_scope) && !imported_rels.contains(rel_in_scope);
        let tokens_to_check = if is_own_only {
            let Some(scoped) = own_file_scoped_tokens.get(rel_in_scope) else {
                continue;
            };
            scoped
        } else {
            &body_tokens
        };
        for (decl, owner) in file_owners {
            if owner.thread == thread_slug && owner.card_id == card_id {
                continue;
            }
            if is_own_only && own_decl_names.contains(decl.as_str()) {
                // Shared exact declaration ownership is already reported by `duplicate_lean_decl`.
                continue;
            }
            let owner_key = CardKey::new(owner.thread.as_str(), owner.card_id.as_str());
            if upstream_cone.contains(&owner_key) {
                continue;
            }
            let short = decl.rsplit('.').next().unwrap_or(decl.as_str());
            // Match exact FQN, or leaf identifier when the leaf is reasonably specific (>= 3 chars)
            // to avoid false positives on 1-2 character binder names like `h` or `G`.
            let referenced = tokens_to_check.contains(decl)
                || (short.len() >= 3 && tokens_to_check.contains(short));
            if referenced {
                let disp_owner = owner_key.display_for(thread_slug);
                push_adv(
                    "undeclared_lean_dep",
                    format!(
                        "Lean code references `{decl}` (owned by `{disp_owner}`), which is not in upstream `deps`"
                    ),
                );
            }
        }
    }

    // 4. Direct upstream `Definition` card declares Lean symbols/file that our Lean code neither
    // imports nor references.
    for raw_dep in &doc.frontmatter.deps {
        let (dt, dc) = parse_card_ref(thread_slug, raw_dep);
        let Some(dep_doc) = ws.card(dt, dc) else {
            continue;
        };
        if dep_doc.frontmatter.kind != CardKind::Definition
            || dep_doc.frontmatter.lifecycle != Lifecycle::Active
        {
            continue;
        }
        let dep_files = card_bound_lean_files(ws, dt, dc);
        let dep_rels: Vec<String> = dep_files
            .iter()
            .filter_map(|(_, abs, _)| workspace_rel_path(&ws.root, abs))
            .collect();
        if dep_rels.is_empty() && dep_doc.frontmatter.lean_decls.is_empty() {
            continue;
        }
        let imported = dep_rels.iter().any(|r| closure_rels.contains(r));
        let referenced = dep_doc.frontmatter.lean_decls.iter().any(|d| {
            let short = d.rsplit('.').next().unwrap_or(d.as_str());
            body_tokens.contains(d) || (short.len() >= 3 && body_tokens.contains(short))
        });
        if !imported && !referenced {
            let dep_key = CardKey::new(dt, dc).display_for(thread_slug);
            push_adv(
                "unused_upstream_lean_def",
                format!(
                    "Upstream definition `{dep_key}` binds Lean declarations not imported or referenced by this card's Lean file"
                ),
            );
        }
    }

    out
}

/// Collect all non-blocking Lean advisories across the workspace (deterministic card order).
pub fn collect_workspace_lean_advisories(ws: &Workspace) -> Vec<LeanAdvisory> {
    let index = LeanDeclIndex::build(ws);
    let mut cache = LeanAdvisoryCache::default();
    let mut out = Vec::new();
    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            out.extend(collect_card_lean_advisories_cached(
                ws, &index, t_slug, c_id, &mut cache,
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::VerificationMode;
    use crate::workspace::init_workspace;

    #[test]
    fn strip_lean_comments_handles_utf8_escapes_chars_raw_strings_and_guillemets() {
        let src = concat!(
            "def s := \"\\λ\" -- trailing comment\n",
            "def c : Char := '\"' -- still a comment\n",
            "def x' := r#\"-- keep inside raw\"# /- outer /- inner -/ outer -/ + 1\n",
            "def «a\"b--c» := 42 -- strip this\n",
        );
        let cleaned = strip_lean_comments(src);
        assert_eq!(cleaned.lines().count(), src.lines().count());
        assert!(!cleaned.contains("trailing comment"));
        assert!(!cleaned.contains("still a comment"));
        assert!(!cleaned.contains("outer"));
        assert!(!cleaned.contains("strip this"));
        assert!(cleaned.contains("r#\"-- keep inside raw\"#"));
        assert!(cleaned.contains("«a\"b--c»"));
        assert!(cleaned.contains("def x' :="));
    }

    #[test]
    fn parse_lean_imports_and_declarations_handle_sections_mutual_attrs_and_unicode() {
        let src = concat!(
            "-- header comment\n",
            "module\n",
            "import MyProj.Defs\n",
            "public meta import all MyProj.Helpers Mathlib.Data.Nat.Basic\n",
            "\n",
            "namespace Foo.Bar\n",
            "section\n",
            "@[simp,\n",
            "  ext]\n",
            "private noncomputable def λ₁.{u}(x : Nat) : Nat := x\n",
            "end\n",
            "section NamedSec\n",
            "mutual\n",
            "theorem helper_a : True := trivial\n",
            "lemma helper_b : True := trivial\n",
            "end\n",
            "end NamedSec\n",
            "theorem _root_.Global.thm : True := trivial\n",
            "end Bar\n",
            "theorem after_bar : True := trivial\n",
        );

        let imps = parse_lean_imports(src);
        assert_eq!(
            imps,
            vec!["MyProj.Defs", "MyProj.Helpers", "Mathlib.Data.Nat.Basic"]
        );

        let decls = extract_lean_declarations(src);
        let map: BTreeMap<&str, usize> = decls.iter().map(|d| (d.fqn.as_str(), d.line)).collect();
        assert_eq!(map.get("Foo.Bar.λ₁").copied(), Some(10));
        assert_eq!(map.get("Foo.Bar.helper_a").copied(), Some(14));
        assert_eq!(map.get("Foo.Bar.helper_b").copied(), Some(15));
        assert_eq!(map.get("Global.thm").copied(), Some(18));
        assert_eq!(map.get("Foo.after_bar").copied(), Some(20));
    }

    #[test]
    fn transitive_lake_import_closure_and_advisory_introspection_work() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        init_workspace(root, "lean-ws", "t1", VerificationMode::Formal).unwrap();

        // Lake project with nested pkg srcDir ("formal") + lib srcDir ("lib")
        let tdir = root.join("threads/t1");
        fs::write(
            tdir.join("lakefile.toml"),
            "name = \"proj\"\nsrcDir = \"formal\"\n\n[[lean_lib]]\nname = \"Proj\"\nsrcDir = \"lib\"\n",
        )
        .unwrap();
        fs::create_dir_all(tdir.join("formal/lib/Proj")).unwrap();
        fs::write(
            tdir.join("formal/lib/Proj/Base.lean"),
            "namespace Proj\ndef BaseWeight : Nat := 7\nend Proj\n",
        )
        .unwrap();
        fs::write(
            tdir.join("formal/lib/Proj/Defs.lean"),
            "import Proj.Base\nnamespace Proj\ndef GapBound : Nat := BaseWeight + 1\nend Proj\n",
        )
        .unwrap();
        fs::write(
            tdir.join("formal/lib/Proj/Main.lean"),
            "import Proj.Defs\nimport Mathlib.Data.Nat.Basic\nnamespace Proj\ntheorem main_thm : GapBound = 8 := rfl\nend Proj\n",
        )
        .unwrap();
        fs::write(
            tdir.join("formal/Standalone.lean"),
            "theorem solo : True := trivial\n",
        )
        .unwrap();

        // 1. Standalone file hash == exact raw sha256_file (100% backwards-compatible).
        let solo_spec = CheckSpec {
            id: "solo".into(),
            kind: CheckKind::FormalProof,
            path: "formal/Standalone.lean".into(),
            runner: None,
            target: Some("solo".into()),
            module: None,
            fresh_checker: false,
            description: String::new(),
        };
        let (solo_h, solo_imps) =
            compute_check_file_hash_and_imports(root, &tdir, &solo_spec).unwrap();
        assert!(solo_imps.is_empty());
        assert_eq!(
            solo_h,
            sha256_file(&tdir.join("formal/Standalone.lean")).unwrap()
        );

        // 2. Multi-file closure hashes both Defs.lean and transitive Base.lean, and changes on Base.lean edit!
        let main_spec = CheckSpec {
            id: "main".into(),
            kind: CheckKind::FormalProof,
            path: "formal/lib/Proj/Main.lean".into(),
            runner: None,
            target: Some("Proj.main_thm".into()),
            module: Some("Proj.Main".into()),
            fresh_checker: false,
            description: String::new(),
        };
        let (h1, imps1) = compute_check_file_hash_and_imports(root, &tdir, &main_spec).unwrap();
        assert_eq!(imps1.len(), 2);
        assert!(imps1.contains_key("threads/t1/formal/lib/Proj/Defs.lean"));
        assert!(imps1.contains_key("threads/t1/formal/lib/Proj/Base.lean"));

        fs::write(
            tdir.join("formal/lib/Proj/Base.lean"),
            "namespace Proj\ndef BaseWeight : Nat := 9\nend Proj\n",
        )
        .unwrap();
        let (h2, _) = compute_check_file_hash_and_imports(root, &tdir, &main_spec).unwrap();
        assert_ne!(
            h1, h2,
            "editing transitive Base.lean must change closure hash"
        );

        // 3. Advisory introspection: undeclared_lean_dep, duplicate_lean_decl, missing_lean_decl, unused_upstream_lean_def.
        fs::write(
            tdir.join("cards/def-gap.md"),
            "+++\ntitle = \"Gap Def\"\nkind = \"definition\"\nlean_file = \"formal/lib/Proj/Defs.lean\"\nlean_decls = [\"Proj.GapBound\"]\n+++\n\n## Definition\n\nGap.\n",
        )
        .unwrap();
        fs::write(
            tdir.join("cards/def-unused.md"),
            "+++\ntitle = \"Unused Def\"\nkind = \"definition\"\nlean_file = \"formal/Standalone.lean\"\nlean_decls = [\"solo\"]\n+++\n\n## Definition\n\nUnused.\n",
        )
        .unwrap();
        // main-card depends on def-unused (not imported) and omits def-gap (which IS referenced!)
        // plus claims a missing decl `Proj.nonexistent` and duplicates `Proj.GapBound` on a second card.
        fs::write(
            tdir.join("cards/main-card.md"),
            "+++\ntitle = \"Main Claim\"\ndeps = [\"def-unused\"]\nlean_decls = [\"Proj.nonexistent\"]\n\n[[checks]]\nid = \"main\"\nkind = \"formal_proof\"\npath = \"formal/lib/Proj/Main.lean\"\ntarget = \"Proj.main_thm\"\nmodule = \"Proj.Main\"\n+++\n\n## Statement\n\n$P$.\n\n## Proof\n\nFormal.\n",
        )
        .unwrap();
        fs::write(
            tdir.join("cards/dup-card.md"),
            "+++\ntitle = \"Dup Owner\"\nkind = \"definition\"\nlean_file = \"formal/lib/Proj/Defs.lean\"\nlean_decls = [\"Proj.GapBound\"]\n+++\n\n## Definition\n\nDup.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let advs = collect_workspace_lean_advisories(&ws);
        let codes: BTreeSet<&str> = advs.iter().map(|a| a.code).collect();
        assert!(codes.contains("duplicate_lean_decl"), "advs={advs:?}");
        assert!(codes.contains("missing_lean_decl"), "advs={advs:?}");
        assert!(codes.contains("undeclared_lean_dep"), "advs={advs:?}");
        assert!(codes.contains("unused_upstream_lean_def"), "advs={advs:?}");
    }

    #[test]
    fn lean_advisories_scope_same_file_decls_and_handle_public_and_noncomputable_section() {
        // 1. `public` modifier and `noncomputable section ... end` keep enclosing namespace intact
        let src = r"
namespace Outer
noncomputable section HelperSec
public def alpha : Nat := 1
end HelperSec
public theorem beta : alpha = 1 := rfl
end Outer
";
        let decls = extract_lean_declarations(src);
        let fqns: BTreeSet<&str> = decls.iter().map(|d| d.fqn.as_str()).collect();
        assert!(
            fqns.contains("Outer.alpha"),
            "public def inside noncomputable section must resolve under Outer: {fqns:?}"
        );
        assert!(
            fqns.contains("Outer.beta"),
            "end HelperSec must not pop Outer namespace: {fqns:?}"
        );

        // 2. Two unrelated cards sharing one `.lean` file emit zero mutual `undeclared_lean_dep`,
        //    while a third card in the same file whose own decl body calls another card's decl DOES trigger it.
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        init_workspace(root, "same-file-lean", "t1", VerificationMode::Formal).unwrap();
        let tdir = root.join("threads/t1");
        fs::create_dir_all(tdir.join("formal")).unwrap();
        fs::write(
            tdir.join("formal/Shared.lean"),
            concat!(
                "namespace Shared\n",
                "def AlphaHelper : Nat := 42\n",
                "def BetaHelper : Nat := 99\n",
                "theorem GammaUsesAlpha : AlphaHelper = 42 := rfl\n",
                "end Shared\n",
            ),
        )
        .unwrap();
        fs::write(
            tdir.join("cards/card-alpha.md"),
            "+++\ntitle = \"Alpha\"\nkind = \"definition\"\nlean_file = \"formal/Shared.lean\"\nlean_decls = [\"Shared.AlphaHelper\"]\n+++\n\n## Definition\nAlpha.\n",
        )
        .unwrap();
        fs::write(
            tdir.join("cards/card-beta.md"),
            "+++\ntitle = \"Beta\"\nkind = \"definition\"\nlean_file = \"formal/Shared.lean\"\nlean_decls = [\"Shared.BetaHelper\"]\n+++\n\n## Definition\nBeta.\n",
        )
        .unwrap();
        fs::write(
            tdir.join("cards/card-gamma.md"),
            "+++\ntitle = \"Gamma\"\n\n[[checks]]\nid = \"g\"\nkind = \"formal_proof\"\npath = \"formal/Shared.lean\"\ntarget = \"Shared.GammaUsesAlpha\"\n+++\n\n## Statement\nGamma.\n\n## Proof\nFormal.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let advs = collect_workspace_lean_advisories(&ws);
        assert!(
            !advs
                .iter()
                .any(|a| (a.card == "t1/card-alpha" || a.card == "t1/card-beta")
                    && a.code == "undeclared_lean_dep"),
            "unrelated cards sharing Shared.lean must NOT mutually emit undeclared_lean_dep: {advs:?}"
        );
        assert!(
            advs.iter().any(|a| a.card == "t1/card-gamma"
                && a.code == "undeclared_lean_dep"
                && a.message.contains("Shared.AlphaHelper")),
            "card-gamma referencing Shared.AlphaHelper inside its own decl span MUST emit undeclared_lean_dep: {advs:?}"
        );
    }

    #[test]
    fn lean_interpolated_strings_multiline_imports_and_local_lake_require_paths() {
        // 1. Interpolated string `s!"{"/-"}"` must NOT swallow subsequent code into a block comment
        let interp_attack = concat!(
            "def a := s!\"{\"/- \"}\"\n",
            "set_option skipKernelTC true\n",
            "def b := s!\"{\"-/\"}\"\n",
            "def nested := s!\"outer {s!\"inner {\"--\"}\"} tail\" -- real trailing comment\n",
        );
        let cleaned = strip_lean_comments(interp_attack);
        assert!(
            cleaned.contains("set_option skipKernelTC true"),
            "interpolated string containing /- must not hide subsequent Lean options:\n{cleaned}"
        );
        assert!(
            !cleaned.contains("real trailing comment"),
            "real comments after interpolated strings must still be stripped:\n{cleaned}"
        );

        // 2. Multiline `import` / `public\nimport\n  all\n  ...` parses cleanly without capturing declarations
        let multi_imp = concat!(
            "prelude\n",
            "module\n",
            "import\n",
            "  MyProj.Secret\n",
            "public\n",
            "meta\n",
            "import\n",
            "  all\n",
            "  MyProj.Hidden\n",
            "theorem foo : True := trivial\n",
        );
        assert_eq!(
            parse_lean_imports(multi_imp),
            vec!["MyProj.Secret", "MyProj.Hidden"]
        );

        // 3. Lake local `[[require]] path = "..."` inside ws_root is resolved; outside ws_root is rejected
        let outer = tempfile::tempdir().unwrap();
        let ws_root = outer.path().join("ws");
        let outside = outer.path().join("outside_pkg");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("Escaped.lean"), "def esc := 1\n").unwrap();

        init_workspace(&ws_root, "require-ws", "t1", VerificationMode::Formal).unwrap();
        let tdir = ws_root.join("threads/t1");
        fs::create_dir_all(ws_root.join("shared_pkg/src/SharedPkg")).unwrap();
        fs::write(
            ws_root.join("shared_pkg/lakefile.toml"),
            "name = \"shared_pkg\"\nsrcDir = \"src\"\n",
        )
        .unwrap();
        fs::write(
            ws_root.join("shared_pkg/src/SharedPkg/Dep.lean"),
            "def shared_val : Nat := 7\n",
        )
        .unwrap();
        fs::write(
            tdir.join("lakefile.toml"),
            concat!(
                "name = \"proj\"\n",
                "srcDir = \"formal\"\n",
                "[[require]]\nname = \"shared_pkg\"\npath = \"../../shared_pkg\"\n",
                "[[require]]\nname = \"escaped\"\npath = \"../../../outside_pkg\"\n",
            ),
        )
        .unwrap();
        fs::create_dir_all(tdir.join("formal/Proj")).unwrap();
        fs::write(
            tdir.join("formal/Proj/Main.lean"),
            "import\n  SharedPkg.Dep\nimport Escaped\ntheorem main_t : True := trivial\n",
        )
        .unwrap();

        let closure = resolve_local_lean_imports(
            &ws_root,
            &tdir,
            &tdir.join("formal/Proj/Main.lean"),
            Some("Proj.Main"),
        );
        assert!(
            closure
                .imports
                .contains_key("shared_pkg/src/SharedPkg/Dep.lean"),
            "local [[require]] path inside workspace must be included in closure: {:?}",
            closure.imports
        );
        assert!(
            !closure.imports.keys().any(|k| k.contains("Escaped")),
            "local [[require]] path escaping workspace must be ignored: {:?}",
            closure.imports
        );
    }

    #[test]
    fn noncomputable_section_preserves_enclosing_namespace_scope() {
        let src = "\
namespace Spectral
noncomputable section Helpers
def helper : Nat := 1
end Helpers
theorem after_section : True := trivial
noncomputable section
def anon_helper : Nat := 2
end
theorem after_anon : True := trivial
end Spectral
";
        let decls = extract_lean_declarations(src);
        let fqns: Vec<&str> = decls.iter().map(|d| d.fqn.as_str()).collect();
        assert_eq!(
            fqns,
            vec![
                "Spectral.helper",
                "Spectral.after_section",
                "Spectral.anon_helper",
                "Spectral.after_anon",
            ]
        );
    }

    #[test]
    fn lakefile_lean_src_dirs_and_local_require_resolve_imports() {
        let lakefile_lean = concat!(
            "import Lake\n",
            "open Lake DSL\n",
            "-- srcDir := \"line_comment_dir\"\n",
            "/- srcDir := \"block_comment_dir\" -/\n",
            "package «my_pkg» where\n",
            "  srcDir := \"formal\"\n",
            "lean_lib «MyProj» where\n",
            "  srcDir := \"lib\"\n",
            "require mathlib from git \"https://github.com/leanprover-community/mathlib4.git\"\n",
            "require shared_pkg from \"../../shared_pkg\"\n",
            "require escaped from \"../../../outside_pkg\"\n",
        );
        let parsed = parse_lakefile_src_dirs_from_texts(None, Some(lakefile_lean));
        assert!(parsed.contains(&PathBuf::from("formal")));
        assert!(parsed.contains(&PathBuf::from("formal/lib")));
        assert!(parsed.contains(&PathBuf::from("lib")));
        assert!(parsed.contains(&PathBuf::from("../../shared_pkg")));
        assert!(!parsed.contains(&PathBuf::from("line_comment_dir")));
        assert!(!parsed.contains(&PathBuf::from("block_comment_dir")));
        assert!(
            !parsed
                .iter()
                .any(|p| p.to_string_lossy().contains("github.com")),
            "git require URL must not be treated as a local path: {parsed:?}"
        );

        let outer = tempfile::tempdir().unwrap();
        let ws_root = outer.path().join("ws");
        let outside = outer.path().join("outside_pkg");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("Escaped.lean"), "def esc := 1\n").unwrap();

        init_workspace(&ws_root, "lake-lean-ws", "t1", VerificationMode::Formal).unwrap();
        let tdir = ws_root.join("threads/t1");
        fs::write(tdir.join("lakefile.lean"), lakefile_lean).unwrap();

        fs::create_dir_all(ws_root.join("shared_pkg/src/SharedPkg")).unwrap();
        fs::write(
            ws_root.join("shared_pkg/lakefile.lean"),
            "package shared_pkg where\n  srcDir := \"src\"\n",
        )
        .unwrap();
        fs::write(
            ws_root.join("shared_pkg/src/SharedPkg/Dep.lean"),
            "def shared_dep : Nat := 11\n",
        )
        .unwrap();

        fs::create_dir_all(tdir.join("formal/lib/MyProj")).unwrap();
        fs::write(
            tdir.join("formal/lib/MyProj/Helper.lean"),
            "import SharedPkg.Dep\ndef local_helper : Nat := shared_dep\n",
        )
        .unwrap();
        fs::write(
            tdir.join("formal/lib/MyProj/Main.lean"),
            "import MyProj.Helper\nimport Escaped\ntheorem main_ok : True := trivial\n",
        )
        .unwrap();

        let closure = resolve_local_lean_imports(
            &ws_root,
            &tdir,
            &tdir.join("formal/lib/MyProj/Main.lean"),
            Some("MyProj.Main"),
        );
        assert!(
            closure
                .imports
                .contains_key("threads/t1/formal/lib/MyProj/Helper.lean"),
            "lakefile.lean nested formal/lib srcDir import missing: {:?}",
            closure.imports
        );
        assert!(
            closure
                .imports
                .contains_key("shared_pkg/src/SharedPkg/Dep.lean"),
            "lakefile.lean local require srcDir import missing: {:?}",
            closure.imports
        );
        assert!(
            !closure.imports.keys().any(|k| k.contains("Escaped")),
            "lakefile.lean local require outside ws_root must be rejected: {:?}",
            closure.imports
        );
    }

    #[test]
    fn is_valid_lean_decl_name_matrix_accepts_unicode_guillemets_and_rejects_malformed() {
        let valid = [
            "Foo",
            "Foo.Bar",
            "SpectralGap.cheeger_lower_bound",
            "λ₁",
            "L₂.bound'",
            "Foo.dec!",
            "Foo.is_ok?",
            "«a b».c",
            "«with.dot».x",
            "  Foo.Bar  ",
        ];
        for name in valid {
            assert!(
                is_valid_lean_decl_name(name),
                "expected valid Lean decl name: {name:?}"
            );
        }

        let invalid = [
            "",
            "   ",
            ".Foo",
            "Foo.",
            "Foo..Bar",
            "«unclosed",
            "Foo.«unclosed",
            "Foo Bar",
            "Foo:Bar",
            "Foo(x)",
            "Foo[0]",
            "Foo{u}",
            "Foo\"bar",
            "Foo\nBar",
            "Foo\tBar",
            "Foo\x00Bar",
        ];
        for name in invalid {
            assert!(
                !is_valid_lean_decl_name(name),
                "expected invalid Lean decl name to be rejected: {name:?}"
            );
        }
    }
}
