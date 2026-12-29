use crate::lean::{
    STANDARD_LEAN_AXIOMS, compute_check_file_hash_and_imports, resolve_lean_workdir,
    resolve_local_lean_imports, strip_lean_comments,
};
use crate::merkle::{compute_card_statement_hash, evaluate_workspace};
use crate::model::*;
pub(crate) use crate::sandbox::RunnerEnvProfile;
pub use crate::sandbox::SandboxOverride;
use crate::sandbox::{
    NetworkPolicy, ResolvedSandboxConfig, SandboxBackend, SandboxEnvRoot, SandboxSpec,
    SandboxSurface, SandboxUnavailablePolicy, collect_workspace_mask_paths, detect_backend,
    load_effective_sandbox_config, prepare_sandboxed_command, sandbox_nonzero_exit_hint,
};
use crate::subprocess::{
    CapturePolicy, DEFAULT_COMPILE_PDF_TIMEOUT, PostExitTeardown, RunOutcome, StreamCaps,
    StreamKind, StreamOutcome, run_command_bounded, run_command_bounded_with_teardown,
    run_command_streaming,
};
use crate::workspace::{ThreadData, Workspace, safe_join};
use crate::workspace_ops::git_head_if_card_prereqs_clean;
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::process::Command;
use tokio::sync::watch;

/// Generous default upper bound for interactive/web bound checks (accommodating real Mathlib builds).
pub const DEFAULT_CHECK_TIMEOUT: Duration = Duration::from_secs(600);

#[derive(Debug, Clone, Default)]
pub struct BoundCheckOptions {
    pub timeout: Option<Duration>,
    pub cancel_rx: Option<watch::Receiver<bool>>,
    pub cook_worker: bool,
    pub worker_check: bool,
    pub sandbox_override: SandboxOverride,
}

#[derive(Debug)]
pub enum BoundCheckOutcome {
    Completed(Box<CheckReceipt>),
    Cancelled,
    TimedOut(Duration),
}

const EXIT_BAD_AXIOMS: i32 = 2;
const EXIT_PARSE_OR_SENTINEL: i32 = 3;
const EXIT_MISSING_MODULE: i32 = 4;
const EXIT_FRESH_CHECKER_FAIL: i32 = 5;
const EXIT_BYPASS_OR_PATH_MISMATCH: i32 = 6;

/// Validate that a Lean identifier (`target` or `module`) is a non-empty dot-separated path of
/// ordinary identifier segments with zero whitespace, newlines, quotes, or comment delimiters.
pub fn validate_lean_ident(raw: &str, field: &str) -> Result<()> {
    if raw.is_empty() {
        bail!("invalid Lean {field} ``: must not be empty");
    }
    for seg in raw.split('.') {
        if seg.is_empty() {
            bail!("invalid Lean {field} `{raw}`: empty identifier segment");
        }
        let mut chars = seg.chars();
        let Some(first) = chars.next() else {
            bail!("invalid Lean {field} `{raw}`: empty identifier segment");
        };
        if !(first.is_ascii_alphabetic() || first == '_') {
            bail!("invalid Lean {field} `{raw}`: segment `{seg}` must start with a letter or `_`");
        }
        if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '\'') {
            bail!("invalid Lean {field} `{raw}`: segment `{seg}` contains disallowed characters");
        }
    }
    Ok(())
}

fn is_lake_binary(bin: &str) -> bool {
    Path::new(bin)
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|n| n == "lake" || n == "lake.exe")
}

/// Extract `(exec_bin, prefix_args_ending_with_lake)` when `cmd_parts` invokes `lake` directly
/// (`["lake", "env", "lean"]`) or through a shell wrapper (`nix develop --command lake ...`,
/// `direnv exec . lake ...`, `elan run stable lake ...`).
fn split_lake_command_prefix(cmd_parts: &[String]) -> Option<(&str, Vec<&str>)> {
    let lake_idx = cmd_parts.iter().position(|p| is_lake_binary(p))?;
    let bin = cmd_parts.first()?.as_str();
    let prefix_args: Vec<&str> = cmd_parts[1..=lake_idx].iter().map(String::as_str).collect();
    Some((bin, prefix_args))
}

/// Verify that a Lake `module` name (e.g. `Kott5.Lemma8`) maps directly to `check_path`
/// under the Lake project's configured source roots (when a lakefile exists) or `workdir`,
/// so a card cannot bind `path = "formal/Clean.lean"` while compiling an unrelated `module`.
fn module_matches_check_path(
    ws_root: &Path,
    thread_dir: &Path,
    module: &str,
    check_path: &Path,
) -> bool {
    let mod_segs: Vec<&str> = module.split('.').collect();
    if mod_segs.is_empty() {
        return false;
    }
    let path_comps: Vec<String> = check_path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    if path_comps.len() < mod_segs.len() {
        return false;
    }
    let tail = &path_comps[path_comps.len() - mod_segs.len()..];
    for (i, seg) in mod_segs.iter().enumerate() {
        if i + 1 == mod_segs.len() {
            if tail[i] != format!("{seg}.lean") {
                return false;
            }
        } else if tail[i] != *seg {
            return false;
        }
    }

    let mut mod_rel = PathBuf::new();
    for (i, seg) in mod_segs.iter().enumerate() {
        if i + 1 == mod_segs.len() {
            mod_rel.push(format!("{seg}.lean"));
        } else {
            mod_rel.push(seg);
        }
    }
    let Ok(check_canon) = check_path.canonicalize() else {
        return false;
    };
    let workdir = resolve_lean_workdir(ws_root, thread_dir, check_path);
    let has_lakefile =
        workdir.join("lakefile.toml").is_file() || workdir.join("lakefile.lean").is_file();
    if has_lakefile {
        let roots = crate::lean::lake_source_roots_for_workdir(ws_root, &workdir);
        roots
            .iter()
            .any(|r| r.join(&mod_rel).canonicalize().ok().as_ref() == Some(&check_canon))
    } else {
        workdir
            .canonicalize()
            .is_ok_and(|w| check_canon.starts_with(&w))
    }
}

fn is_safe_lake_lean_arg(arg: &str) -> bool {
    let trimmed = arg.trim();
    if trimmed.is_empty() || trimmed != arg || trimmed.chars().any(char::is_control) {
        return false;
    }
    if matches!(
        trimmed,
        "--json" | "--quiet" | "-q" | "--verbose" | "-v" | "--stats" | "--profile"
    ) {
        return true;
    }
    if let Some(rest) = trimmed
        .strip_prefix("--threads=")
        .or_else(|| trimmed.strip_prefix("-j"))
    {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    if let Some(opt_expr) = trimmed.strip_prefix("-D") {
        let Some((key, val)) = opt_expr.split_once('=') else {
            return false;
        };
        let mut chars = key.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        if !first.is_ascii_alphabetic()
            || !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.'))
        {
            return false;
        }
        let low = key.to_ascii_lowercase();
        if low.contains("skipkerneltc") || low.contains("trust") {
            return false;
        }
        return !val.chars().any(char::is_control);
    }
    false
}

fn toml_value_check_lean_args(val: &toml::Value) -> Option<String> {
    match val {
        toml::Value::Table(map) => {
            for (k, v) in map {
                if matches!(k.as_str(), "moreLeanArgs" | "weakLeanArgs") {
                    let Some(arr) = v.as_array() else {
                        return Some(format!(
                            "`lakefile.toml` `{k}` must be an array of safe Lean option flags"
                        ));
                    };
                    for item in arr {
                        let Some(arg) = item.as_str() else {
                            return Some(format!(
                                "`lakefile.toml` `{k}` contains a non-string entry"
                            ));
                        };
                        if !is_safe_lake_lean_arg(arg) {
                            return Some(format!(
                                "`lakefile.toml` `{k}` contains disallowed Lean flag `{arg}` (only safe `-D<option>=<value>`, `--json`, `--quiet`, `--verbose`, `--stats`, `--profile`, and `--threads`/`-j` flags are permitted)"
                            ));
                        }
                    }
                } else if let Some(err) = toml_value_check_lean_args(v) {
                    return Some(err);
                }
            }
            None
        }
        toml::Value::Array(items) => items.iter().find_map(toml_value_check_lean_args),
        _ => None,
    }
}

fn check_lakefile_toml_dir_field(
    parsed: &toml::Value,
    key: &str,
    lf_toml: &Path,
    must_start_with: &str,
) -> Option<String> {
    let val = parsed.get(key)?;
    let Some(raw) = val.as_str() else {
        return Some(format!(
            "`lakefile.toml` `{key}` in {} must be a string path under `{must_start_with}`",
            lf_toml.display()
        ));
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let rel = Path::new(trimmed);
    if rel.is_absolute()
        || rel
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Some(format!(
            "refusing Lake `{key} = \"{trimmed}\"` in {} escaping package root",
            lf_toml.display()
        ));
    }
    let cleaned = crate::fsutil::lexical_clean_path(rel);
    if !cleaned.starts_with(Path::new(must_start_with)) {
        return Some(format!(
            "refusing Lake `{key} = \"{trimmed}\"` in {} (must stay under `{must_start_with}`)",
            lf_toml.display()
        ));
    }
    None
}

fn check_lakefile_toml_nested_build_dirs(val: &toml::Value, lf_toml: &Path) -> Option<String> {
    match val {
        toml::Value::Table(map) => {
            for (k, v) in map {
                if k == "buildDir" {
                    let Some(raw) = v.as_str() else {
                        return Some(format!(
                            "`lakefile.toml` `buildDir` in {} must be a string path under `.lake/`",
                            lf_toml.display()
                        ));
                    };
                    let trimmed = raw.trim();
                    if !trimmed.is_empty()
                        && let Err(e) = crate::lean::validate_lake_build_dir_str(trimmed, lf_toml)
                    {
                        return Some(e.to_string());
                    }
                } else if let Some(err) = check_lakefile_toml_nested_build_dirs(v, lf_toml) {
                    return Some(err);
                }
            }
            None
        }
        toml::Value::Array(items) => items
            .iter()
            .find_map(|item| check_lakefile_toml_nested_build_dirs(item, lf_toml)),
        _ => None,
    }
}

fn check_lakefile_toml_security(lf_toml: &Path, enforce_kernel_tc: bool) -> Option<String> {
    let bytes = match crate::fsutil::read_regular_file_bounded(
        lf_toml,
        crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
    ) {
        Ok(b) => b,
        Err(e) => {
            return Some(format!(
                "cannot read `lakefile.toml` during Lean bypass scan: {e}"
            ));
        }
    };
    let raw = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => {
            return Some(format!(
                "cannot decode `lakefile.toml` as UTF-8 during Lean bypass scan: {e}"
            ));
        }
    };
    let parsed: toml::Value = match toml::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            return Some(format!(
                "cannot parse `lakefile.toml` during Lean bypass scan: {e}"
            ));
        }
    };
    if let Some(reason) = toml_value_check_lean_args(&parsed) {
        return Some(reason);
    }
    if let Some(reason) = check_lakefile_toml_nested_build_dirs(&parsed, lf_toml) {
        return Some(reason);
    }
    if let Some(reason) = check_lakefile_toml_dir_field(&parsed, "packagesDir", lf_toml, ".lake") {
        return Some(reason);
    }
    if let Some(reason) = check_lakefile_toml_dir_field(&parsed, "binDir", lf_toml, "bin") {
        // Lake resolves `binDir` relative to `buildDir` (default `"bin"` -> `.lake/build/bin`);
        // forbid `..`, absolute paths, or directories outside `bin` / `.lake`.
        if check_lakefile_toml_dir_field(&parsed, "binDir", lf_toml, ".lake").is_some() {
            return Some(reason);
        }
    }
    for lib_key in ["nativeLibDir", "leanLibDir"] {
        if let Some(val) = parsed.get(lib_key) {
            let Some(raw_dir) = val.as_str() else {
                return Some(format!(
                    "`lakefile.toml` `{lib_key}` must be a string path confined inside the build directory"
                ));
            };
            let trimmed = raw_dir.trim();
            let p = Path::new(trimmed);
            let bad = trimmed.is_empty()
                || p.is_absolute()
                || p.components().any(|c| {
                    matches!(
                        c,
                        std::path::Component::ParentDir
                            | std::path::Component::RootDir
                            | std::path::Component::Prefix(_)
                    )
                })
                || matches!(
                    p.components().next(),
                    Some(std::path::Component::Normal(first))
                        if first == ".git" || first == ".evidence"
                );
            if bad {
                return Some(format!(
                    "`lakefile.toml` `{lib_key} = \"{trimmed}\"` must be a relative path confined inside the build directory"
                ));
            }
        }
    }
    if enforce_kernel_tc && toml_value_contains_skip_kernel_tc(&parsed) {
        return Some("`lakefile.toml` enables forbidden `skipKernelTC` Lean option".into());
    }
    None
}

fn check_lakefile_lean_skip_kernel_tc(lf_lean: &Path) -> Option<String> {
    let bytes = match crate::fsutil::read_regular_file_bounded(
        lf_lean,
        crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
    ) {
        Ok(b) => b,
        Err(e) => {
            return Some(format!(
                "cannot read `{}` during Lean bypass scan: {e}",
                lf_lean.display()
            ));
        }
    };
    let raw = match String::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) => {
            return Some(format!(
                "cannot decode `{}` as UTF-8 during Lean bypass scan: {e}",
                lf_lean.display()
            ));
        }
    };
    let cleaned = strip_lean_comments(&raw);
    if cleaned.contains("skipKernelTC") {
        return Some(format!(
            "`{}` enables forbidden `skipKernelTC` Lean option",
            lf_lean.display()
        ));
    }
    None
}

fn check_local_lakefiles_security(
    ws_root_canon: &Path,
    workdir_canon: &Path,
    enforce_kernel_tc: bool,
) -> Option<String> {
    let pkgs = match crate::lean::collect_lake_packages_strict(ws_root_canon, workdir_canon) {
        Ok(pkgs) => pkgs,
        Err(e) => return Some(e.to_string()),
    };
    for pkg in pkgs {
        let lf_toml = pkg.dir.join("lakefile.toml");
        if std::fs::symlink_metadata(&lf_toml).is_ok()
            && let Some(reason) = check_lakefile_toml_security(&lf_toml, enforce_kernel_tc)
        {
            return Some(reason);
        }
        if enforce_kernel_tc {
            let lf_lean = pkg.dir.join("lakefile.lean");
            if std::fs::symlink_metadata(&lf_lean).is_ok()
                && let Some(reason) = check_lakefile_lean_skip_kernel_tc(&lf_lean)
            {
                return Some(reason);
            }
        }
        for cfg_name in &pkg.manifest_config_files {
            let cfg_path = match crate::lean::resolve_manifest_config_file_path(&pkg.dir, cfg_name)
            {
                Ok(p) => p,
                Err(e) => return Some(e.to_string()),
            };
            if cfg_path.extension().and_then(OsStr::to_str) == Some("toml") {
                if let Some(reason) = check_lakefile_toml_security(&cfg_path, enforce_kernel_tc) {
                    return Some(reason);
                }
            } else if enforce_kernel_tc
                && let Some(reason) = check_lakefile_lean_skip_kernel_tc(&cfg_path)
            {
                return Some(reason);
            }
        }
    }
    None
}

fn toml_value_contains_skip_kernel_tc(val: &toml::Value) -> bool {
    match val {
        toml::Value::String(s) => s.contains("skipKernelTC"),
        toml::Value::Array(items) => items.iter().any(toml_value_contains_skip_kernel_tc),
        toml::Value::Table(map) => map
            .iter()
            .any(|(k, v)| k.contains("skipKernelTC") || toml_value_contains_skip_kernel_tc(v)),
        _ => false,
    }
}

const MAX_LOCAL_LEAN_SCAN_FILES: usize = 2048;

fn is_lean_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || matches!(ch, '_' | '\'')
}

/// Match `word` inside `haystack` strictly on Lean identifier word boundaries so `relabel` does
/// not match `elab` and `macroscopic` does not match `macro`.
fn contains_lean_word(haystack: &str, word: &str) -> bool {
    if word.is_empty() {
        return false;
    }
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(word) {
        let pos = start + rel;
        let end = pos + word.len();
        let before_ok = haystack[..pos]
            .chars()
            .next_back()
            .is_none_or(|c| !is_lean_word_char(c));
        let after_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|c| !is_lean_word_char(c));
        if before_ok && after_ok {
            return true;
        }
        start = pos + word.len();
    }
    false
}

fn decode_lean_string_escape(cleaned: &str, idx: usize) -> Option<(char, usize)> {
    let bytes = cleaned.as_bytes();
    if idx + 1 >= bytes.len() || bytes[idx] != b'\\' {
        return None;
    }
    match bytes[idx + 1] {
        b'x' => {
            let hex = cleaned.get(idx + 2..idx + 4)?;
            let cp = u32::from_str_radix(hex, 16).ok()?;
            let ch = char::from_u32(cp)?;
            Some((ch, idx + 4))
        }
        b'u' if bytes.get(idx + 2) == Some(&b'{') => {
            let tail = cleaned.get(idx + 3..)?;
            let end_rel = tail.find('}')?;
            let hex = tail.get(..end_rel)?;
            if hex.is_empty() || hex.len() > 6 {
                return None;
            }
            let cp = u32::from_str_radix(hex, 16).ok()?;
            let ch = char::from_u32(cp)?;
            Some((ch, idx + 3 + end_rel + 1))
        }
        b'u' => {
            let hex = cleaned.get(idx + 2..idx + 6)?;
            let cp = u32::from_str_radix(hex, 16).ok()?;
            let ch = char::from_u32(cp)?;
            Some((ch, idx + 6))
        }
        _ => {
            let esc = cleaned.get(idx + 1..)?.chars().next()?;
            Some((esc, idx + 1 + esc.len_utf8()))
        }
    }
}

/// Detect string literals whose trimmed interior matches `#print`, `#check`, or `#eval`
/// (including spaced syntax literals like `"#print " "axioms "` and hex/unicode escapes like
/// `"\x23print"` or `"\u0023eval"`).
fn has_cmd_syntax_string_literal(cleaned: &str) -> bool {
    let bytes = cleaned.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            i += 1;
            let mut buf = String::new();
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\'
                    && let Some((ch, next_i)) = decode_lean_string_escape(cleaned, i)
                {
                    buf.push(ch);
                    i = next_i;
                    continue;
                }
                if let Some(ch) = cleaned[i..].chars().next() {
                    buf.push(ch);
                    i += ch.len_utf8();
                } else {
                    break;
                }
            }
            if i < bytes.len() {
                i += 1;
            }
            let norm = buf.split_whitespace().collect::<Vec<_>>().join(" ");
            if matches!(norm.as_str(), "#print" | "#check" | "#eval")
                || norm.starts_with("#print ")
                || norm.starts_with("#check ")
                || norm.starts_with("#eval ")
            {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

fn check_lean_text_for_bypass(
    label: &str,
    cleaned: &str,
    enforce_kernel_tc: bool,
) -> Option<String> {
    if enforce_kernel_tc {
        if cleaned.contains("skipKernelTC") {
            return Some(format!(
                "`{label}` contains forbidden `skipKernelTC` option (enable `fresh_checker = true` via `leanchecker --fresh` or remove `skipKernelTC`)"
            ));
        }
        if cleaned.contains("addDeclWithoutChecking")
            || cleaned.contains("lean_add_decl_without_checking")
            || contains_lean_word(cleaned, "addDeclCore")
            || cleaned.contains("Kernel.Environment.addDecl")
            || contains_lean_word(cleaned, "saveModuleData")
            || cleaned.contains("lean_save_module_data")
        {
            return Some(format!(
                "`{label}` contains forbidden unchecked kernel/olean declaration call (`addDeclWithoutChecking` / `addDeclCore` / `Kernel.Environment.addDecl` / `saveModuleData`)"
            ));
        }
    }
    // Always guard against syntax/macro/elab hijacking of `#print axioms`, `#check`, or `#eval`
    // (defense in depth alongside the clean `.olean` kernel-replaying inspector).
    let has_meta_kw = contains_lean_word(cleaned, "macro")
        || contains_lean_word(cleaned, "macro_rules")
        || contains_lean_word(cleaned, "elab")
        || contains_lean_word(cleaned, "elab_rules")
        || contains_lean_word(cleaned, "syntax")
        || contains_lean_word(cleaned, "command_elab");
    if has_meta_kw {
        let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
        let has_cmd_target = cleaned.contains("printAxioms")
            || cleaned.contains("Command.check")
            || cleaned.contains("Command.print")
            || cleaned.contains("Command.eval")
            || cleaned.contains("elabEval")
            || collapsed.contains("print axioms")
            || has_cmd_syntax_string_literal(cleaned);
        if has_cmd_target {
            return Some(format!(
                "`{label}` defines a `macro`/`elab`/`syntax`/`command_elab` referencing `#print`/`#check`/`#eval` (disallowed on verified targets)"
            ));
        }
    }
    None
}

/// Recursively collect local `.lean` files under `dir` up to `max_files`, returning `true` if the
/// scan was truncated or encountered an unreadable directory/entry (fail-closed).
fn collect_local_lean_files(dir: &Path, out: &mut Vec<PathBuf>, max_files: usize) -> bool {
    const MAX_WALK_DEPTH: usize = 32;
    fn walk(dir: &Path, out: &mut Vec<PathBuf>, max_files: usize, depth: usize) -> bool {
        if depth >= MAX_WALK_DEPTH {
            return true;
        }
        let Ok(rd) = std::fs::read_dir(dir) else {
            return true;
        };
        let mut entries: Vec<std::fs::DirEntry> = Vec::new();
        for item in rd {
            match item {
                Ok(e) => entries.push(e),
                Err(_) => return true,
            }
        }
        entries.sort_by_key(|e| e.path());
        for entry in entries {
            let p = entry.path();
            let name = p.file_name().and_then(OsStr::to_str).unwrap_or("");
            if matches!(
                name,
                ".lake" | ".git" | "target" | "build" | ".autocrank-worktrees" | ".direnv"
            ) {
                continue;
            }
            let Ok(ft) = entry.file_type() else {
                return true;
            };
            // Fail closed on symlinks under the Lean project tree: `lake env lean` follows
            // symlinks, so silently skipping them would let an unexamined file bypass scanning.
            if ft.is_symlink() {
                return true;
            }
            if ft.is_dir() {
                if walk(&p, out, max_files, depth + 1) {
                    return true;
                }
            } else if p.is_file() && p.extension().and_then(OsStr::to_str) == Some("lean") {
                if out.len() >= max_files {
                    return true;
                }
                out.push(p);
            }
        }
        false
    }
    walk(dir, out, max_files, 0)
}

fn scan_lean_sources_for_bypass(
    check_path: &Path,
    workdir: &Path,
    extra_pkg_dirs: &[PathBuf],
    extra_import_paths: &[PathBuf],
    fresh_checker: bool,
    is_module_mode: bool,
) -> Option<String> {
    scan_lean_sources_for_bypass_with_cap(
        check_path,
        workdir,
        extra_pkg_dirs,
        extra_import_paths,
        fresh_checker,
        is_module_mode,
        MAX_LOCAL_LEAN_SCAN_FILES,
    )
}

fn scan_lean_sources_for_bypass_with_cap(
    check_path: &Path,
    workdir: &Path,
    extra_pkg_dirs: &[PathBuf],
    extra_import_paths: &[PathBuf],
    fresh_checker: bool,
    is_module_mode: bool,
    max_local_files: usize,
) -> Option<String> {
    let enforce_kernel_tc = !fresh_checker;
    let mut files_to_scan: Vec<PathBuf> = vec![check_path.to_path_buf()];
    files_to_scan.extend(extra_import_paths.iter().cloned());
    let has_lakefile =
        workdir.join("lakefile.toml").is_file() || workdir.join("lakefile.lean").is_file();
    if is_module_mode || has_lakefile {
        let mut local_files = Vec::new();
        let mut scan_roots = vec![workdir.to_path_buf()];
        for d in extra_pkg_dirs {
            if !scan_roots.contains(d) {
                scan_roots.push(d.clone());
            }
        }
        for scan_root in &scan_roots {
            if collect_local_lean_files(scan_root, &mut local_files, max_local_files) {
                return Some(format!(
                    "local Lean source scan under `{}` exceeded {max_local_files} files; refusing unverified partial bypass scan",
                    scan_root.display()
                ));
            }
        }
        files_to_scan.extend(local_files);
    }
    files_to_scan.sort();
    files_to_scan.dedup();
    for p in &files_to_scan {
        let bytes = match crate::fsutil::read_regular_file_bounded(
            p,
            crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
        ) {
            Ok(b) => b,
            Err(e) => {
                let lbl = p
                    .strip_prefix(workdir)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .to_string();
                return Some(format!("cannot read `{lbl}` during Lean bypass scan: {e}"));
            }
        };
        let raw = match String::from_utf8(bytes) {
            Ok(s) => s,
            Err(e) => {
                let lbl = p
                    .strip_prefix(workdir)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .to_string();
                return Some(format!(
                    "cannot decode `{lbl}` as UTF-8 during Lean bypass scan: {e}"
                ));
            }
        };
        let cleaned = strip_lean_comments(&raw);
        let lbl = p
            .strip_prefix(workdir)
            .unwrap_or(p)
            .to_string_lossy()
            .to_string();
        if let Some(reason) = check_lean_text_for_bypass(&lbl, &cleaned, enforce_kernel_tc) {
            return Some(reason);
        }
    }
    let lf_toml = workdir.join("lakefile.toml");
    if std::fs::symlink_metadata(&lf_toml).is_ok()
        && let Some(reason) = check_lakefile_toml_security(&lf_toml, enforce_kernel_tc)
    {
        return Some(reason);
    }
    if enforce_kernel_tc {
        let lf_lean = workdir.join("lakefile.lean");
        if std::fs::symlink_metadata(&lf_lean).is_ok()
            && let Some(reason) = check_lakefile_lean_skip_kernel_tc(&lf_lean)
        {
            return Some(reason);
        }
    }
    None
}

fn generate_lean_nonce() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_ok() {
        hex::encode(bytes)
    } else {
        format!(
            "{:x}{:x}",
            Utc::now().timestamp_nanos_opt().unwrap_or(0),
            std::process::id()
        )
    }
}

fn strip_lean_sentinels(stdout: &str, sig_sentinel: &str, ax_sentinel: &str) -> String {
    stdout
        .lines()
        .filter(|l| {
            let t = l.trim();
            t != sig_sentinel && t != ax_sentinel
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Slice stdout strictly between `sig_sentinel` and `ax_sentinel` (for `#check`), and strictly
/// after `ax_sentinel` (for `#print axioms`), so user `#eval IO.println` calls earlier in the
/// `.lean` file cannot forge either signature or axiom lines.
fn slice_lean_sentinel_regions<'a>(
    stdout: &'a str,
    sig_sentinel: &str,
    ax_sentinel: &str,
) -> Result<(String, String)> {
    let lines: Vec<&'a str> = stdout.lines().collect();
    let sig_idx = lines
        .iter()
        .position(|l| l.trim() == sig_sentinel)
        .ok_or_else(|| {
            anyhow!(
                "Lean stdout missing signature verification sentinel (incomplete elaboration or stdout tampering)"
            )
        })?;
    let ax_rel = lines[sig_idx + 1..]
        .iter()
        .position(|l| l.trim() == ax_sentinel)
        .ok_or_else(|| {
            anyhow!(
                "Lean stdout missing axiom verification sentinel (incomplete elaboration or stdout tampering)"
            )
        })?;
    let ax_idx = sig_idx + 1 + ax_rel;
    let sig_region = lines[sig_idx + 1..ax_idx].join("\n");
    let ax_region = lines[ax_idx + 1..].join("\n");
    Ok((sig_region, ax_region))
}

/// Parse Lean 4 `#print axioms <Target>` output for the specific `target` declaration
/// and verify every axiom is standard. Scans from the bottom and accumulates wrapped multi-line
/// `[a, b, ...]` lists until the closing `]`, failing closed on truncated or empty lists.
pub fn parse_and_validate_lean_axioms(stdout: &str, target: &str) -> Result<(Vec<String>, bool)> {
    let quoted_target = format!("'{target}'");
    let lines: Vec<&str> = stdout.lines().collect();
    for idx in (0..lines.len()).rev() {
        let trimmed = lines[idx].trim();
        let Some(after_target) = trimmed.strip_prefix(&quoted_target) else {
            continue;
        };
        let rest_trimmed = after_target.trim();
        if rest_trimmed == "does not depend on any axioms" {
            return Ok((vec![], true));
        }
        if let Some(rest) = rest_trimmed.strip_prefix("depends on axioms:") {
            let mut buf = rest.trim().to_string();
            let mut next_idx = idx + 1;
            while !buf.contains(']') && next_idx < lines.len() {
                let cont = lines[next_idx].trim();
                if cont.is_empty() {
                    break;
                }
                buf.push(' ');
                buf.push_str(cont);
                next_idx += 1;
            }
            let Some(open) = buf.find('[') else {
                bail!("malformed `#print axioms` output for `{target}`: missing opening `[`");
            };
            let Some(close_rel) = buf[open + 1..].find(']') else {
                bail!("truncated `#print axioms` output for `{target}`: missing closing `]`");
            };
            let inner = &buf[open + 1..open + 1 + close_rel];
            let axioms: Vec<String> = inner
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            if axioms.is_empty() {
                bail!("empty axiom list in `#print axioms` output for `{target}`");
            }
            let valid = axioms
                .iter()
                .all(|a| STANDARD_LEAN_AXIOMS.contains(&a.as_str()));
            return Ok((axioms, valid));
        }
    }
    Err(anyhow!(
        "could not find `#print axioms` output for `{target}` in Lean stdout"
    ))
}

#[cfg(test)]
fn is_lean_axiom_report_line(trimmed: &str) -> bool {
    if !trimmed.starts_with('\'') {
        return false;
    }
    trimmed.contains("' does not depend on any axioms") || trimmed.contains("' depends on axioms:")
}

/// Extract `#check @<Target>` signature from a sentinel-bounded signature region without
/// substring-filtering axiom phrases (so declarations whose type mentions `"does not depend"`
/// or `"depends on axioms"` are preserved verbatim).
fn parse_lean_signature_region(sig_region: &str, target: &str) -> Option<String> {
    let at_prefix = format!("@{target}");
    let mut collecting = false;
    let mut buf = Vec::new();
    for line in sig_region.lines() {
        let trimmed = line.trim();
        if !collecting {
            if trimmed.starts_with(&at_prefix) || trimmed.starts_with(target) {
                collecting = true;
                buf.push(trimmed.to_string());
            }
        } else if trimmed.is_empty() {
            break;
        } else {
            buf.push(trimmed.to_string());
        }
    }
    if buf.is_empty() {
        None
    } else {
        Some(buf.join(" "))
    }
}

/// Extract `#check @<Target>` signature line from Lean output.
#[cfg(test)]
pub fn parse_lean_signature(stdout: &str, target: &str) -> Option<String> {
    let at_prefix = format!("@{target}");
    let mut collecting = false;
    let mut buf = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if (trimmed.starts_with(&at_prefix) || trimmed.starts_with(target))
            && !is_lean_axiom_report_line(trimmed)
        {
            collecting = true;
            buf.push(trimmed.to_string());
            continue;
        }
        if collecting {
            if is_lean_axiom_report_line(trimmed) || trimmed.is_empty() {
                break;
            }
            buf.push(trimmed.to_string());
        }
    }
    if buf.is_empty() {
        None
    } else {
        Some(buf.join(" "))
    }
}

fn tail_string(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        s.to_string()
    } else {
        chars[chars.len() - max_chars..].iter().collect()
    }
}

/// Execute a single bound check for `<thread>/<claim>` without writing `.evidence/`.
/// Used by `run_bound_check` (which persists the receipt) and by automated `cook`/`swarm`
/// workers running `autocrank run-check` in dry-run mode (`AUTOCRANK_COOK_WORKER=1`).
#[cfg(test)]
pub async fn execute_bound_check(
    ws: &Workspace,
    thread_slug: &str,
    claim_id: &str,
    check_id: &str,
) -> Result<CheckReceipt> {
    match execute_bound_check_with_options(
        ws,
        thread_slug,
        claim_id,
        check_id,
        BoundCheckOptions::default(),
    )
    .await?
    {
        BoundCheckOutcome::Completed(rec) => Ok(*rec),
        BoundCheckOutcome::Cancelled => bail!("bound check `{check_id}` cancelled"),
        BoundCheckOutcome::TimedOut(dur) => {
            bail!(
                "bound check `{check_id}` timed out after {}s",
                dur.as_secs()
            )
        }
    }
}

/// Execute a single bound check with process-group cleanup, optional wall-clock timeout
/// (defaulting to `DEFAULT_CHECK_TIMEOUT`), and optional cancellation.
pub async fn execute_bound_check_with_options(
    ws: &Workspace,
    thread_slug: &str,
    claim_id: &str,
    check_id: &str,
    opts: BoundCheckOptions,
) -> Result<BoundCheckOutcome> {
    let thread = ws
        .threads
        .get(thread_slug)
        .ok_or_else(|| anyhow!("unknown thread `{thread_slug}`"))?;
    let claim = thread
        .claims
        .get(claim_id)
        .ok_or_else(|| anyhow!("unknown claim `{thread_slug}/{claim_id}`"))?;
    let matching_specs: Vec<&CheckSpec> = claim
        .frontmatter
        .checks
        .iter()
        .filter(|c| c.id == check_id)
        .collect();
    if matching_specs.len() > 1 {
        bail!("duplicate check id `{check_id}` declared on `{thread_slug}/{claim_id}`");
    }
    let spec = matching_specs
        .first()
        .copied()
        .ok_or_else(|| anyhow!("unknown check `{check_id}` on `{thread_slug}/{claim_id}`"))?;

    let eval = evaluate_workspace(ws);
    let claim_hash = eval
        .card(thread_slug, claim_id)
        .ok_or_else(|| anyhow!("missing evaluation for `{thread_slug}/{claim_id}`"))?
        .merkle_hash
        .clone();
    let check_path = safe_join(&thread.dir, &spec.path)?;
    if !check_path.is_file() {
        bail!("check file not found: {}", check_path.display());
    }
    let (file_hash, lean_import_hashes) =
        compute_check_file_hash_and_imports(&ws.root, &thread.dir, spec)
            .ok_or_else(|| anyhow!("failed to hash check file `{}`", check_path.display()))?;

    let eff_timeout = opts.timeout.unwrap_or(DEFAULT_CHECK_TIMEOUT);
    let t0 = Instant::now();
    let res = match spec.kind {
        CheckKind::FormalProof => {
            match run_lean_formal_check(LeanFormalCtx {
                ws,
                thread,
                spec,
                check_path: &check_path,
                sandbox_override: if opts.worker_check {
                    SandboxOverride::Strict
                } else {
                    opts.sandbox_override
                },
                cook_worker: opts.cook_worker,
                worker_check: opts.worker_check,
                total_timeout: eff_timeout,
                cancel_rx: opts.cancel_rx.clone(),
            })
            .await?
            {
                LeanCheckOutcome::Completed(res) => res,
                LeanCheckOutcome::Cancelled => return Ok(BoundCheckOutcome::Cancelled),
                LeanCheckOutcome::TimedOut => return Ok(BoundCheckOutcome::TimedOut(eff_timeout)),
            }
        }
        CheckKind::Falsification | CheckKind::Sanity => {
            let run = run_script_check_inner(ScriptCheckExecInput {
                ws,
                thread,
                claim_id,
                spec,
                check_path: &check_path,
                eff_timeout,
                worker_check: opts.worker_check,
                cook_worker: opts.cook_worker,
                sandbox_override: opts.sandbox_override,
                print_notices: true,
                cancel_rx: opts.cancel_rx,
            })
            .await?;
            match run.outcome {
                RunOutcome::Completed {
                    status,
                    stdout,
                    stderr,
                } => {
                    let code = status.code().unwrap_or(-1);
                    let stdout_s = String::from_utf8_lossy(&stdout).to_string();
                    let stderr_s = String::from_utf8_lossy(&stderr).to_string();
                    let fk = if code == 0 {
                        None
                    } else {
                        classify_check_failure(spec.kind, code, &stdout_s, &stderr_s)
                    };
                    let is_cx = claim.frontmatter.kind == CardKind::DeadEnd
                        && spec.kind == CheckKind::Falsification
                        && fk == Some(CheckFailureKind::Counterexample);
                    if code != 0 && run.sandboxed && !is_cx {
                        eprintln!(
                            "[autocrank] {}",
                            sandbox_nonzero_exit_hint(run.allow_network)
                        );
                    }
                    LeanCheckResult {
                        passed: code == 0,
                        exit_code: code,
                        stdout: stdout_s,
                        stderr: stderr_s,
                        lean_axioms: None,
                        lean_signature: None,
                    }
                }
                RunOutcome::Cancelled => return Ok(BoundCheckOutcome::Cancelled),
                RunOutcome::TimedOut => return Ok(BoundCheckOutcome::TimedOut(eff_timeout)),
            }
        }
    };
    let duration_ms = t0.elapsed().as_millis() as u64;
    let failure_kind = if res.passed {
        None
    } else {
        classify_check_failure(spec.kind, res.exit_code, &res.stdout, &res.stderr)
    };

    Ok(BoundCheckOutcome::Completed(Box::new(CheckReceipt {
        check_id: spec.id.clone(),
        kind: spec.kind,
        claim_hash,
        file_hash,
        passed: res.passed,
        exit_code: res.exit_code,
        duration_ms,
        ran_at: Utc::now(),
        stdout_tail: tail_string(&res.stdout, 4000),
        stderr_tail: tail_string(&res.stderr, 2000),
        lean_axioms: res.lean_axioms,
        lean_signature: res.lean_signature,
        lean_import_hashes,
        spec_hash: Some(spec.spec_hash()),
        failure_kind,
    })))
}

fn is_disallowed_worker_shell_runner(runner_key: &str, bin: &str) -> bool {
    let key_low = runner_key.trim().to_ascii_lowercase();
    let bin_name = Path::new(bin)
        .file_name()
        .and_then(OsStr::to_str)
        .unwrap_or(bin)
        .to_ascii_lowercase();
    let is_shell = |s: &str| {
        matches!(
            s,
            "sh" | "bash" | "zsh" | "dash" | "fish" | "ksh" | "csh" | "tcsh" | "ash" | "pwsh"
        )
    };
    is_shell(&key_low) || is_shell(&bin_name)
}

fn collect_worker_check_mask_paths(ws: &Workspace, thread: &ThreadData) -> Vec<PathBuf> {
    let ws_root_canon = ws.root.canonicalize().unwrap_or_else(|_| ws.root.clone());
    let thread_dir_canon = thread
        .dir
        .canonicalize()
        .unwrap_or_else(|_| thread.dir.clone());
    let mut mask_paths = collect_workspace_mask_paths(&ws_root_canon);
    for sensitive in [".evidence", ".ledger", "manuscripts", "library"] {
        let p = ws_root_canon.join(sensitive);
        if p.exists() && !mask_paths.contains(&p) {
            mask_paths.push(p);
        }
    }
    let notes_dir = thread_dir_canon.join("notes");
    if notes_dir.exists() && !mask_paths.contains(&notes_dir) {
        mask_paths.push(notes_dir);
    }
    for (slug, td) in &ws.threads {
        if slug != &thread.slug {
            let other = td.dir.canonicalize().unwrap_or_else(|_| td.dir.clone());
            if other.exists() && !mask_paths.contains(&other) {
                mask_paths.push(other);
            }
        }
    }
    mask_paths
}

pub(crate) struct WorkerCheckSandboxInput<'a> {
    pub ws: &'a Workspace,
    pub thread: &'a ThreadData,
    pub claim_id: &'a str,
    pub check_path: Option<&'a Path>,
    pub extra_runner_ro: Option<&'a Path>,
    pub work_tmpfs: Option<(PathBuf, u64, Vec<&'static str>)>,
    pub rw_paths: Vec<PathBuf>,
    pub env_root: Option<SandboxEnvRoot>,
}

/// Build the fail-closed `SandboxSpec` for `SandboxSurface::WorkerCheck`, running from
/// `thread_dir` (matching `autocrank check`), mounting only allowlisted read-only paths
/// (`checks/`, `formal/`, `proofs/`, target card, and the bound check file), and explicitly
/// masking `.evidence/`, `.ledger/`, `notes/`, sibling threads, and any linked-worktree parent.
pub(crate) fn build_worker_check_sandbox_spec(input: WorkerCheckSandboxInput<'_>) -> SandboxSpec {
    let WorkerCheckSandboxInput {
        ws,
        thread,
        claim_id,
        check_path,
        extra_runner_ro,
        work_tmpfs,
        rw_paths,
        env_root,
    } = input;
    let ws_root_canon = ws.root.canonicalize().unwrap_or_else(|_| ws.root.clone());
    let thread_dir_canon = thread
        .dir
        .canonicalize()
        .unwrap_or_else(|_| thread.dir.clone());

    let mut ro_paths = Vec::new();
    for sub in ["checks", "formal", "proofs"] {
        let p = thread_dir_canon.join(sub);
        if p.is_dir() {
            ro_paths.push(p);
        }
    }
    if let Some(extra) = extra_runner_ro {
        ro_paths.push(extra.to_path_buf());
    }
    let mut ro_file_mounts = Vec::new();
    let card_path = thread_dir_canon
        .join("cards")
        .join(format!("{claim_id}.md"));
    if card_path.is_file() {
        ro_file_mounts.push((card_path.clone(), card_path));
    }
    if let Some(cp) = check_path {
        let cp_canon = cp.canonicalize().unwrap_or_else(|_| cp.to_path_buf());
        if cp_canon.is_file() && !ro_paths.iter().any(|r| cp_canon.starts_with(r)) {
            ro_file_mounts.push((cp_canon.clone(), cp_canon));
        }
    }

    let mask_paths = collect_worker_check_mask_paths(ws, thread);

    SandboxSpec {
        surface: SandboxSurface::WorkerCheck,
        network: NetworkPolicy::Deny,
        chdir: thread_dir_canon,
        ws_root_canon: Some(ws_root_canon),
        ro_paths,
        rw_paths,
        ro_file_mounts,
        mask_paths,
        work_tmpfs,
        env_profile: RunnerEnvProfile::CheckScript,
        env_root,
    }
}

struct ScriptCheckExecInput<'a> {
    ws: &'a Workspace,
    thread: &'a ThreadData,
    claim_id: &'a str,
    spec: &'a CheckSpec,
    check_path: &'a Path,
    eff_timeout: Duration,
    worker_check: bool,
    cook_worker: bool,
    sandbox_override: SandboxOverride,
    print_notices: bool,
    cancel_rx: Option<watch::Receiver<bool>>,
}

struct ScriptCheckRun {
    outcome: RunOutcome,
    sandboxed: bool,
    allow_network: bool,
}

async fn run_script_check_inner(input: ScriptCheckExecInput<'_>) -> Result<ScriptCheckRun> {
    let ScriptCheckExecInput {
        ws,
        thread,
        claim_id,
        spec,
        check_path,
        eff_timeout,
        worker_check,
        cook_worker,
        sandbox_override,
        print_notices,
        cancel_rx,
    } = input;

    let runner_key = spec.runner.clone().unwrap_or_else(|| {
        check_path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("sh")
            .to_string()
    });
    let cmd_parts = ws.resolve_runner(thread, &runner_key).ok_or_else(|| {
        anyhow!("no runner configured for `{runner_key}` in project.toml or thread.toml")
    })?;
    crate::settings::verify_or_require_runner_trust(&ws.root, &runner_key, &cmd_parts, false)?;
    let (bin, args) = cmd_parts
        .split_first()
        .ok_or_else(|| anyhow!("empty runner command for `{runner_key}`"))?;
    if worker_check && is_disallowed_worker_shell_runner(&runner_key, bin) {
        bail!(
            "worker check refused shell runner `{runner_key}` (`{bin}`); bind a math runner (python, pari, sage, lean) instead"
        );
    }

    let ws_root_canon = ws.root.canonicalize().unwrap_or_else(|_| ws.root.clone());
    let thread_dir_canon = thread
        .dir
        .canonicalize()
        .unwrap_or_else(|_| thread.dir.clone());
    let (resolved_bin, extra_runner_ro) = resolve_runner_for_workspace(
        &ws_root_canon,
        Some(&thread.slug),
        bin,
        &[thread_dir_canon.as_path(), ws_root_canon.as_path()],
        &format!("failed to spawn runner `{bin}` for {}", spec.path),
    )?;
    if worker_check && is_disallowed_worker_shell_runner(&runner_key, &resolved_bin) {
        bail!("worker check refused resolved shell binary `{resolved_bin}`");
    }
    let check_path_canon = check_path
        .canonicalize()
        .unwrap_or_else(|_| check_path.to_path_buf());
    let mut full_args: Vec<String> = args.to_vec();
    full_args.push(check_path_canon.to_string_lossy().into_owned());
    if worker_check
        && let Some(wrapper) = crate::sandbox::detect_env_wrapper(&resolved_bin, &full_args)
    {
        bail!(
            "worker check refused wrapped runner `{wrapper}` (`{runner_key}`); configure a direct interpreter binary"
        );
    }

    let run_tmp = tempfile::Builder::new()
        .prefix(if worker_check {
            "autocrank-wchk-"
        } else {
            "autocrank-chk-"
        })
        .tempdir()
        .context("failed to create ephemeral check tempdir")?;
    let run_tmp_canon = run_tmp
        .path()
        .canonicalize()
        .unwrap_or_else(|_| run_tmp.path().to_path_buf());
    let sb_cfg = load_effective_sandbox_config(Some(&ws.root));
    let use_bwrap_tmpfs = if worker_check {
        crate::sandbox::resolve_backend(crate::sandbox::SandboxBackendChoice::Auto)
            == SandboxBackend::Bwrap
    } else {
        crate::sandbox::resolve_backend(sb_cfg.backend) == SandboxBackend::Bwrap
    };
    let (rw_paths, work_tmpfs, env_root) = if use_bwrap_tmpfs {
        let sw = PathBuf::from("/tmp/work");
        (
            Vec::new(),
            Some((
                sw.clone(),
                128 * 1024 * 1024,
                vec!["tmp", "home", "dot_sage", "mpl", "cache"],
            )),
            Some(SandboxEnvRoot::InSandbox(sw)),
        )
    } else {
        (
            vec![run_tmp_canon.clone()],
            None,
            Some(SandboxEnvRoot::Host(run_tmp_canon)),
        )
    };
    let (sb_spec, eff_override) = if worker_check {
        (
            build_worker_check_sandbox_spec(WorkerCheckSandboxInput {
                ws,
                thread,
                claim_id,
                check_path: Some(&check_path_canon),
                extra_runner_ro: extra_runner_ro.as_deref(),
                work_tmpfs,
                rw_paths,
                env_root,
            }),
            SandboxOverride::Strict,
        )
    } else {
        let mut ro_paths = vec![ws_root_canon.clone()];
        if let Some(ref extra_ro) = extra_runner_ro {
            ro_paths.push(extra_ro.clone());
        }
        (
            SandboxSpec {
                surface: SandboxSurface::Checks,
                network: NetworkPolicy::Deny,
                chdir: thread_dir_canon,
                ws_root_canon: Some(ws_root_canon),
                ro_paths,
                rw_paths,
                ro_file_mounts: Vec::new(),
                mask_paths: Vec::new(),
                work_tmpfs,
                env_profile: RunnerEnvProfile::CheckScript,
                env_root,
            },
            sandbox_override,
        )
    };
    let mut prepared =
        prepare_sandboxed_command(&sb_spec, &sb_cfg, eff_override, &resolved_bin, &full_args)?;
    if print_notices {
        for notice in &prepared.notices {
            eprintln!("[autocrank] {notice}");
        }
    }
    if cook_worker {
        prepared.command.env(crate::drivers::COOK_WORKER_ENV, "1");
        if let Some(ref ws_c) = sb_spec.ws_root_canon {
            prepared
                .command
                .env(crate::drivers::COOK_WORKTREE_ENV, ws_c);
        }
    }
    let sandboxed = prepared.backend != SandboxBackend::None;
    let allow_network = prepared.allow_network;
    let outcome = run_command_bounded(prepared.command, None, Some(eff_timeout), cancel_rx)
        .await
        .map_err(|e| {
            format_spawn_error(
                bin,
                &format!("failed to spawn runner `{bin}` for {}", spec.path),
                e,
            )
        })?;
    drop(run_tmp);
    Ok(ScriptCheckRun {
        outcome,
        sandboxed,
        allow_network,
    })
}

/// Execute one or all bound checks for `<thread>/<claim>` in dry-run mode under fail-closed
/// `SandboxSurface::WorkerCheck` (zero `.evidence/` writes, zero network, zero shell runners,
/// zero `env_wrapper` bypasses).
pub async fn run_worker_dry_check(
    ws: &Workspace,
    thread_slug: &str,
    claim_id: &str,
    check_id: Option<&str>,
    timeout: Option<Duration>,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<String> {
    let thread = ws
        .threads
        .get(thread_slug)
        .ok_or_else(|| anyhow!("thread `{thread_slug}` not found"))?;
    let claim = thread
        .claims
        .get(claim_id)
        .ok_or_else(|| anyhow!("card `{thread_slug}/{claim_id}` not found"))?;

    let specs: Vec<&CheckSpec> = match check_id {
        Some(id) => {
            let sp = claim
                .frontmatter
                .checks
                .iter()
                .find(|c| c.id == id)
                .ok_or_else(|| anyhow!("check `{id}` not found on `{thread_slug}/{claim_id}`"))?;
            vec![sp]
        }
        None => claim.frontmatter.checks.iter().collect(),
    };
    if specs.is_empty() {
        return Ok("No bound checks declared on this card.".into());
    }

    let eff_timeout = timeout.unwrap_or(Duration::from_secs(60));
    let mut reports = Vec::new();
    for spec in specs {
        let check_path = safe_join(&thread.dir, &spec.path)?;
        if !check_path.is_file() {
            reports.push(format!(
                "[check {}] ERROR: check file not found ({})",
                spec.id, spec.path
            ));
            continue;
        }
        if spec.kind == CheckKind::FormalProof {
            match run_lean_formal_check(LeanFormalCtx {
                ws,
                thread,
                spec,
                check_path: &check_path,
                sandbox_override: SandboxOverride::Strict,
                cook_worker: true,
                worker_check: true,
                total_timeout: eff_timeout,
                cancel_rx: cancel_rx.clone(),
            })
            .await?
            {
                LeanCheckOutcome::Completed(res) => {
                    reports.push(format!(
                        "[check {}] formal_proof {} (exit {})\nstdout:\n{}\nstderr:\n{}",
                        spec.id,
                        if res.passed { "PASSED" } else { "FAILED" },
                        res.exit_code,
                        tail_string(&res.stdout, 2000),
                        tail_string(&res.stderr, 1000)
                    ));
                }
                LeanCheckOutcome::Cancelled => bail!("worker check `{}` cancelled", spec.id),
                LeanCheckOutcome::TimedOut => {
                    reports.push(format!(
                        "[check {}] TIMED OUT after {}s",
                        spec.id,
                        eff_timeout.as_secs()
                    ));
                }
            }
            continue;
        }

        let run = run_script_check_inner(ScriptCheckExecInput {
            ws,
            thread,
            claim_id,
            spec,
            check_path: &check_path,
            eff_timeout,
            worker_check: true,
            cook_worker: true,
            sandbox_override: SandboxOverride::Strict,
            print_notices: false,
            cancel_rx: cancel_rx.clone(),
        })
        .await?;
        match run.outcome {
            RunOutcome::Completed {
                status,
                stdout,
                stderr,
            } => {
                let code = status.code().unwrap_or(-1);
                let out_s = String::from_utf8_lossy(&stdout);
                let err_s = String::from_utf8_lossy(&stderr);
                reports.push(format!(
                    "[check {}] {} (exit {code})\nstdout:\n{}\nstderr:\n{}",
                    spec.id,
                    if code == 0 { "PASSED" } else { "FAILED" },
                    tail_string(&out_s, 2000),
                    tail_string(&err_s, 1000)
                ));
            }
            RunOutcome::Cancelled => bail!("worker check `{}` cancelled", spec.id),
            RunOutcome::TimedOut => {
                reports.push(format!(
                    "[check {}] TIMED OUT after {}s",
                    spec.id,
                    eff_timeout.as_secs()
                ));
            }
        }
    }
    Ok(reports.join("\n\n"))
}

/// Execute a single bound check for `<thread>/<claim>` and persist the receipt in `.evidence/`.
#[cfg(test)]
pub async fn run_bound_check(
    ws: &Workspace,
    thread_slug: &str,
    claim_id: &str,
    check_id: &str,
) -> Result<CheckReceipt> {
    match run_bound_check_with_options(
        ws,
        thread_slug,
        claim_id,
        check_id,
        BoundCheckOptions::default(),
        None,
    )
    .await?
    {
        BoundCheckOutcome::Completed(rec) => Ok(*rec),
        BoundCheckOutcome::Cancelled => bail!("bound check `{check_id}` cancelled"),
        BoundCheckOutcome::TimedOut(dur) => {
            bail!(
                "bound check `{check_id}` timed out after {}s",
                dur.as_secs()
            )
        }
    }
}

/// Persist an already-executed `CheckReceipt` into `.evidence/<thread>/<claim>.json`,
/// acquiring `evidence_lock` strictly around the fast read-modify-write.
pub async fn persist_check_receipt_with_lock(
    ws: &Workspace,
    thread_slug: &str,
    claim_id: &str,
    receipt: &CheckReceipt,
    evidence_lock: Option<&tokio::sync::Mutex<()>>,
) -> Result<()> {
    let (card_kind, statement_hash) = ws
        .threads
        .get(thread_slug)
        .and_then(|t| t.claims.get(claim_id))
        .map(|doc| {
            (
                doc.frontmatter.kind,
                Some(compute_card_statement_hash(
                    doc.frontmatter.kind,
                    &doc.statement_section,
                )),
            )
        })
        .unwrap_or((CardKind::Claim, None));

    let git_sha = if !receipt.passed && !is_dead_end_cx_witness_receipt(card_kind, receipt) {
        git_head_if_card_prereqs_clean(ws, thread_slug, claim_id)
    } else {
        None
    };

    let _ev_guard = match evidence_lock {
        Some(m) => Some(m.lock().await),
        None => None,
    };
    let root = ws.root.clone();
    let thread_owned = thread_slug.to_string();
    let claim_owned = claim_id.to_string();
    let receipt_owned = receipt.clone();
    tokio::task::spawn_blocking(move || -> Result<()> {
        let _locks = crate::fsutil::acquire_domain_locks(
            &root,
            &[
                crate::fsutil::LockDomain::Cards,
                crate::fsutil::LockDomain::Evidence,
            ],
        )?;
        // Re-verify the card still lives at `threads/<thread>/cards/<claim>.md` inside the
        // cross-process lock so a concurrent `card move` or deletion never gets an orphan receipt.
        let cards_dir = crate::fsutil::verify_anchored_dir_chain(
            &root,
            &format!("threads/{thread_owned}/cards"),
        )?;
        let card_path = cards_dir.join(format!("{claim_owned}.md"));
        if !std::fs::symlink_metadata(&card_path)
            .is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
        {
            bail!(
                "card `{thread_owned}/{claim_owned}` no longer exists at `threads/{thread_owned}/cards/{claim_owned}.md` (moved or deleted while check was running); refusing to write orphan receipt"
            );
        }
        let mut ev = crate::workspace::read_evidence_strict(&root, &thread_owned, &claim_owned)?
            .unwrap_or_default();
        ev.record_check_receipt(receipt_owned, card_kind, statement_hash, git_sha);
        let ev_dir = crate::fsutil::verify_anchored_dir_chain(
            &root,
            &format!(".evidence/{thread_owned}"),
        )?;
        let p = ev_dir.join(format!("{claim_owned}.json"));
        if std::fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
            bail!("refusing to write symlinked evidence file {}", p.display());
        }
        let data = serde_json::to_string_pretty(&ev)? + "\n";
        crate::fsutil::atomic_write_bytes(&p, data.as_bytes())
    })
    .await
    .map_err(|e| anyhow!("evidence persistence task failed: {e}"))?
}

/// Like `run_bound_check`, acquiring `evidence_lock` ONLY around the fast `.evidence/`
/// read-modify-write and honoring `BoundCheckOptions` (including cancellation and sandbox override).
pub(crate) async fn run_bound_check_with_options(
    ws: &Workspace,
    thread_slug: &str,
    claim_id: &str,
    check_id: &str,
    opts: BoundCheckOptions,
    evidence_lock: Option<&tokio::sync::Mutex<()>>,
) -> Result<BoundCheckOutcome> {
    let outcome =
        execute_bound_check_with_options(ws, thread_slug, claim_id, check_id, opts).await?;
    if let BoundCheckOutcome::Completed(ref receipt) = outcome {
        persist_check_receipt_with_lock(ws, thread_slug, claim_id, receipt, evidence_lock).await?;
    }
    Ok(outcome)
}

struct LeanCheckResult {
    passed: bool,
    exit_code: i32,
    stdout: String,
    stderr: String,
    lean_axioms: Option<Vec<String>>,
    lean_signature: Option<String>,
}

enum LeanCheckOutcome {
    Completed(LeanCheckResult),
    Cancelled,
    TimedOut,
}

fn lean_preflight_rejection(stderr: String) -> LeanCheckOutcome {
    LeanCheckOutcome::Completed(LeanCheckResult {
        passed: false,
        exit_code: EXIT_BYPASS_OR_PATH_MISMATCH,
        stdout: String::new(),
        stderr,
        lean_axioms: None,
        lean_signature: None,
    })
}

struct LeanFormalCtx<'a> {
    ws: &'a Workspace,
    thread: &'a crate::workspace::ThreadData,
    spec: &'a CheckSpec,
    check_path: &'a Path,
    sandbox_override: SandboxOverride,
    cook_worker: bool,
    worker_check: bool,
    total_timeout: Duration,
    cancel_rx: Option<watch::Receiver<bool>>,
}

struct LeanSandboxStepCtx<'a> {
    ws_root: &'a Path,
    ws_root_canon: &'a Path,
    workdir_canon: &'a Path,
    extra_ro: &'a [PathBuf],
    extra_rw: &'a [PathBuf],
    sandbox_override: SandboxOverride,
    cook_worker: bool,
    worker_mask_paths: Option<&'a [PathBuf]>,
}

fn escape_lean_string_literal(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out
}

fn lean_string_list_literal(items: &[&str]) -> String {
    let inner: Vec<String> = items
        .iter()
        .map(|s| format!("\"{}\"", escape_lean_string_literal(s)))
        .collect();
    format!("[{}]", inner.join(", "))
}

pub(crate) struct LeanInspectorScriptArgs<'a> {
    pub mod_name: &'a str,
    pub target: &'a str,
    pub extra_search_dir: Option<&'a Path>,
    pub local_olean_prefixes: &'a [PathBuf],
    pub replay_only_prefixes: &'a [PathBuf],
    pub allowed_local_mods: &'a [Vec<String>],
    pub sig_sentinel: &'a str,
    pub ax_sentinel: &'a str,
}

/// Build a self-contained `import Lean` inspector script that loads the compiled `.olean` with
/// `(trustLevel := 0) (loadExts := false)` (falling back on pre-4.10 Lean toolchains), replays all
/// target, workspace-local, and unverified materialized package declarations through
/// `Lean.Kernel.Environment.replay` (falling back to `Lean.Environment.replay` on older Lean 4),
/// rejects any replayed non-target local module absent from `allowed_local_mods`, rejects unsafe
/// targets, and emits the dual-sentinel signature and axiom report.
pub(crate) fn build_lean_olean_inspector_script(args: &LeanInspectorScriptArgs<'_>) -> String {
    let LeanInspectorScriptArgs {
        mod_name,
        target,
        extra_search_dir,
        local_olean_prefixes,
        replay_only_prefixes,
        allowed_local_mods,
        sig_sentinel,
        ax_sentinel,
    } = *args;
    let mod_parts: Vec<&str> = mod_name.split('.').collect();
    let target_parts: Vec<&str> = target.split('.').collect();
    let mod_list = lean_string_list_literal(&mod_parts);
    let target_list = lean_string_list_literal(&target_parts);
    let extra_dirs_lit = match extra_search_dir {
        Some(d) => format!(
            "[System.FilePath.mk \"{}\"]",
            escape_lean_string_literal(&d.to_string_lossy())
        ),
        None => "[]".to_string(),
    };
    let prefix_strs: Vec<String> = local_olean_prefixes
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let prefix_refs: Vec<&str> = prefix_strs.iter().map(String::as_str).collect();
    let local_prefixes_lit = lean_string_list_literal(&prefix_refs);
    let replay_only_strs: Vec<String> = replay_only_prefixes
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let replay_only_refs: Vec<&str> = replay_only_strs.iter().map(String::as_str).collect();
    let replay_only_lit = lean_string_list_literal(&replay_only_refs);
    let allowed_mods_lit = {
        let items: Vec<String> = allowed_local_mods
            .iter()
            .map(|segs| {
                let refs: Vec<&str> = segs.iter().map(String::as_str).collect();
                format!("(autocrankMkName {})", lean_string_list_literal(&refs))
            })
            .collect();
        format!("[{}]", items.join(", "))
    };
    let sig_lit = escape_lean_string_literal(sig_sentinel);
    let ax_lit = escape_lean_string_literal(ax_sentinel);
    format!(
        r#"import Lean
open Lean Elab Term in
elab "autocrank_import " mods:term:max : term => do
  try
    elabTerm (← `(Lean.importModules $mods {{}} (trustLevel := 0) (loadExts := false))) none
  catch _ =>
    elabTerm (← `(Lean.importModules $mods {{}} (trustLevel := 0))) none

open Lean Elab Term in
elab "autocrank_replay " pairs:term:max base:term:max target:term:max : term => do
  let keName := Name.str (Name.str (Name.str `Lean "Kernel") "Environment") "replay"
  if (← getEnv).contains keName then
    elabTerm (← `(do
      let m := ($pairs).foldl (fun acc kv => acc.insert kv.1 kv.2) {{}}
      let replayed ← Lean.Kernel.Environment.replay m ($base).toKernelEnv
      pure ((replayed.find? $target).isSome))) none
  else
    elabTerm (← `(do
      let m := ($pairs).foldl (fun acc kv => acc.insert kv.1 kv.2) {{}}
      let replayed ← Lean.Environment.replay m $base
      pure ((replayed.find? $target).isSome))) none

open Lean in
def autocrankMkName (parts : List String) : Name :=
  parts.foldl (fun acc seg => Name.str acc seg) Name.anonymous

open Lean in
def autocrankPathHasPrefix (path prefixDir : String) : Bool :=
  let pref := if prefixDir.endsWith "/" then prefixDir else prefixDir ++ "/"
  path == prefixDir || path.startsWith pref

open Lean in
def autocrankInspect (modName targetName : Name) (extraDirs : List System.FilePath) (localPrefixes : List String) (replayOnlyPrefixes : List String) (allowedLocalMods : List Name) (sigSentinel axSentinel : String) : IO Unit := do
  Lean.initSearchPath (← Lean.getBuildDir) extraDirs
  let env ← autocrank_import #[{{ module := modName }}]
  let mut replaySet : NameSet := NameSet.empty.insert modName
  if !localPrefixes.isEmpty || !replayOnlyPrefixes.isEmpty then
    for i in [:env.header.moduleNames.size] do
      let mname := env.header.moduleNames[i]!
      let (isLocal, isReplayOnly, realPathStr) ← try
        let p ← findOLean mname
        let rp := (← IO.FS.realPath p).toString
        pure (
          localPrefixes.any (fun pref => autocrankPathHasPrefix rp pref),
          replayOnlyPrefixes.any (fun pref => autocrankPathHasPrefix rp pref),
          rp
        )
      catch _ =>
        pure (false, false, "")
      if isLocal then
        if mname != modName && !allowedLocalMods.contains mname then
          throw <| IO.userError s!"local module `{{mname}}` was loaded from `{{realPathStr}}` but is missing from the hashed local import closure"
        replaySet := replaySet.insert mname
      else if isReplayOnly then
        replaySet := replaySet.insert mname
  let mut baseImports : Array Import := #[]
  let mut seenBase : NameSet := {{}}
  let mut newConsts : Array (Name × ConstantInfo) := #[]
  for i in [:env.header.moduleNames.size] do
    let mname := env.header.moduleNames[i]!
    let mdata := env.header.moduleData[i]!
    if replaySet.contains mname then
      for imp in mdata.imports do
        if !replaySet.contains imp.module && !seenBase.contains imp.module then
          seenBase := seenBase.insert imp.module
          baseImports := baseImports.push imp
      for cname in mdata.constNames do
        if let some cinfo := env.find? cname then
          newConsts := newConsts.push (cname, cinfo)
  let baseEnv ← autocrank_import baseImports
  let inReplayed ← autocrank_replay newConsts baseEnv targetName
  let targetInLocal := newConsts.any (fun kv => kv.1 == targetName)
  let some cinfo := env.find? targetName
    | throw <| IO.userError s!"declaration `{{targetName}}` not found"
  if cinfo.isUnsafe || cinfo.isPartial || !inReplayed || !targetInLocal then
    throw <| IO.userError s!"declaration `{{targetName}}` was not certified by kernel replay (unsafe, partial, or skipped)"
  let ((fmt, axs), _) ← (do
    let fmt ← (Meta.ppExpr cinfo.type).run' {{}}
    let axs ← Lean.collectAxioms targetName
    pure (fmt, axs)
  ).toIO {{ fileName := "", fileMap := default }} {{ env := env }}
  IO.println sigSentinel
  IO.println s!"@{{targetName}} : {{fmt.pretty}}"
  IO.println axSentinel
  if axs.isEmpty then
    IO.println s!"'{{targetName}}' does not depend on any axioms"
  else
    let axList := String.intercalate ", " (axs.toList.map toString)
    IO.println s!"'{{targetName}}' depends on axioms: [{{axList}}]"

def autocrankSigSentinel : String := "{sig_lit}"
def autocrankAxSentinel : String := "{ax_lit}"

#eval autocrankInspect (autocrankMkName {mod_list}) (autocrankMkName {target_list}) {extra_dirs_lit} {local_prefixes_lit} {replay_only_lit} {allowed_mods_lit} autocrankSigSentinel autocrankAxSentinel
"#
    )
}

fn parse_lakefile_toml_build_dir(lf_toml: &Path) -> Result<Option<PathBuf>> {
    match std::fs::symlink_metadata(lf_toml) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                bail!("refusing symlink or non-regular {}", lf_toml.display());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("stat {}", lf_toml.display())),
    }
    let bytes = crate::fsutil::read_regular_file_bounded(
        lf_toml,
        crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
    )
    .with_context(|| format!("read {}", lf_toml.display()))?;
    let raw = String::from_utf8(bytes)
        .with_context(|| format!("decode UTF-8 in {}", lf_toml.display()))?;
    let val: toml::Value =
        toml::from_str(&raw).with_context(|| format!("parse {}", lf_toml.display()))?;
    let Some(bd_v) = val.get("buildDir") else {
        return Ok(None);
    };
    let Some(bd) = bd_v.as_str() else {
        bail!(
            "`lakefile.toml` `buildDir` in {} must be a string path under `.lake/`",
            lf_toml.display()
        );
    };
    let trimmed = bd.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    Ok(Some(crate::lean::validate_lake_build_dir_str(
        trimmed, lf_toml,
    )?))
}

fn parse_lakefile_lean_build_dir(lf_lean: &Path) -> Result<Option<PathBuf>> {
    match std::fs::symlink_metadata(lf_lean) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                bail!("refusing symlink or non-regular {}", lf_lean.display());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("stat {}", lf_lean.display())),
    }
    let bytes = crate::fsutil::read_regular_file_bounded(
        lf_lean,
        crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
    )
    .with_context(|| format!("read {}", lf_lean.display()))?;
    let raw = String::from_utf8(bytes)
        .with_context(|| format!("decode UTF-8 in {}", lf_lean.display()))?;
    let cleaned = strip_lean_comments(&raw);
    for line in cleaned.lines() {
        if let Some(idx) = line.find("buildDir")
            && contains_lean_word(line, "buildDir")
        {
            let after = line[idx + "buildDir".len()..].trim_start();
            let Some(rhs) = after.strip_prefix(":=").map(str::trim_start) else {
                continue;
            };
            if let Some(rest) = rhs.strip_prefix('"')
                && let Some(end) = rest.find('"')
            {
                let val = rest[..end].trim();
                if !val.is_empty() {
                    return Ok(Some(crate::lean::validate_lake_build_dir_str(
                        val, lf_lean,
                    )?));
                }
            }
            bail!(
                "unsupported non-literal Lake `buildDir` in {} (use a string literal under `.lake/`, e.g. `buildDir := \".lake/build\"`)",
                lf_lean.display()
            );
        }
    }
    Ok(None)
}

fn parse_lakefile_build_dir_for_pkg(pkg: &crate::lean::DiscoveredLakePackage) -> Result<PathBuf> {
    if let Some(bd) = parse_lakefile_toml_build_dir(&pkg.dir.join("lakefile.toml"))? {
        return Ok(bd);
    }
    if let Some(bd) = parse_lakefile_lean_build_dir(&pkg.dir.join("lakefile.lean"))? {
        return Ok(bd);
    }
    for cfg_name in &pkg.manifest_config_files {
        let cfg_path = crate::lean::resolve_manifest_config_file_path(&pkg.dir, cfg_name)?;
        if cfg_path.extension().and_then(OsStr::to_str) == Some("toml") {
            if let Some(bd) = parse_lakefile_toml_build_dir(&cfg_path)? {
                return Ok(bd);
            }
        } else if let Some(bd) = parse_lakefile_lean_build_dir(&cfg_path)? {
            return Ok(bd);
        }
    }
    Ok(PathBuf::from(".lake/build"))
}

fn verify_existing_lake_subdir_no_symlinks(pkg_dir: &Path, rel_subdir: &Path) -> Result<PathBuf> {
    let mut cur = pkg_dir.to_path_buf();
    for comp in rel_subdir.components() {
        let std::path::Component::Normal(seg) = comp else {
            bail!(
                "refusing non-normal path component in Lake subdir `{}`",
                rel_subdir.display()
            );
        };
        cur.push(seg);
        match std::fs::symlink_metadata(&cur) {
            Ok(md) => {
                if md.file_type().is_symlink() || !md.is_dir() {
                    bail!(
                        "refusing symlink or non-directory Lake path at {}",
                        cur.display()
                    );
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(pkg_dir.join(rel_subdir));
            }
            Err(e) => return Err(e).with_context(|| format!("stat {}", cur.display())),
        }
    }
    cur.canonicalize()
        .with_context(|| format!("canonicalize {}", cur.display()))
}

fn ensure_validated_lake_subdir(
    pkg_dir: &Path,
    rel_subdir: &Path,
    ws_root_canon: &Path,
) -> Result<PathBuf> {
    let mut cur = pkg_dir.to_path_buf();
    for comp in rel_subdir.components() {
        let std::path::Component::Normal(seg) = comp else {
            bail!(
                "refusing non-normal path component in Lake subdir `{}`",
                rel_subdir.display()
            );
        };
        cur.push(seg);
        if let Ok(md) = std::fs::symlink_metadata(&cur) {
            if md.file_type().is_symlink() || !md.is_dir() {
                bail!(
                    "refusing symlink or non-directory Lake path at {}",
                    cur.display()
                );
            }
        } else {
            std::fs::create_dir(&cur)
                .with_context(|| format!("create Lake directory at {}", cur.display()))?;
        }
    }
    let canon = cur
        .canonicalize()
        .with_context(|| format!("canonicalize {}", cur.display()))?;
    if !canon.starts_with(ws_root_canon) && !canon.starts_with(pkg_dir) {
        bail!("refusing Lake path escaping workspace: {}", canon.display());
    }
    Ok(canon)
}

fn ensure_validated_lake_rw_dirs_for_pkg(
    pkg: &crate::lean::DiscoveredLakePackage,
    ws_root_canon: &Path,
) -> Result<Vec<PathBuf>> {
    let build_rel = parse_lakefile_build_dir_for_pkg(pkg)?;
    let mut out = vec![ensure_validated_lake_subdir(
        &pkg.dir,
        &build_rel,
        ws_root_canon,
    )?];
    if pkg.dir.join("lakefile.lean").is_file() || !pkg.manifest_config_files.is_empty() {
        let cfg_dir =
            ensure_validated_lake_subdir(&pkg.dir, Path::new(".lake/config"), ws_root_canon)?;
        if !out.contains(&cfg_dir) {
            out.push(cfg_dir);
        }
    }
    Ok(out)
}

fn collect_validated_lake_rw_dirs(
    ws_root_canon: &Path,
    workdir_canon: &Path,
) -> Result<Vec<PathBuf>> {
    let pkgs = crate::lean::collect_lake_packages_strict(ws_root_canon, workdir_canon)?;
    let mut dirs = Vec::new();
    for pkg in pkgs.iter().filter(|p| p.is_local_workspace_pkg) {
        for d in ensure_validated_lake_rw_dirs_for_pkg(pkg, ws_root_canon)? {
            if !dirs.contains(&d) {
                dirs.push(d);
            }
        }
    }
    Ok(dirs)
}

/// Collect canonical `.olean` output roots belonging to workspace-authored Lean packages
/// (every validated `<pkg>/<buildDir>`, defaulting to `<pkg>/.lake/build`, plus any standalone
/// `.olean` temp dir), explicitly excluding third-party Lake dependencies under `.lake/packages/**`.
fn collect_local_olean_prefixes(
    ws_root_canon: &Path,
    workdir_canon: &Path,
    standalone_dir: Option<&Path>,
) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    if let Some(sd) = standalone_dir {
        out.push(sd.canonicalize().unwrap_or_else(|_| sd.to_path_buf()));
    }
    for pkg in crate::lean::collect_lake_packages_strict(ws_root_canon, workdir_canon)? {
        if !pkg.is_local_workspace_pkg {
            continue;
        }
        let build_rel = parse_lakefile_build_dir_for_pkg(&pkg)?;
        let resolved = verify_existing_lake_subdir_no_symlinks(&pkg.dir, &build_rel)?;
        if !out.contains(&resolved) {
            out.push(resolved);
        }
    }
    Ok(out)
}

/// Return true iff an external `.lake/packages/<dep>` package is backed by a real git checkout
/// inside `.lake/packages/` whose `HEAD` matches the 40-hex `rev` pinned in `lake-manifest.json`.
/// Collect canonical `<pkg>/<buildDir>` prefixes for materialized external packages under
/// `.lake/packages/*` that are NOT backed by a verified git checkout matching `lake-manifest.json`
/// `rev`, so `autocrankInspect` replays their `.olean` declarations through the Lean kernel.
async fn collect_unverified_pkg_replay_prefixes(
    ws_root_canon: &Path,
    workdir_canon: &Path,
) -> Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for pkg in crate::lean::collect_lake_packages_strict(ws_root_canon, workdir_canon)? {
        if pkg.is_local_workspace_pkg || crate::lean::is_verified_lake_git_checkout(&pkg).await {
            continue;
        }
        let build_rel = parse_lakefile_build_dir_for_pkg(&pkg)?;
        let resolved = verify_existing_lake_subdir_no_symlinks(&pkg.dir, &build_rel)?;
        if !out.contains(&resolved) {
            out.push(resolved);
        }
    }
    Ok(out)
}

/// Collect `(allowed_ws_lean_prefixes, strip_ws_lean_prefixes)` for validating `LEAN_PATH` probed
/// from `lake env env`. In standalone mode (`is_module_mode == false`), local workspace build dirs
/// are stripped so stale `.lake/build/*.olean` files can never satisfy standalone imports.
fn collect_workspace_lean_path_policy(
    ws_root_canon: &Path,
    workdir_canon: &Path,
    is_module_mode: bool,
) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let mut allowed = Vec::new();
    let mut stripped = Vec::new();
    for pkg in crate::lean::collect_lake_packages_strict(ws_root_canon, workdir_canon)? {
        let build_rel = parse_lakefile_build_dir_for_pkg(&pkg)?;
        let resolved = verify_existing_lake_subdir_no_symlinks(&pkg.dir, &build_rel)?;
        if !is_module_mode && pkg.is_local_workspace_pkg {
            if !stripped.contains(&resolved) {
                stripped.push(resolved);
            }
        } else if !allowed.contains(&resolved) {
            allowed.push(resolved);
        }
    }
    Ok((allowed, stripped))
}

/// Compute allowed Lean module name segments for every hashed local `.lean` import in
/// `import_paths` against all Lake source roots + `workdir_canon` + `check_path_canon.parent()`.
fn compute_allowed_local_mods(
    ws_root_canon: &Path,
    workdir_canon: &Path,
    check_path_canon: &Path,
    import_paths: &[PathBuf],
) -> Vec<Vec<String>> {
    if import_paths.is_empty() {
        return Vec::new();
    }
    let mut roots = crate::lean::lake_source_roots_for_workdir(ws_root_canon, workdir_canon);
    if !roots.contains(&workdir_canon.to_path_buf()) {
        roots.push(workdir_canon.to_path_buf());
    }
    if let Some(parent) = check_path_canon
        .parent()
        .and_then(|p| p.canonicalize().ok())
        && !roots.contains(&parent)
    {
        roots.push(parent);
    }
    let mut out: std::collections::BTreeSet<Vec<String>> = std::collections::BTreeSet::new();
    for imp in import_paths {
        for r in &roots {
            if let Ok(rel) = imp.strip_prefix(r) {
                let mut segs: Vec<String> = rel
                    .components()
                    .filter_map(|c| match c {
                        std::path::Component::Normal(s) => s.to_str().map(String::from),
                        _ => None,
                    })
                    .collect();
                if let Some(last) = segs.last_mut()
                    && let Some(stem) = last.strip_suffix(".lean")
                    && !stem.is_empty()
                {
                    *last = stem.to_string();
                    out.insert(segs);
                }
            }
        }
    }
    out.into_iter().collect()
}

#[derive(Debug, Clone)]
struct ProbedLakeEnv {
    lean_path: Option<String>,
    probed_path: Option<String>,
    ld_library_path: Option<String>,
    dyld_library_path: Option<String>,
    extra_ro_dirs: Vec<PathBuf>,
}

struct LakeEnvSplit<'a> {
    wrapper: Option<(&'a str, Vec<&'a str>)>,
    lake_bin: &'a str,
    lake_prefix_args: Vec<&'a str>,
    lean_tail: Vec<String>,
}

fn split_lake_env_command<'a>(
    cmd_parts: &'a [String],
    resolved_bin: &'a str,
) -> Option<LakeEnvSplit<'a>> {
    let lake_idx = cmd_parts.iter().position(|p| is_lake_binary(p))?;
    if cmd_parts.get(lake_idx + 1).map(String::as_str) != Some("env") {
        return None;
    }
    let wrapper = if lake_idx == 0 {
        None
    } else {
        Some((
            resolved_bin,
            cmd_parts[1..lake_idx]
                .iter()
                .map(String::as_str)
                .collect::<Vec<_>>(),
        ))
    };
    let lake_prefix_args = cmd_parts[1..=lake_idx]
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>();
    let lean_tail = cmd_parts[lake_idx + 2..].to_vec();
    Some(LakeEnvSplit {
        wrapper,
        lake_bin: resolved_bin,
        lake_prefix_args,
        lean_tail,
    })
}

struct SearchPathPolicy<'a> {
    ws_root_canon: &'a Path,
    workdir_canon: &'a Path,
    allowed_roots: &'a [PathBuf],
    allowed_ws_prefixes: &'a [PathBuf],
    strip_ws_prefixes: &'a [PathBuf],
    allow_workspace: bool,
}

fn is_trusted_lean_search_dir(dir: &Path, policy: &SearchPathPolicy<'_>) -> Option<PathBuf> {
    if !dir.is_absolute()
        || dir
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return None;
    }
    let resolved = if dir.exists() {
        dir.canonicalize().ok()?
    } else {
        // Non-existent `.lake/build/lib/lean` subdir before first build: verify nearest existing ancestor.
        let mut cur = dir;
        while !cur.exists() {
            cur = cur.parent()?;
        }
        let anc = cur.canonicalize().ok()?;
        let tail = dir.strip_prefix(cur).ok()?;
        anc.join(tail)
    };
    let in_workspace =
        resolved.starts_with(policy.ws_root_canon) || resolved.starts_with(policy.workdir_canon);
    if in_workspace {
        if !policy.allow_workspace {
            return None;
        }
        if policy
            .allowed_ws_prefixes
            .iter()
            .any(|pref| resolved.starts_with(pref))
        {
            return Some(resolved);
        }
        return None;
    }
    let home_canon = std::env::var_os("HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .map(|h| h.canonicalize().unwrap_or(h));
    let cfg_canon = crate::fsutil::autocrank_config_root().map(|c| c.canonicalize().unwrap_or(c));
    if crate::sandbox::is_forbidden_extra_mount(
        &resolved,
        home_canon.as_deref(),
        cfg_canon.as_deref(),
        &[],
        Some(policy.ws_root_canon),
        false,
    ) {
        return None;
    }
    if resolved.starts_with(Path::new("/nix/store"))
        || resolved.starts_with(Path::new("/usr"))
        || resolved.starts_with(Path::new("/opt/homebrew"))
        || policy.allowed_roots.iter().any(|r| resolved.starts_with(r))
    {
        Some(resolved)
    } else {
        None
    }
}

fn validate_probed_search_path(
    raw: &str,
    policy: &SearchPathPolicy<'_>,
    extra_ro_dirs: &mut Vec<PathBuf>,
) -> Result<Option<String>> {
    let mut kept = Vec::new();
    for entry in std::env::split_paths(raw) {
        if entry.as_os_str().is_empty() {
            continue;
        }
        let resolved_hint = entry.canonicalize().unwrap_or_else(|_| entry.clone());
        let entry_in_ws = resolved_hint.starts_with(policy.ws_root_canon)
            || resolved_hint.starts_with(policy.workdir_canon)
            || entry.starts_with(policy.ws_root_canon)
            || entry.starts_with(policy.workdir_canon);
        if entry_in_ws {
            if !policy.allow_workspace {
                // Legitimate `lake env` prepends `<pkg>/.lake/build/lib` to `LD_LIBRARY_PATH` /
                // `DYLD_LIBRARY_PATH`; strip workspace-controlled native lib dirs so `lean` and
                // `leanchecker` never dynamically load untrusted workspace shared libraries.
                continue;
            }
            if policy
                .strip_ws_prefixes
                .iter()
                .any(|pref| resolved_hint.starts_with(pref) || entry.starts_with(pref))
            {
                // Standalone checks omit `lake build`: strip workspace-local `.lake/build` dirs
                // from `LEAN_PATH` so stale local `.olean` files cannot satisfy standalone imports.
                continue;
            }
        }
        let Some(canon) = is_trusted_lean_search_dir(&entry, policy) else {
            bail!(
                "refusing untrusted directory `{}` in Lake-probed search path (outside allowed Lean toolchain, validated Lake build dirs, and system roots)",
                entry.display()
            );
        };
        if canon.is_dir()
            && !canon.starts_with(policy.ws_root_canon)
            && !extra_ro_dirs.contains(&canon)
        {
            extra_ro_dirs.push(canon.clone());
        }
        kept.push(canon);
    }
    if kept.is_empty() {
        return Ok(None);
    }
    let joined = std::env::join_paths(kept).context("join validated search path")?;
    Ok(Some(joined.to_string_lossy().into_owned()))
}

fn is_overbroad_lean_sysroot_prefix(prefix: &Path) -> bool {
    let home_canon = std::env::var_os("HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .map(|h| h.canonicalize().unwrap_or(h));
    let cfg_canon = crate::fsutil::autocrank_config_root().map(|c| c.canonicalize().unwrap_or(c));
    if crate::sandbox::is_forbidden_extra_mount(
        prefix,
        home_canon.as_deref(),
        cfg_canon.as_deref(),
        &[],
        None,
        false,
    ) {
        return true;
    }
    if matches!(prefix.to_str(), Some("/opt" | "/var" | "/usr/local")) {
        return true;
    }
    if let Some(ref h) = home_canon
        && (prefix == h.join(".local") || prefix == h.join("bin"))
    {
        return true;
    }
    false
}

fn collect_trusted_lean_sysroots(
    resolved_bin: &str,
    ws_root_canon: &Path,
    workdir_canon: &Path,
) -> Vec<PathBuf> {
    let mut roots = Vec::new();
    let caches = crate::sandbox::collect_lean_toolchain_dirs(&[]);
    if let Some(elan) = caches.elan_home {
        roots.push(elan);
    }
    if let Some(lc) = caches.lake_cache_dir {
        roots.push(lc);
    }
    let mut push_bin_prefix = |bin_path: &Path| {
        if let Ok(c) = bin_path.canonicalize()
            && !c.starts_with(ws_root_canon)
            && !c.starts_with(workdir_canon)
            && let Some(prefix) = c.parent().and_then(Path::parent)
            && !is_overbroad_lean_sysroot_prefix(prefix)
            && !roots.contains(&prefix.to_path_buf())
        {
            roots.push(prefix.to_path_buf());
        }
    };
    if resolved_bin.contains('/') || resolved_bin.contains('\\') {
        push_bin_prefix(Path::new(resolved_bin));
    }
    if let Some(host_path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&host_path) {
            let cand = dir.join("lean");
            if is_executable_file(&cand) {
                push_bin_prefix(&cand);
                break;
            }
        }
    }
    roots
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(md) = std::fs::metadata(path) else {
        return false;
    };
    if !md.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        md.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn is_trusted_probed_tool_dir(
    dir: &Path,
    ws_root_canon: &Path,
    workdir_canon: &Path,
    allowed_roots: &[PathBuf],
    host_path_dirs: &[PathBuf],
) -> bool {
    if !dir.is_absolute()
        || dir
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    let Ok(canon) = dir.canonicalize() else {
        return false;
    };
    // Never resolve `lean` or `leanchecker` from inside the untrusted workspace or workdir
    // (defeats `.lake/build/bin/lean` and `binDir = "../../fakebin"` hijacks!).
    if canon.starts_with(ws_root_canon) || canon.starts_with(workdir_canon) {
        return false;
    }
    canon.starts_with(Path::new("/nix/store"))
        || canon.starts_with(Path::new("/usr"))
        || canon.starts_with(Path::new("/opt/homebrew"))
        || allowed_roots.iter().any(|r| canon.starts_with(r))
        || host_path_dirs.contains(&canon)
}

/// Run a dedicated stdin-free `<lake> env env` probe so `autocrankInspect` and `leanchecker`
/// obtain validated `LEAN_PATH` / library paths without ever running `lake` during inspection
/// or piping random nonces through `lake`.
async fn probe_lake_env(
    step: &LeanSandboxStepCtx<'_>,
    lake_bin: &str,
    lake_prefix_args: &[&str],
    is_module_mode: bool,
    rem: Duration,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<std::result::Result<ProbedLakeEnv, LeanCheckOutcome>> {
    if rem.is_zero() {
        return Ok(Err(LeanCheckOutcome::TimedOut));
    }
    let mut probe_args: Vec<String> = lake_prefix_args.iter().map(|s| (*s).to_string()).collect();
    probe_args.push("env".into());
    probe_args.push("env".into());
    let (prepared, _tmp) = prepare_lean_sandboxed_cmd(step, lake_bin, &probe_args)?;
    let (status, raw_out, raw_err) =
        match run_command_bounded(prepared.command, None, Some(rem), cancel_rx)
            .await
            .with_context(|| {
                format!(
                    "failed to probe Lake environment via `{lake_bin} {}`",
                    probe_args.join(" ")
                )
            })? {
            RunOutcome::Completed {
                status,
                stdout,
                stderr,
            } => (status, stdout, stderr),
            RunOutcome::Cancelled => return Ok(Err(LeanCheckOutcome::Cancelled)),
            RunOutcome::TimedOut => return Ok(Err(LeanCheckOutcome::TimedOut)),
        };
    if !status.success() {
        return Ok(Err(LeanCheckOutcome::Completed(LeanCheckResult {
            passed: false,
            exit_code: status.code().unwrap_or(EXIT_BYPASS_OR_PATH_MISMATCH),
            stdout: String::from_utf8_lossy(&raw_out).to_string(),
            stderr: format!(
                "[autocrank] `lake env env` probe failed:\n{}",
                String::from_utf8_lossy(&raw_err)
            ),
            lean_axioms: None,
            lean_signature: None,
        })));
    }
    let mut lean_path_raw: Option<String> = None;
    let mut probed_path: Option<String> = None;
    let mut ld_raw: Option<String> = None;
    let mut dyld_raw: Option<String> = None;
    for line in String::from_utf8_lossy(&raw_out).lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k {
            "LEAN_PATH" if !v.is_empty() => lean_path_raw = Some(v.to_string()),
            "PATH" if !v.is_empty() => probed_path = Some(v.to_string()),
            "LD_LIBRARY_PATH" if !v.is_empty() => ld_raw = Some(v.to_string()),
            "DYLD_LIBRARY_PATH" if !v.is_empty() => dyld_raw = Some(v.to_string()),
            _ => {}
        }
    }
    let allowed_roots =
        collect_trusted_lean_sysroots(lake_bin, step.ws_root_canon, step.workdir_canon);
    let (allowed_ws_lean, strip_ws_lean) =
        collect_workspace_lean_path_policy(step.ws_root_canon, step.workdir_canon, is_module_mode)?;
    let mut extra_ro_dirs = Vec::new();
    let lean_policy = SearchPathPolicy {
        ws_root_canon: step.ws_root_canon,
        workdir_canon: step.workdir_canon,
        allowed_roots: &allowed_roots,
        allowed_ws_prefixes: &allowed_ws_lean,
        strip_ws_prefixes: &strip_ws_lean,
        allow_workspace: true,
    };
    let lib_policy = SearchPathPolicy {
        ws_root_canon: step.ws_root_canon,
        workdir_canon: step.workdir_canon,
        allowed_roots: &allowed_roots,
        allowed_ws_prefixes: &[],
        strip_ws_prefixes: &[],
        allow_workspace: false,
    };
    let lean_path = match lean_path_raw {
        Some(raw) => validate_probed_search_path(&raw, &lean_policy, &mut extra_ro_dirs)?,
        None => None,
    };
    let ld_library_path = match ld_raw {
        Some(raw) => validate_probed_search_path(&raw, &lib_policy, &mut extra_ro_dirs)?,
        None => None,
    };
    let dyld_library_path = match dyld_raw {
        Some(raw) => validate_probed_search_path(&raw, &lib_policy, &mut extra_ro_dirs)?,
        None => None,
    };
    Ok(Ok(ProbedLakeEnv {
        lean_path,
        probed_path,
        ld_library_path,
        dyld_library_path,
        extra_ro_dirs,
    }))
}

fn resolve_tool_from_probed_env(
    tool_name: &str,
    lake_bin: &str,
    probed: &ProbedLakeEnv,
    ws_root_canon: &Path,
    workdir_canon: &Path,
) -> (String, Option<PathBuf>) {
    if !tool_name.contains('/') && !tool_name.contains('\\') {
        // Explicit user-approved custom Lake path (contains `/` or `\`): check its sibling dir
        // first without dereferencing symlinks so multi-call shims preserve `argv[0]`.
        if (lake_bin.contains('/') || lake_bin.contains('\\'))
            && let Some(parent) = Path::new(lake_bin).parent()
        {
            let sib = parent.join(tool_name);
            if is_executable_file(&sib) {
                let extra_ro = (!sib.starts_with(ws_root_canon)
                    && sib
                        .symlink_metadata()
                        .is_ok_and(|m| !m.file_type().is_symlink()))
                .then(|| sib.clone());
                return (sib.to_string_lossy().into_owned(), extra_ro);
            }
        }
        // For bare allowlisted `lake`, ONLY accept `probed_path` entries strictly outside the
        // workspace/workdir and inside trusted toolchain/system/host-PATH roots, preserving
        // symlink `argv[0]` for multi-call `elan` proxies.
        if let Some(ref pp) = probed.probed_path {
            let allowed_roots =
                collect_trusted_lean_sysroots(lake_bin, ws_root_canon, workdir_canon);
            let host_path_dirs: Vec<PathBuf> = std::env::var_os("PATH")
                .map(|p| {
                    std::env::split_paths(&p)
                        .filter_map(|d| d.canonicalize().ok())
                        .filter(|d| !d.starts_with(ws_root_canon) && !d.starts_with(workdir_canon))
                        .collect()
                })
                .unwrap_or_default();
            for dir in std::env::split_paths(pp) {
                if !is_trusted_probed_tool_dir(
                    &dir,
                    ws_root_canon,
                    workdir_canon,
                    &allowed_roots,
                    &host_path_dirs,
                ) {
                    continue;
                }
                let cand = dir.join(tool_name);
                if is_executable_file(&cand) {
                    let extra_ro = (!cand.starts_with(ws_root_canon)
                        && cand
                            .symlink_metadata()
                            .is_ok_and(|m| !m.file_type().is_symlink()))
                    .then(|| cand.clone());
                    return (cand.to_string_lossy().into_owned(), extra_ro);
                }
            }
        }
    }
    (tool_name.to_string(), None)
}

struct DecoupledLeanResolveCtx<'a> {
    ws_root_canon: &'a Path,
    workdir_canon: &'a Path,
    resolved_bin: &'a str,
    args: &'a [String],
    lake_env_split: Option<&'a LakeEnvSplit<'a>>,
    probed_env: Option<&'a ProbedLakeEnv>,
    compiled_extra_search: Option<&'a Path>,
    runner_extra_ro: &'a [PathBuf],
}

fn resolve_decoupled_lean_invocation(
    ctx: &DecoupledLeanResolveCtx<'_>,
) -> (String, Vec<String>, Vec<PathBuf>) {
    let DecoupledLeanResolveCtx {
        ws_root_canon,
        workdir_canon,
        resolved_bin,
        args,
        lake_env_split,
        probed_env,
        compiled_extra_search,
        runner_extra_ro,
    } = *ctx;
    let mut extra_ro: Vec<PathBuf> = compiled_extra_search
        .map(Path::to_path_buf)
        .into_iter()
        .collect();
    extra_ro.extend(runner_extra_ro.iter().cloned());
    let (lean_bin, lean_args): (String, Vec<String>) =
        if let (Some(split), Some(probed)) = (lake_env_split, probed_env) {
            for d in &probed.extra_ro_dirs {
                if !extra_ro.contains(d) {
                    extra_ro.push(d.clone());
                }
            }
            let lean_tool = split
                .lean_tail
                .first()
                .map(String::as_str)
                .unwrap_or("lean");
            let lean_tail_rest = if split.lean_tail.len() > 1 {
                split.lean_tail[1..].to_vec()
            } else {
                Vec::new()
            };
            if let Some((wb, ref wargs)) = split.wrapper {
                let mut a: Vec<String> = wargs.iter().map(|s| (*s).to_string()).collect();
                a.push(lean_tool.to_string());
                a.extend(lean_tail_rest);
                (wb.to_string(), a)
            } else {
                let (resolved_lean, lean_ro) = resolve_tool_from_probed_env(
                    lean_tool,
                    split.lake_bin,
                    probed,
                    ws_root_canon,
                    workdir_canon,
                );
                if let Some(p) = lean_ro
                    && !extra_ro.contains(&p)
                {
                    extra_ro.push(p);
                }
                (resolved_lean, lean_tail_rest)
            }
        } else {
            (resolved_bin.to_string(), args.to_vec())
        };
    (lean_bin, lean_args, extra_ro)
}

async fn probe_lake_env_if_needed(
    step: &LeanSandboxStepCtx<'_>,
    lake_env_split: Option<&LakeEnvSplit<'_>>,
    is_module_mode: bool,
    rem: Duration,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<std::result::Result<Option<ProbedLakeEnv>, LeanCheckOutcome>> {
    let Some(split) = lake_env_split else {
        return Ok(Ok(None));
    };
    match probe_lake_env(
        step,
        split.lake_bin,
        &split.lake_prefix_args,
        is_module_mode,
        rem,
        cancel_rx,
    )
    .await?
    {
        Ok(env) => Ok(Ok(Some(env))),
        Err(early) => Ok(Err(early)),
    }
}

struct ParsedLeanInspect {
    clean_stdout: String,
    stderr: String,
    axioms: Vec<String>,
    sig: Option<String>,
}

fn parse_lean_inspect_output(
    code: i32,
    raw_stdout: &[u8],
    raw_stderr: &[u8],
    target: &str,
    sig_sentinel: &str,
    ax_sentinel: &str,
) -> std::result::Result<ParsedLeanInspect, LeanCheckOutcome> {
    let stdout = String::from_utf8_lossy(raw_stdout).to_string();
    let stderr = String::from_utf8_lossy(raw_stderr).to_string();
    let clean_stdout = strip_lean_sentinels(&stdout, sig_sentinel, ax_sentinel);
    if code != 0 {
        return Err(LeanCheckOutcome::Completed(LeanCheckResult {
            passed: false,
            exit_code: code,
            stdout: clean_stdout,
            stderr,
            lean_axioms: None,
            lean_signature: None,
        }));
    }
    let (sig_region, ax_region) =
        match slice_lean_sentinel_regions(&stdout, sig_sentinel, ax_sentinel) {
            Ok(regions) => regions,
            Err(e) => {
                return Err(LeanCheckOutcome::Completed(LeanCheckResult {
                    passed: false,
                    exit_code: EXIT_PARSE_OR_SENTINEL,
                    stdout: clean_stdout,
                    stderr: format!("{stderr}\n[autocrank] {e}"),
                    lean_axioms: None,
                    lean_signature: None,
                }));
            }
        };
    let sig = parse_lean_signature_region(&sig_region, target);
    if sig.is_none() {
        return Err(LeanCheckOutcome::Completed(LeanCheckResult {
            passed: false,
            exit_code: EXIT_PARSE_OR_SENTINEL,
            stdout: clean_stdout,
            stderr: format!(
                "{stderr}\n[autocrank] could not extract Lean signature for `{target}` from inspector output"
            ),
            lean_axioms: None,
            lean_signature: None,
        }));
    }
    let (axioms, valid) = match parse_and_validate_lean_axioms(&ax_region, target) {
        Ok(pair) => pair,
        Err(e) => {
            return Err(LeanCheckOutcome::Completed(LeanCheckResult {
                passed: false,
                exit_code: EXIT_PARSE_OR_SENTINEL,
                stdout: clean_stdout,
                stderr: format!("{stderr}\n[autocrank] {e}"),
                lean_axioms: None,
                lean_signature: sig,
            }));
        }
    };
    if !valid {
        return Err(LeanCheckOutcome::Completed(LeanCheckResult {
            passed: false,
            exit_code: EXIT_BAD_AXIOMS,
            stdout: clean_stdout,
            stderr,
            lean_axioms: Some(axioms),
            lean_signature: sig,
        }));
    }
    Ok(ParsedLeanInspect {
        clean_stdout,
        stderr,
        axioms,
        sig,
    })
}

fn apply_probed_lake_env(cmd: &mut Command, probed: &ProbedLakeEnv) {
    if let Some(ref lp) = probed.lean_path {
        cmd.env("LEAN_PATH", lp);
    }
    if let Some(ref ld) = probed.ld_library_path {
        cmd.env("LD_LIBRARY_PATH", ld);
    }
    if let Some(ref dyld) = probed.dyld_library_path {
        cmd.env("DYLD_LIBRARY_PATH", dyld);
    }
}

fn lean_sandbox_will_isolate(
    ws_root: &Path,
    override_mode: SandboxOverride,
    bin: &str,
    args: &[String],
) -> bool {
    if override_mode == SandboxOverride::NoSandbox {
        return false;
    }
    let sb_cfg = load_effective_sandbox_config(Some(ws_root));
    if sb_cfg.backend == crate::sandbox::SandboxBackendChoice::Off {
        return false;
    }
    if override_mode == SandboxOverride::Default
        && sb_cfg.surface_policy(SandboxSurface::Checks)
            == crate::sandbox::SandboxSurfacePolicy::Off
    {
        return false;
    }
    if crate::sandbox::detect_env_wrapper(bin, args).is_some() {
        return false;
    }
    crate::sandbox::resolve_backend(sb_cfg.backend) != SandboxBackend::None
}

fn prepare_lean_sandboxed_cmd(
    step: &LeanSandboxStepCtx<'_>,
    bin: &str,
    args: &[String],
) -> Result<(crate::sandbox::PreparedSandboxCommand, tempfile::TempDir)> {
    let is_worker_check = step.worker_mask_paths.is_some();
    if is_worker_check {
        if is_disallowed_worker_shell_runner("lean", bin) {
            bail!(
                "worker check refused shell Lean runner `{bin}`; configure a direct `lake`/`lean` binary"
            );
        }
        if let Some(wrapper) = crate::sandbox::detect_env_wrapper(bin, args) {
            bail!(
                "worker check refused wrapped Lean runner `{wrapper}`; configure a direct `lake`/`lean` binary"
            );
        }
    }
    let run_tmp = tempfile::Builder::new()
        .prefix("autocrank-lean-")
        .tempdir()
        .context("failed to create ephemeral Lean scratch tempdir")?;
    let run_tmp_canon = run_tmp
        .path()
        .canonicalize()
        .unwrap_or_else(|_| run_tmp.path().to_path_buf());
    let sb_cfg = load_effective_sandbox_config(Some(step.ws_root));
    let use_bwrap_tmpfs = if is_worker_check {
        crate::sandbox::detect_backend() == SandboxBackend::Bwrap
    } else {
        crate::sandbox::resolve_backend(sb_cfg.backend) == SandboxBackend::Bwrap
    };
    let mut ro_paths = if is_worker_check {
        vec![step.workdir_canon.to_path_buf()]
    } else {
        let mut r = vec![step.ws_root_canon.to_path_buf()];
        if !step.workdir_canon.starts_with(step.ws_root_canon) {
            r.push(step.workdir_canon.to_path_buf());
        }
        r
    };
    for p in step.extra_ro {
        if !ro_paths.contains(p) {
            ro_paths.push(p.clone());
        }
    }
    let mut rw_paths: Vec<PathBuf> = step.extra_rw.to_vec();
    let (work_tmpfs, env_root) = if use_bwrap_tmpfs {
        let sw = PathBuf::from("/tmp/work");
        (
            Some((sw.clone(), 256 * 1024 * 1024, vec!["tmp", "home", "cache"])),
            Some(SandboxEnvRoot::InSandbox(sw)),
        )
    } else {
        rw_paths.push(run_tmp_canon.clone());
        (None, Some(SandboxEnvRoot::Host(run_tmp_canon)))
    };
    let (surface, mask_paths, eff_override) = match step.worker_mask_paths {
        Some(masks) => (
            SandboxSurface::WorkerCheck,
            masks.to_vec(),
            SandboxOverride::Strict,
        ),
        None => (SandboxSurface::Checks, Vec::new(), step.sandbox_override),
    };
    let sb_spec = SandboxSpec {
        surface,
        network: NetworkPolicy::Deny,
        chdir: step.workdir_canon.to_path_buf(),
        ws_root_canon: Some(step.ws_root_canon.to_path_buf()),
        ro_paths,
        rw_paths,
        ro_file_mounts: Vec::new(),
        mask_paths,
        work_tmpfs,
        env_profile: RunnerEnvProfile::LeanFormal,
        env_root,
    };
    let mut prepared = prepare_sandboxed_command(&sb_spec, &sb_cfg, eff_override, bin, args)?;
    for notice in &prepared.notices {
        eprintln!("[autocrank] {notice}");
    }
    if step.cook_worker {
        prepared.command.env(crate::drivers::COOK_WORKER_ENV, "1");
        prepared
            .command
            .env(crate::drivers::COOK_WORKTREE_ENV, step.ws_root_canon);
    }
    Ok((prepared, run_tmp))
}

struct LeanBuildArtifact {
    inspect_mod: String,
    extra_search_dir: Option<PathBuf>,
    local_olean_prefixes: Vec<PathBuf>,
    _standalone_olean_tmp: Option<tempfile::TempDir>,
}

struct LeanCompileInput<'a> {
    ws_root: &'a Path,
    ws_root_canon: &'a Path,
    workdir_canon: &'a Path,
    check_path_canon: &'a Path,
    spec: &'a CheckSpec,
    cmd_parts: &'a [String],
    bin: &'a str,
    args: &'a [String],
    lake_prefix: Option<(&'a str, Vec<&'a str>)>,
    lake_env_split: Option<&'a LakeEnvSplit<'a>>,
    probed_env: Option<&'a ProbedLakeEnv>,
    extra_ro: &'a [PathBuf],
    sandbox_override: SandboxOverride,
    cook_worker: bool,
    worker_mask_paths: Option<&'a [PathBuf]>,
    rem: Duration,
    cancel_rx: Option<watch::Receiver<bool>>,
}

async fn compile_lean_target_olean(
    input: LeanCompileInput<'_>,
) -> Result<std::result::Result<LeanBuildArtifact, LeanCheckOutcome>> {
    if input.rem.is_zero() {
        return Ok(Err(LeanCheckOutcome::TimedOut));
    }
    if let Some(ref module) = input.spec.module {
        let Some((lake_bin, ref lake_prefix_args)) = input.lake_prefix else {
            return Ok(Err(lean_preflight_rejection(format!(
                "[autocrank] formal_proof check `{}` specifies `module = \"{module}\"`, which requires a `lake` runner (directly or via `nix`/`direnv`/`elan`), got `{}`",
                input.spec.id,
                input.cmd_parts.join(" ")
            ))));
        };
        let lake_rw = collect_validated_lake_rw_dirs(input.ws_root_canon, input.workdir_canon)?;
        let mut build_args: Vec<String> =
            lake_prefix_args.iter().map(|s| (*s).to_string()).collect();
        build_args.push("build".into());
        build_args.push(module.clone());
        let step_ctx = LeanSandboxStepCtx {
            ws_root: input.ws_root,
            ws_root_canon: input.ws_root_canon,
            workdir_canon: input.workdir_canon,
            extra_ro: input.extra_ro,
            extra_rw: &lake_rw,
            sandbox_override: input.sandbox_override,
            cook_worker: input.cook_worker,
            worker_mask_paths: input.worker_mask_paths,
        };
        let (prepared_build, _build_tmp) =
            prepare_lean_sandboxed_cmd(&step_ctx, lake_bin, &build_args)?;
        let (build_status, build_stdout, build_stderr) = match run_command_bounded(
            prepared_build.command,
            None,
            Some(input.rem),
            input.cancel_rx,
        )
        .await
        .with_context(|| {
            format!(
                "failed to run `{lake_bin} {} build {module}`",
                lake_prefix_args.join(" ")
            )
        })? {
            RunOutcome::Completed {
                status,
                stdout,
                stderr,
            } => (status, stdout, stderr),
            RunOutcome::Cancelled => return Ok(Err(LeanCheckOutcome::Cancelled)),
            RunOutcome::TimedOut => return Ok(Err(LeanCheckOutcome::TimedOut)),
        };
        if !build_status.success() {
            return Ok(Err(LeanCheckOutcome::Completed(LeanCheckResult {
                passed: false,
                exit_code: build_status.code().unwrap_or(-1),
                stdout: String::from_utf8_lossy(&build_stdout).to_string(),
                stderr: format!(
                    "[autocrank] `lake build {module}` failed:\n{}",
                    String::from_utf8_lossy(&build_stderr)
                ),
                lean_axioms: None,
                lean_signature: None,
            })));
        }
        return Ok(Ok(LeanBuildArtifact {
            inspect_mod: module.clone(),
            extra_search_dir: None,
            local_olean_prefixes: collect_local_olean_prefixes(
                input.ws_root_canon,
                input.workdir_canon,
                None,
            )?,
            _standalone_olean_tmp: None,
        }));
    }

    let olean_tmp = tempfile::Builder::new()
        .prefix("autocrank-lean-olean-")
        .tempdir()
        .context("failed to create ephemeral standalone .olean tempdir")?;
    let olean_dir_canon = olean_tmp
        .path()
        .canonicalize()
        .unwrap_or_else(|_| olean_tmp.path().to_path_buf());
    let olean_out = olean_dir_canon.join("AutocrankTarget.olean");
    let parent_canon = input
        .check_path_canon
        .parent()
        .unwrap_or(input.workdir_canon)
        .to_path_buf();
    let mut compile_rw = vec![olean_dir_canon.clone()];
    let (compile_bin, mut compile_args, compile_extra_ro) =
        resolve_decoupled_lean_invocation(&DecoupledLeanResolveCtx {
            ws_root_canon: input.ws_root_canon,
            workdir_canon: input.workdir_canon,
            resolved_bin: input.bin,
            args: input.args,
            lake_env_split: input.lake_env_split,
            probed_env: input.probed_env,
            compiled_extra_search: None,
            runner_extra_ro: input.extra_ro,
        });
    if input.lake_prefix.is_some()
        && input.probed_env.is_none()
        && input.workdir_canon.join("lakefile.lean").is_file()
    {
        compile_rw.extend(collect_validated_lake_rw_dirs(
            input.ws_root_canon,
            input.workdir_canon,
        )?);
    }
    compile_args.push("-R".into());
    compile_args.push(parent_canon.to_string_lossy().into_owned());
    compile_args.push("-o".into());
    compile_args.push(olean_out.to_string_lossy().into_owned());
    compile_args.push(input.check_path_canon.to_string_lossy().into_owned());
    let step_ctx = LeanSandboxStepCtx {
        ws_root: input.ws_root,
        ws_root_canon: input.ws_root_canon,
        workdir_canon: input.workdir_canon,
        extra_ro: &compile_extra_ro,
        extra_rw: &compile_rw,
        sandbox_override: input.sandbox_override,
        cook_worker: input.cook_worker,
        worker_mask_paths: input.worker_mask_paths,
    };
    let (mut prepared_compile, _compile_tmp) =
        prepare_lean_sandboxed_cmd(&step_ctx, &compile_bin, &compile_args)?;
    if let Some(probed) = input.probed_env {
        apply_probed_lake_env(&mut prepared_compile.command, probed);
    }
    let (c_status, c_stdout, c_stderr) = match run_command_bounded(
        prepared_compile.command,
        None,
        Some(input.rem),
        input.cancel_rx,
    )
    .await
    .map_err(|e| {
        format_spawn_error(
            input.bin,
            &format!("failed to spawn Lean runner `{}`", input.bin),
            e,
        )
    })? {
        RunOutcome::Completed {
            status,
            stdout,
            stderr,
        } => (status, stdout, stderr),
        RunOutcome::Cancelled => return Ok(Err(LeanCheckOutcome::Cancelled)),
        RunOutcome::TimedOut => return Ok(Err(LeanCheckOutcome::TimedOut)),
    };
    if !c_status.success() {
        return Ok(Err(LeanCheckOutcome::Completed(LeanCheckResult {
            passed: false,
            exit_code: c_status.code().unwrap_or(-1),
            stdout: String::from_utf8_lossy(&c_stdout).to_string(),
            stderr: String::from_utf8_lossy(&c_stderr).to_string(),
            lean_axioms: None,
            lean_signature: None,
        })));
    }
    Ok(Ok(LeanBuildArtifact {
        inspect_mod: "AutocrankTarget".to_string(),
        extra_search_dir: Some(olean_dir_canon.clone()),
        local_olean_prefixes: collect_local_olean_prefixes(
            input.ws_root_canon,
            input.workdir_canon,
            Some(&olean_dir_canon),
        )?,
        _standalone_olean_tmp: Some(olean_tmp),
    }))
}

struct LeanFreshCheckerInput<'a> {
    ws_root: &'a Path,
    ws_root_canon: &'a Path,
    workdir_canon: &'a Path,
    spec: &'a CheckSpec,
    lake_env_split: Option<&'a LakeEnvSplit<'a>>,
    probed_env: Option<&'a ProbedLakeEnv>,
    extra_ro: &'a [PathBuf],
    sandbox_override: SandboxOverride,
    cook_worker: bool,
    worker_mask_paths: Option<&'a [PathBuf]>,
    rem: Duration,
    cancel_rx: Option<watch::Receiver<bool>>,
    clean_stdout: String,
    stderr: String,
    axioms: Vec<String>,
    sig: Option<String>,
}

async fn run_lean_fresh_checker(input: LeanFreshCheckerInput<'_>) -> Result<LeanCheckOutcome> {
    let Some(ref module) = input.spec.module else {
        return Ok(LeanCheckOutcome::Completed(LeanCheckResult {
            passed: false,
            exit_code: EXIT_MISSING_MODULE,
            stdout: input.clean_stdout,
            stderr: format!(
                "{}\n[autocrank] `fresh_checker = true` requires `module` to be set on formal_proof check `{}`",
                input.stderr, input.spec.id
            ),
            lean_axioms: Some(input.axioms),
            lean_signature: input.sig,
        }));
    };
    if input.rem.is_zero() {
        return Ok(LeanCheckOutcome::TimedOut);
    }
    let Some(split) = input.lake_env_split else {
        return Ok(LeanCheckOutcome::Completed(LeanCheckResult {
            passed: false,
            exit_code: EXIT_MISSING_MODULE,
            stdout: input.clean_stdout,
            stderr: format!(
                "{}\n[autocrank] `fresh_checker = true` requires `lake` on PATH for formal_proof check `{}`",
                input.stderr, input.spec.id
            ),
            lean_axioms: Some(input.axioms),
            lean_signature: input.sig,
        }));
    };
    let mut extra_ro = input.extra_ro.to_vec();
    let (lc_bin, mut lc_args): (String, Vec<String>) = if let Some((wb, ref wargs)) = split.wrapper
    {
        let mut a: Vec<String> = wargs.iter().map(|s| (*s).to_string()).collect();
        a.push("leanchecker".to_string());
        (wb.to_string(), a)
    } else if let Some(probed) = input.probed_env {
        let (resolved_lc, lc_ro) = resolve_tool_from_probed_env(
            "leanchecker",
            split.lake_bin,
            probed,
            input.ws_root_canon,
            input.workdir_canon,
        );
        if let Some(p) = lc_ro
            && !extra_ro.contains(&p)
        {
            extra_ro.push(p);
        }
        for d in &probed.extra_ro_dirs {
            if !extra_ro.contains(d) {
                extra_ro.push(d.clone());
            }
        }
        (resolved_lc, Vec::new())
    } else {
        ("leanchecker".to_string(), Vec::new())
    };
    lc_args.push("--fresh".to_string());
    lc_args.push(module.clone());
    let lc_step = LeanSandboxStepCtx {
        ws_root: input.ws_root,
        ws_root_canon: input.ws_root_canon,
        workdir_canon: input.workdir_canon,
        extra_ro: &extra_ro,
        extra_rw: &[],
        sandbox_override: input.sandbox_override,
        cook_worker: input.cook_worker,
        worker_mask_paths: input.worker_mask_paths,
    };
    let (mut prepared_lc, _lc_tmp) = match prepare_lean_sandboxed_cmd(&lc_step, &lc_bin, &lc_args) {
        Ok(pair) => pair,
        Err(e) => {
            return Ok(LeanCheckOutcome::Completed(LeanCheckResult {
                passed: false,
                exit_code: EXIT_FRESH_CHECKER_FAIL,
                stdout: input.clean_stdout,
                stderr: format!(
                    "{}\n[autocrank] failed to prepare sandboxed `{lc_bin} {}`: {e}",
                    input.stderr,
                    lc_args.join(" ")
                ),
                lean_axioms: Some(input.axioms),
                lean_signature: input.sig,
            }));
        }
    };
    if let Some(probed) = input.probed_env {
        apply_probed_lake_env(&mut prepared_lc.command, probed);
    }
    let (lc_status, lc_raw_out, lc_raw_err) = match run_command_bounded(
        prepared_lc.command,
        None,
        Some(input.rem),
        input.cancel_rx,
    )
    .await
    {
        Ok(RunOutcome::Completed {
            status,
            stdout,
            stderr,
        }) => (status, stdout, stderr),
        Ok(RunOutcome::Cancelled) => return Ok(LeanCheckOutcome::Cancelled),
        Ok(RunOutcome::TimedOut) => return Ok(LeanCheckOutcome::TimedOut),
        Err(e) => {
            return Ok(LeanCheckOutcome::Completed(LeanCheckResult {
                passed: false,
                exit_code: EXIT_FRESH_CHECKER_FAIL,
                stdout: input.clean_stdout,
                stderr: format!(
                    "{}\n[autocrank] failed to spawn `{lc_bin} {}`: {e} (install `leanchecker` or disable `fresh_checker`)",
                    input.stderr,
                    lc_args.join(" ")
                ),
                lean_axioms: Some(input.axioms),
                lean_signature: input.sig,
            }));
        }
    };
    let lc_stdout = String::from_utf8_lossy(&lc_raw_out);
    let lc_stderr = String::from_utf8_lossy(&lc_raw_err);
    if !lc_status.success() {
        return Ok(LeanCheckOutcome::Completed(LeanCheckResult {
            passed: false,
            exit_code: lc_status.code().unwrap_or(EXIT_FRESH_CHECKER_FAIL),
            stdout: format!("{}\n{lc_stdout}", input.clean_stdout),
            stderr: format!(
                "{}\n[autocrank] `leanchecker --fresh {module}` failed:\n{lc_stderr}",
                input.stderr
            ),
            lean_axioms: Some(input.axioms),
            lean_signature: input.sig,
        }));
    }
    let combined_out = format!(
        "{}\n[autocrank] leanchecker --fresh {module}: OK\n{lc_stdout}",
        input.clean_stdout
    );
    Ok(LeanCheckOutcome::Completed(LeanCheckResult {
        passed: true,
        exit_code: 0,
        stdout: combined_out,
        stderr: input.stderr,
        lean_axioms: Some(input.axioms),
        lean_signature: input.sig,
    }))
}

struct LeanOleanInspectInput<'a> {
    ws_root: &'a Path,
    ws_root_canon: &'a Path,
    workdir_canon: &'a Path,
    check_path_canon: &'a Path,
    bin: &'a str,
    resolved_bin: &'a str,
    args: &'a [String],
    target: &'a str,
    compiled: LeanBuildArtifact,
    import_paths: &'a [PathBuf],
    lake_env_split: Option<&'a LakeEnvSplit<'a>>,
    probed_env: Option<&'a ProbedLakeEnv>,
    runner_extra_ro: &'a [PathBuf],
    sandbox_override: SandboxOverride,
    cook_worker: bool,
    worker_mask_paths: Option<&'a [PathBuf]>,
    rem: Duration,
    cancel_rx: Option<watch::Receiver<bool>>,
    sig_sentinel: &'a str,
    ax_sentinel: &'a str,
}

async fn run_lean_olean_inspector(
    input: LeanOleanInspectInput<'_>,
) -> Result<std::result::Result<ParsedLeanInspect, LeanCheckOutcome>> {
    if input.rem.is_zero() {
        return Ok(Err(LeanCheckOutcome::TimedOut));
    }
    let allowed_local_mods = compute_allowed_local_mods(
        input.ws_root_canon,
        input.workdir_canon,
        input.check_path_canon,
        input.import_paths,
    );
    let replay_only_prefixes =
        collect_unverified_pkg_replay_prefixes(input.ws_root_canon, input.workdir_canon).await?;
    let inspector_script = build_lean_olean_inspector_script(&LeanInspectorScriptArgs {
        mod_name: &input.compiled.inspect_mod,
        target: input.target,
        extra_search_dir: input.compiled.extra_search_dir.as_deref(),
        local_olean_prefixes: &input.compiled.local_olean_prefixes,
        replay_only_prefixes: &replay_only_prefixes,
        allowed_local_mods: &allowed_local_mods,
        sig_sentinel: input.sig_sentinel,
        ax_sentinel: input.ax_sentinel,
    });
    let (inspect_bin, mut inspect_args, inspect_extra_ro) =
        resolve_decoupled_lean_invocation(&DecoupledLeanResolveCtx {
            ws_root_canon: input.ws_root_canon,
            workdir_canon: input.workdir_canon,
            resolved_bin: input.resolved_bin,
            args: input.args,
            lake_env_split: input.lake_env_split,
            probed_env: input.probed_env,
            compiled_extra_search: input.compiled.extra_search_dir.as_deref(),
            runner_extra_ro: input.runner_extra_ro,
        });
    inspect_args.push("--stdin".into());
    let inspect_step = LeanSandboxStepCtx {
        ws_root: input.ws_root,
        ws_root_canon: input.ws_root_canon,
        workdir_canon: input.workdir_canon,
        extra_ro: &inspect_extra_ro,
        extra_rw: &[],
        sandbox_override: input.sandbox_override,
        cook_worker: input.cook_worker,
        worker_mask_paths: input.worker_mask_paths,
    };
    let (mut prepared_inspect, _inspect_tmp) =
        prepare_lean_sandboxed_cmd(&inspect_step, &inspect_bin, &inspect_args)?;
    if let Some(probed) = input.probed_env {
        apply_probed_lake_env(&mut prepared_inspect.command, probed);
    }
    let (status, raw_stdout, raw_stderr) = match run_command_bounded(
        prepared_inspect.command,
        Some(inspector_script.into_bytes()),
        Some(input.rem),
        input.cancel_rx,
    )
    .await
    .map_err(|e| {
        format_spawn_error(
            input.bin,
            &format!("failed to spawn Lean runner `{}`", input.bin),
            e,
        )
    })? {
        RunOutcome::Completed {
            status,
            stdout,
            stderr,
        } => (status, stdout, stderr),
        RunOutcome::Cancelled => return Ok(Err(LeanCheckOutcome::Cancelled)),
        RunOutcome::TimedOut => return Ok(Err(LeanCheckOutcome::TimedOut)),
    };
    drop(input.compiled);
    Ok(parse_lean_inspect_output(
        status.code().unwrap_or(-1),
        &raw_stdout,
        &raw_stderr,
        input.target,
        input.sig_sentinel,
        input.ax_sentinel,
    ))
}

async fn run_lean_formal_check(ctx: LeanFormalCtx<'_>) -> Result<LeanCheckOutcome> {
    let LeanFormalCtx {
        ws,
        thread,
        spec,
        check_path,
        sandbox_override,
        cook_worker,
        worker_check,
        total_timeout,
        cancel_rx,
    } = ctx;
    let deadline = Instant::now() + total_timeout;
    let remaining = || deadline.saturating_duration_since(Instant::now());

    let target = spec
        .target
        .as_deref()
        .ok_or_else(|| anyhow!("formal_proof check `{}` missing `target`", spec.id))?;
    validate_lean_ident(target, "target")?;
    if let Some(ref module) = spec.module {
        validate_lean_ident(module, "module")?;
        if !module_matches_check_path(&ws.root, &thread.dir, module, check_path) {
            return Ok(lean_preflight_rejection(format!(
                "[autocrank] formal_proof check `{}` has `module = \"{module}\"` which does not match bound `path = \"{}\"` under Lake source roots (expected `{}.lean`)",
                spec.id,
                spec.path,
                module.replace('.', "/")
            )));
        }
    }
    let runner_key = spec.runner.as_deref().unwrap_or("lean");
    let cmd_parts = match ws.resolve_runner(thread, runner_key) {
        Some(cmd) => cmd,
        None if spec.runner.is_none() || runner_key == "lean" => {
            vec!["lake".into(), "env".into(), "lean".into()]
        }
        None => bail!(
            "no runner configured for `{runner_key}` (add `[runners]` entry in `project.toml`)"
        ),
    };
    crate::settings::verify_or_require_runner_trust(&ws.root, runner_key, &cmd_parts, true)?;
    let (bin, args) = cmd_parts
        .split_first()
        .ok_or_else(|| anyhow!("empty Lean runner command"))?;
    if worker_check && is_disallowed_worker_shell_runner(runner_key, bin) {
        bail!(
            "worker check refused shell Lean runner `{runner_key}` (`{bin}`); configure a direct `lake`/`lean` binary"
        );
    }

    let ws_root_canon = ws.root.canonicalize().unwrap_or_else(|_| ws.root.clone());
    let thread_dir_canon = thread
        .dir
        .canonicalize()
        .unwrap_or_else(|_| thread.dir.clone());
    let workdir = resolve_lean_workdir(&ws.root, &thread.dir, check_path);
    let workdir_canon = workdir.canonicalize().unwrap_or_else(|_| workdir.clone());
    crate::settings::verify_or_require_lakefile_trust(&ws.root, &ws_root_canon, &workdir_canon)?;
    if let Some(reason) =
        check_local_lakefiles_security(&ws_root_canon, &workdir_canon, !spec.fresh_checker)
    {
        return Ok(lean_preflight_rejection(format!(
            "[autocrank] Lean source check failed: {reason}"
        )));
    }
    if let Some(reason) =
        crate::lean::check_no_git_tracked_lake_dirs(&ws_root_canon, &workdir_canon).await?
    {
        return Ok(lean_preflight_rejection(format!(
            "[autocrank] Lean source check failed: {reason}"
        )));
    }
    let check_path_canon = check_path
        .canonicalize()
        .unwrap_or_else(|_| check_path.to_path_buf());
    let import_closure =
        resolve_local_lean_imports(&ws.root, &thread.dir, check_path, spec.module.as_deref());
    if import_closure.truncated {
        return Ok(lean_preflight_rejection(
            "[autocrank] Lean formal check refused: local import closure exceeded scan cap and could not be completely hashed or audited".into(),
        ));
    }
    if spec.module.is_none() && !import_closure.import_paths.is_empty() {
        let listed = import_closure
            .imports
            .keys()
            .take(4)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        return Ok(lean_preflight_rejection(format!(
            "[autocrank] formal_proof check `{}` imports local workspace Lean files ({listed}) without `module`; set `module = \"...\"` so autocrank runs `lake build` and verifies fresh compiled `.olean` artifacts against current sources",
            spec.id
        )));
    }

    let extra_local_pkg_dirs =
        crate::lean::collect_local_lake_project_dirs_strict(&ws_root_canon, &workdir_canon)?;
    if let Some(bypass_reason) = scan_lean_sources_for_bypass(
        check_path,
        &workdir,
        &extra_local_pkg_dirs,
        &import_closure.import_paths,
        spec.fresh_checker,
        spec.module.is_some(),
    ) {
        return Ok(lean_preflight_rejection(format!(
            "[autocrank] Lean source check failed: {bypass_reason}"
        )));
    }

    let (resolved_bin, extra_runner_ro) = resolve_runner_for_workspace(
        &ws_root_canon,
        Some(&thread.slug),
        bin,
        &[
            workdir_canon.as_path(),
            thread_dir_canon.as_path(),
            ws_root_canon.as_path(),
        ],
        &format!("failed to spawn Lean runner `{bin}`"),
    )?;
    let runner_extra_ro: Vec<PathBuf> = extra_runner_ro.into_iter().collect();
    if worker_check && let Some(wrapper) = crate::sandbox::detect_env_wrapper(&resolved_bin, args) {
        bail!(
            "worker check refused wrapped Lean runner `{wrapper}` (`{runner_key}`); configure a direct `lake`/`lean` binary"
        );
    }
    let worker_masks_owned = worker_check.then(|| collect_worker_check_mask_paths(ws, thread));
    let worker_mask_paths = worker_masks_owned.as_deref();

    let lake_prefix =
        split_lake_command_prefix(&cmd_parts).map(|(_, pref)| (resolved_bin.as_str(), pref));
    let lake_env_split = split_lake_env_command(&cmd_parts, &resolved_bin);
    let has_lakefile = workdir_canon.join("lakefile.toml").is_file()
        || workdir_canon.join("lakefile.lean").is_file();
    if has_lakefile
        && lake_prefix.is_some()
        && !workdir_canon.join("lake-manifest.json").is_file()
        && lean_sandbox_will_isolate(&ws.root, sandbox_override, &resolved_bin, args)
    {
        return Ok(lean_preflight_rejection(format!(
            "[autocrank] formal_proof check `{}` cannot run sandboxed `lake` in `{}` without `lake-manifest.json` (Lake writes a new manifest into the project root, which is mounted read-only). Run `lake update` in `{}` once to generate `lake-manifest.json`, or retry with `--sandbox off`.",
            spec.id,
            workdir_canon.display(),
            workdir_canon.display()
        )));
    }

    let nonce = generate_lean_nonce();
    let sig_sentinel = format!("__AUTOCRANK_SIG_{nonce}__");
    let ax_sentinel = format!("__AUTOCRANK_AXIOMS_{nonce}__");

    let probe_step = LeanSandboxStepCtx {
        ws_root: &ws.root,
        ws_root_canon: &ws_root_canon,
        workdir_canon: &workdir_canon,
        extra_ro: &runner_extra_ro,
        extra_rw: &[],
        sandbox_override,
        cook_worker,
        worker_mask_paths,
    };
    let mut probed_env = if spec.module.is_none() {
        match probe_lake_env_if_needed(
            &probe_step,
            lake_env_split.as_ref(),
            false,
            remaining(),
            cancel_rx.clone(),
        )
        .await?
        {
            Ok(env) => env,
            Err(early_outcome) => return Ok(early_outcome),
        }
    } else {
        None
    };

    // Compile target `.olean` inside the sandbox before clean inspection.
    let compiled = match compile_lean_target_olean(LeanCompileInput {
        ws_root: &ws.root,
        ws_root_canon: &ws_root_canon,
        workdir_canon: &workdir_canon,
        check_path_canon: &check_path_canon,
        spec,
        cmd_parts: &cmd_parts,
        bin: &resolved_bin,
        args,
        lake_prefix: lake_prefix.clone(),
        lake_env_split: lake_env_split.as_ref(),
        probed_env: probed_env.as_ref(),
        extra_ro: &runner_extra_ro,
        sandbox_override,
        cook_worker,
        worker_mask_paths,
        rem: remaining(),
        cancel_rx: cancel_rx.clone(),
    })
    .await?
    {
        Ok(art) => art,
        Err(early_outcome) => return Ok(early_outcome),
    };

    // In module mode, probe Lake env after `lake build` so `.lake/build` already exists.
    if probed_env.is_none() {
        match probe_lake_env_if_needed(
            &probe_step,
            lake_env_split.as_ref(),
            spec.module.is_some(),
            remaining(),
            cancel_rx.clone(),
        )
        .await?
        {
            Ok(env) => probed_env = env,
            Err(early_outcome) => return Ok(early_outcome),
        }
    }

    // Inspect the compiled `.olean` with kernel replay and zero workspace RW paths.
    let ParsedLeanInspect {
        clean_stdout,
        stderr,
        axioms,
        sig,
    } = match run_lean_olean_inspector(LeanOleanInspectInput {
        ws_root: &ws.root,
        ws_root_canon: &ws_root_canon,
        workdir_canon: &workdir_canon,
        check_path_canon: &check_path_canon,
        bin,
        resolved_bin: &resolved_bin,
        args,
        target,
        compiled,
        import_paths: &import_closure.import_paths,
        lake_env_split: lake_env_split.as_ref(),
        probed_env: probed_env.as_ref(),
        runner_extra_ro: &runner_extra_ro,
        sandbox_override,
        cook_worker,
        worker_mask_paths,
        rem: remaining(),
        cancel_rx: cancel_rx.clone(),
        sig_sentinel: &sig_sentinel,
        ax_sentinel: &ax_sentinel,
    })
    .await?
    {
        Ok(p) => p,
        Err(early) => return Ok(early),
    };

    if spec.fresh_checker {
        return run_lean_fresh_checker(LeanFreshCheckerInput {
            ws_root: &ws.root,
            ws_root_canon: &ws_root_canon,
            workdir_canon: &workdir_canon,
            spec,
            lake_env_split: lake_env_split.as_ref(),
            probed_env: probed_env.as_ref(),
            extra_ro: &runner_extra_ro,
            sandbox_override,
            cook_worker,
            worker_mask_paths,
            rem: remaining(),
            cancel_rx,
            clean_stdout,
            stderr,
            axioms,
            sig,
        })
        .await;
    }

    Ok(LeanCheckOutcome::Completed(LeanCheckResult {
        passed: true,
        exit_code: 0,
        stdout: clean_stdout,
        stderr,
        lean_axioms: Some(axioms),
        lean_signature: sig,
    }))
}

fn is_typst_exe_token(tok: &str) -> bool {
    Path::new(tok)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("typst") || n.eq_ignore_ascii_case("typst.exe"))
}

fn is_shell_binary(tok: &str) -> bool {
    Path::new(tok)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| {
            matches!(
                n.to_ascii_lowercase().as_str(),
                "sh" | "bash"
                    | "zsh"
                    | "dash"
                    | "fish"
                    | "ksh"
                    | "cmd"
                    | "cmd.exe"
                    | "powershell"
                    | "pwsh"
            )
        })
}

pub(crate) fn is_typst_compiler_cmd(cmd: &[String]) -> bool {
    let Some(first) = cmd.first() else {
        return false;
    };
    if is_typst_exe_token(first) {
        return true;
    }
    if is_shell_binary(first) {
        return false;
    }
    cmd.iter().skip(1).any(|tok| is_typst_exe_token(tok))
}

fn is_known_tex_engine(bin: &str) -> bool {
    Path::new(bin)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| {
            matches!(
                n.to_ascii_lowercase().as_str(),
                "pdflatex"
                    | "pdflatex.exe"
                    | "xelatex"
                    | "xelatex.exe"
                    | "lualatex"
                    | "lualatex.exe"
                    | "latex"
                    | "latex.exe"
            )
        })
}

/// Reject shell-escape, output-directory/driver, Lua/socket/IPC, and kpathsea config-override
/// flags (including TeX Live `getopt_long_only` unique abbreviated prefixes) on TeX engines and
/// ensure `-no-shell-escape` is explicitly appended at the end of the argument list.
pub(crate) fn sanitize_tex_compiler_args(bin: &str, args: &[String]) -> Result<Vec<String>> {
    let tex_args_start = if is_known_tex_engine(bin) {
        Some(0usize)
    } else {
        args.iter()
            .position(|t| is_known_tex_engine(t))
            .map(|idx| idx + 1)
    };
    for (idx, arg) in args.iter().enumerate() {
        let low = arg.trim().to_ascii_lowercase();
        let flag = low.split('=').next().unwrap_or(low.as_str());
        if let Some(bare) = flag.strip_prefix("--").or_else(|| flag.strip_prefix('-')) {
            let blocked_always = bare == "shell"
                || bare.starts_with("shell-")
                || bare == "enable"
                || bare.starts_with("enable-w")
                || bare.starts_with("enable-pipes")
                || bare == "cnf-line";
            let blocked_tex_engine = tex_args_start.is_some_and(|start| idx >= start)
                && (bare.starts_with("she")
                    || bare == "en"
                    || bare.starts_with("ena")
                    || bare == "c"
                    || bare.starts_with("cn")
                    || bare.starts_with("output-d")
                    || bare.starts_with("lua")
                    || bare.starts_with("so")
                    || bare.starts_with("ipc"));
            if blocked_always || blocked_tex_engine {
                bail!(
                    "refusing TeX compiler flag `{arg}`: shell escape, kpathsea overrides, Lua/socket/IPC, and custom output-directory/driver flags are disabled in autocrank"
                );
            }
        }
    }
    let mut out = args.to_vec();
    if tex_args_start.is_some()
        && !out
            .last()
            .is_some_and(|a| matches!(a.as_str(), "-no-shell-escape" | "--no-shell-escape"))
    {
        out.push("-no-shell-escape".into());
    }
    Ok(out)
}

/// Resolve the effective PDF compiler command for `.tex` or `.typ`, honoring a configured
/// compiler when it matches the target engine and falling back to safe local defaults otherwise.
pub(crate) fn resolve_pdf_compiler_cmd(
    configured: Option<Vec<String>>,
    is_typst: bool,
) -> Vec<String> {
    if is_typst {
        match configured {
            Some(c) if is_typst_compiler_cmd(&c) => c,
            _ => vec!["typst".into(), "compile".into()],
        }
    } else {
        match configured {
            Some(c) if !is_typst_compiler_cmd(&c) => c,
            _ => vec![
                "pdflatex".into(),
                "-no-shell-escape".into(),
                "-interaction=nonstopmode".into(),
                "-halt-on-error".into(),
            ],
        }
    }
}

fn resolve_runner_for_workspace(
    ws_root_canon: &Path,
    thread_slug: Option<&str>,
    bin: &str,
    primary_dirs: &[&Path],
    prefix: &str,
) -> Result<(String, Option<PathBuf>)> {
    if !bin.contains('/') && !bin.contains('\\') {
        let resolved = resolve_runner_executable(bin, primary_dirs, prefix)?;
        return Ok((resolved, None));
    }
    if let Some(resolved) = crate::fsutil::resolve_executable_in_dirs(bin, primary_dirs) {
        let needs_file_ro = !resolved.starts_with(ws_root_canon)
            && resolved
                .symlink_metadata()
                .is_ok_and(|m| !m.file_type().is_symlink());
        return Ok((
            resolved.to_string_lossy().into_owned(),
            needs_file_ro.then_some(resolved),
        ));
    }
    if !Path::new(bin).is_absolute()
        && let Some(main_ws) = crate::workspace::main_worktree_workspace_root(ws_root_canon)
    {
        let mut fallback_owned: Vec<PathBuf> = Vec::new();
        if let Some(ts) = thread_slug {
            let main_td = main_ws.join("threads").join(ts);
            if main_td.is_dir() {
                fallback_owned.push(main_td);
            }
        }
        fallback_owned.push(main_ws);
        let fallback_refs: Vec<&Path> = fallback_owned.iter().map(PathBuf::as_path).collect();
        if let Some(resolved) = crate::fsutil::resolve_executable_in_dirs(bin, &fallback_refs) {
            let needs_file_ro = resolved
                .symlink_metadata()
                .is_ok_and(|m| !m.file_type().is_symlink());
            return Ok((
                resolved.to_string_lossy().into_owned(),
                needs_file_ro.then_some(resolved),
            ));
        }
    }
    bail!("{prefix}: executable `{bin}` does not exist or is not executable");
}

fn resolve_runner_executable(bin: &str, search_dirs: &[&Path], prefix: &str) -> Result<String> {
    if !bin.contains('/') && !bin.contains('\\') {
        if crate::fsutil::find_executable(bin).is_some() {
            return Ok(bin.to_string());
        }
        bail!(
            "{prefix}: `{bin}` was not found on PATH (install it, enter `nix develop` / `direnv exec .`, or run `autocrank doctor`)"
        );
    }
    if let Some(resolved) = crate::fsutil::resolve_executable_in_dirs(bin, search_dirs) {
        return Ok(resolved.to_string_lossy().into_owned());
    }
    bail!("{prefix}: executable `{bin}` does not exist or is not executable");
}

fn format_spawn_error(bin: &str, prefix: &str, err: anyhow::Error) -> anyhow::Error {
    let is_missing = err.chain().any(|c| {
        c.downcast_ref::<std::io::Error>()
            .is_some_and(|io| io.kind() == std::io::ErrorKind::NotFound)
    });
    if is_missing {
        let hint = if bin.contains('/') || bin.contains('\\') {
            format!(
                "{prefix} (`{bin}` or sandbox/working directory was not found; check the path or run `autocrank doctor`)"
            )
        } else {
            format!(
                "{prefix} (`{bin}` or sandbox/working directory was not found; install it, enter `nix develop` / `direnv exec .`, or run `autocrank doctor`)"
            )
        };
        err.context(hint)
    } else {
        err.context(prefix.to_string())
    }
}

/// Execute a single bounded compiler or auxiliary tool command under `DEFAULT_COMPILE_PDF_TIMEOUT`.
pub(crate) async fn run_bounded_compiler_step(
    cmd: Command,
    label: &str,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<(bool, Option<i32>, String)> {
    let outcome = run_command_bounded(cmd, None, Some(DEFAULT_COMPILE_PDF_TIMEOUT), cancel_rx)
        .await
        .map_err(|e| format_spawn_error(label, &format!("failed to spawn `{label}`"), e))?;
    match outcome {
        RunOutcome::Completed {
            status,
            stdout,
            stderr,
        } => {
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr)
            );
            Ok((status.success(), status.code(), combined))
        }
        RunOutcome::TimedOut => bail!(
            "`{label}` timed out after {}s",
            DEFAULT_COMPILE_PDF_TIMEOUT.as_secs()
        ),
        RunOutcome::Cancelled => bail!("`{label}` cancelled"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PdfOutputIsolation {
    TexLive,
    Tectonic,
    Typst,
    CustomWritable,
}

fn is_tectonic_exe_token(tok: &str) -> bool {
    Path::new(tok)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| {
            n.eq_ignore_ascii_case("tectonic") || n.eq_ignore_ascii_case("tectonic.exe")
        })
}

impl PdfOutputIsolation {
    pub(crate) fn classify(bin: &str, args: &[String], is_typst: bool) -> Self {
        if is_typst {
            Self::Typst
        } else if is_known_tex_engine(bin) || args.iter().any(|t| is_known_tex_engine(t)) {
            Self::TexLive
        } else if is_tectonic_exe_token(bin) || args.iter().any(|t| is_tectonic_exe_token(t)) {
            Self::Tectonic
        } else {
            Self::CustomWritable
        }
    }

    pub(crate) fn isolates_writes(self) -> bool {
        !matches!(self, Self::CustomWritable)
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PdfToolStepDirs<'a> {
    pub chdir: &'a Path,
    pub source_dir: &'a Path,
    pub build_dir: Option<&'a Path>,
}

fn prepend_tex_search_path(source_dir: &Path, existing: Option<std::ffi::OsString>) -> String {
    let sep = if cfg!(windows) { ';' } else { ':' };
    let dir_s = source_dir.to_string_lossy();
    match existing {
        Some(v) if !v.is_empty() => format!("{dir_s}{sep}{}", v.to_string_lossy()),
        _ => format!("{dir_s}{sep}"),
    }
}

/// Mirror real non-symlink subdirectories under `source_dir` as empty directories inside
/// `build_dir` (bounded depth/count) so LaTeX `\include{sub/file}` can write `sub/file.aux`
/// under `-output-directory=<build_dir>`.
pub(crate) fn mirror_source_subdirs_into_build_dir(source_dir: &Path, build_dir: &Path) {
    fn walk(src: &Path, dst: &Path, depth: usize, remaining: &mut usize) {
        if depth >= 4 || *remaining == 0 {
            return;
        }
        let Ok(rd) = std::fs::read_dir(src) else {
            return;
        };
        for entry in rd.flatten() {
            if *remaining == 0 {
                break;
            }
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let name = entry.file_name();
            if name
                .to_str()
                .is_some_and(|s| s.starts_with('.') || matches!(s, "target" | "build"))
            {
                continue;
            }
            let next_dst = dst.join(&name);
            if std::fs::create_dir_all(&next_dst).is_ok() {
                *remaining -= 1;
                walk(&entry.path(), &next_dst, depth + 1, remaining);
            }
        }
    }
    let mut budget = 64usize;
    walk(source_dir, build_dir, 0, &mut budget);
}

/// True when a first LaTeX pass needs a second pass to stabilize cross-references, labels, or
/// freshly generated table-of-contents / list-of-figures / list-of-tables files in an isolated
/// build directory.
pub(crate) fn tex_pass_needs_rerun(build_dir: Option<&Path>, stem: &str, combined: &str) -> bool {
    if combined.contains("Rerun to get cross-references right")
        || combined.contains("Label(s) may have changed")
    {
        return true;
    }
    if let Some(bd) = build_dir {
        for ext in ["toc", "lof", "lot"] {
            if let Ok(md) = std::fs::symlink_metadata(bd.join(format!("{stem}.{ext}")))
                && md.is_file()
                && md.len() > 0
            {
                return true;
            }
        }
    }
    false
}

/// Verify that `<build_dir>/<stem>.pdf` is a regular non-symlink file, verify `<dest_dir>/<stem>.pdf`
/// is not a symlink, and atomically stream-copy only `<stem>.pdf` back into `<dest_dir>`.
pub(crate) fn copy_verified_pdf_from_build_dir(
    build_dir: &Path,
    dest_dir: &Path,
    stem: &str,
) -> Result<PathBuf> {
    let src_pdf = build_dir.join(format!("{stem}.pdf"));
    let src_meta = std::fs::symlink_metadata(&src_pdf).with_context(|| {
        format!(
            "compiler exited 0 but PDF was not created at {}",
            src_pdf.display()
        )
    })?;
    if src_meta.file_type().is_symlink() || !src_meta.is_file() {
        bail!(
            "refusing non-regular or symlink PDF artifact at {}",
            src_pdf.display()
        );
    }
    let dest_pdf = dest_dir.join(format!("{stem}.pdf"));
    #[cfg(unix)]
    let existing_perms = match std::fs::symlink_metadata(&dest_pdf) {
        Ok(dest_meta) => {
            if dest_meta.file_type().is_symlink() {
                bail!(
                    "refusing to overwrite symlink PDF output at {}",
                    dest_pdf.display()
                );
            }
            Some(dest_meta.permissions())
        }
        Err(_) => None,
    };
    #[cfg(not(unix))]
    if let Ok(dest_meta) = std::fs::symlink_metadata(&dest_pdf)
        && dest_meta.file_type().is_symlink()
    {
        bail!(
            "refusing to overwrite symlink PDF output at {}",
            dest_pdf.display()
        );
    }
    let mut reader = std::fs::File::open(&src_pdf)
        .with_context(|| format!("open compiled PDF {}", src_pdf.display()))?;
    let mut tmp = tempfile::NamedTempFile::new_in(dest_dir)
        .with_context(|| format!("create temp PDF output in {}", dest_dir.display()))?;
    std::io::copy(&mut reader, &mut tmp)
        .with_context(|| format!("copy compiled PDF to {}", dest_pdf.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = existing_perms.unwrap_or_else(|| std::fs::Permissions::from_mode(0o644));
        let _ = tmp.as_file().set_permissions(perms);
    }
    tmp.as_file()
        .sync_all()
        .with_context(|| format!("sync compiled PDF {}", dest_pdf.display()))?;
    tmp.persist(&dest_pdf)
        .map_err(|e| anyhow!("persist compiled PDF {}: {}", dest_pdf.display(), e.error))?;
    Ok(dest_pdf)
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct CompilerSandboxCtx<'a> {
    pub ws_root: Option<&'a Path>,
    pub override_mode: SandboxOverride,
}

/// Execute a sandboxed PDF toolchain command (`pdflatex`, `xelatex`, `lualatex`, `tectonic`,
/// `typst`, `bibtex`) under `SandboxSurface::PdfCompilers` with scrubbed env, ephemeral tempdir,
/// `openin_any=p`, and `openout_any=p`. When `dirs.build_dir` is `Some`, `dirs.source_dir` is
/// mounted read-only and only `build_dir` (plus ephemeral scratch) is writable.
pub(crate) async fn run_sandboxed_pdf_tool_step(
    bin: &str,
    full_args: &[String],
    dirs: PdfToolStepDirs<'_>,
    sandbox_ctx: CompilerSandboxCtx<'_>,
    tmp_prefix: &str,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<(bool, Option<i32>, String, bool, bool)> {
    let chdir_canon = dirs
        .chdir
        .canonicalize()
        .unwrap_or_else(|_| dirs.chdir.to_path_buf());
    let source_canon = dirs
        .source_dir
        .canonicalize()
        .unwrap_or_else(|_| dirs.source_dir.to_path_buf());
    let build_canon = dirs
        .build_dir
        .map(|bd| bd.canonicalize().unwrap_or_else(|_| bd.to_path_buf()));
    let ws_root_canon = sandbox_ctx
        .ws_root
        .map(|r| r.canonicalize().unwrap_or_else(|_| r.to_path_buf()));
    let run_tmp = tempfile::Builder::new()
        .prefix(tmp_prefix)
        .tempdir()
        .context("failed to create ephemeral PDF compiler tempdir")?;
    let run_tmp_canon = run_tmp
        .path()
        .canonicalize()
        .unwrap_or_else(|_| run_tmp.path().to_path_buf());
    let sb_cfg = load_effective_sandbox_config(sandbox_ctx.ws_root);
    let use_bwrap_tmpfs = crate::sandbox::resolve_backend(sb_cfg.backend) == SandboxBackend::Bwrap;
    let mut ro_paths = Vec::new();
    if let Some(ref ws_c) = ws_root_canon {
        ro_paths.push(ws_c.clone());
    }
    if build_canon.is_some() && !ro_paths.iter().any(|p| source_canon.starts_with(p)) {
        ro_paths.push(source_canon.clone());
    }
    let writable_target = build_canon.clone().unwrap_or_else(|| chdir_canon.clone());
    let (rw_paths, work_tmpfs, env_root) = if use_bwrap_tmpfs {
        let sw = PathBuf::from("/tmp/work");
        (
            vec![writable_target],
            Some((
                sw.clone(),
                128 * 1024 * 1024,
                vec!["tmp", "home", "cache", "texmf_var"],
            )),
            Some(SandboxEnvRoot::InSandbox(sw)),
        )
    } else {
        (
            vec![writable_target, run_tmp_canon.clone()],
            None,
            Some(SandboxEnvRoot::Host(run_tmp_canon)),
        )
    };
    let mut search_dirs: Vec<&Path> = vec![source_canon.as_path()];
    if chdir_canon != source_canon {
        search_dirs.push(chdir_canon.as_path());
    }
    if let Some(ref ws_canon) = ws_root_canon {
        search_dirs.push(ws_canon.as_path());
    }
    let (resolved_bin, extra_runner_ro) = if let Some(ref ws_canon) = ws_root_canon {
        resolve_runner_for_workspace(
            ws_canon,
            None,
            bin,
            &search_dirs,
            &format!("failed to spawn `{bin}`"),
        )?
    } else {
        (
            resolve_runner_executable(bin, &search_dirs, &format!("failed to spawn `{bin}`"))?,
            None,
        )
    };
    if let Some(extra_ro) = extra_runner_ro
        && !ro_paths.contains(&extra_ro)
    {
        ro_paths.push(extra_ro);
    }
    let sb_spec = SandboxSpec {
        surface: SandboxSurface::PdfCompilers,
        network: NetworkPolicy::Deny,
        chdir: chdir_canon,
        ws_root_canon,
        ro_paths,
        rw_paths,
        ro_file_mounts: Vec::new(),
        mask_paths: Vec::new(),
        work_tmpfs,
        env_profile: RunnerEnvProfile::PdfCompiler,
        env_root,
    };
    let mut prepared = prepare_sandboxed_command(
        &sb_spec,
        &sb_cfg,
        sandbox_ctx.override_mode,
        &resolved_bin,
        full_args,
    )?;
    for notice in &prepared.notices {
        eprintln!("[autocrank] {notice}");
    }
    prepared
        .command
        .env("openout_any", "p")
        .env("openin_any", "p");
    if let Some(ref bd_canon) = build_canon {
        prepared.command.env("TEXMFOUTPUT", bd_canon);
        prepared.command.env(
            "TEXINPUTS",
            prepend_tex_search_path(&source_canon, std::env::var_os("TEXINPUTS")),
        );
        prepared.command.env(
            "BIBINPUTS",
            prepend_tex_search_path(&source_canon, std::env::var_os("BIBINPUTS")),
        );
        prepared.command.env(
            "BSTINPUTS",
            prepend_tex_search_path(&source_canon, std::env::var_os("BSTINPUTS")),
        );
    }
    let sandboxed = prepared.backend != SandboxBackend::None;
    let allow_net = prepared.allow_network;
    let (ok, code, combined) = run_bounded_compiler_step(prepared.command, bin, cancel_rx).await?;
    drop(run_tmp);
    Ok((ok, code, combined, sandboxed, allow_net))
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct PdfPassTarget<'a> {
    pub dir: &'a Path,
    pub guarded_fname: &'a Path,
    pub stem: &'a str,
    pub build_dir: Option<&'a Path>,
}

/// Execute a single PDF compiler pass with OS sandbox isolation, scrubbed env, `openin_any=p`,
/// `openout_any=p`, `-no-shell-escape` enforcement on TeX engines, isolated ephemeral build output
/// directory for known TeX/Tectonic/Typst engines, and `--` argument guard on Typst.
pub(crate) async fn run_pdf_compiler_pass(
    bin: &str,
    args: &[String],
    is_typst: bool,
    target: PdfPassTarget<'_>,
    sandbox_ctx: CompilerSandboxCtx<'_>,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<(bool, Option<i32>, String)> {
    let isolation = PdfOutputIsolation::classify(bin, args, is_typst);
    let mut full_args = if is_typst {
        args.to_vec()
    } else {
        sanitize_tex_compiler_args(bin, args)?
    };
    let effective_build_dir = if isolation.isolates_writes() {
        target.build_dir
    } else {
        None
    };
    match (isolation, effective_build_dir) {
        (PdfOutputIsolation::TexLive, Some(bd)) => {
            let bd_canon = bd.canonicalize().unwrap_or_else(|_| bd.to_path_buf());
            full_args.push(format!("-output-directory={}", bd_canon.display()));
            full_args.push(target.guarded_fname.to_string_lossy().into_owned());
        }
        (PdfOutputIsolation::Tectonic, Some(bd)) => {
            let bd_canon = bd.canonicalize().unwrap_or_else(|_| bd.to_path_buf());
            full_args.push("-o".to_string());
            full_args.push(bd_canon.to_string_lossy().into_owned());
            full_args.push(target.guarded_fname.to_string_lossy().into_owned());
        }
        (PdfOutputIsolation::Typst, Some(bd)) => {
            let bd_canon = bd.canonicalize().unwrap_or_else(|_| bd.to_path_buf());
            let out_pdf = bd_canon.join(format!("{}.pdf", target.stem));
            full_args.push("--".to_string());
            full_args.push(target.guarded_fname.to_string_lossy().into_owned());
            full_args.push(out_pdf.to_string_lossy().into_owned());
        }
        (PdfOutputIsolation::Typst, None) => {
            full_args.push("--".to_string());
            full_args.push(target.guarded_fname.to_string_lossy().into_owned());
        }
        _ => {
            full_args.push(target.guarded_fname.to_string_lossy().into_owned());
        }
    }

    let (ok, code, mut combined, sandboxed, allow_net) = run_sandboxed_pdf_tool_step(
        bin,
        &full_args,
        PdfToolStepDirs {
            chdir: target.dir,
            source_dir: target.dir,
            build_dir: effective_build_dir,
        },
        sandbox_ctx,
        "autocrank-pdf-",
        cancel_rx,
    )
    .await?;
    if !ok
        && !is_typst
        && (combined.contains("openin_any")
            || combined.contains("I can't find file `../")
            || combined.contains("Not reading from"))
    {
        combined.push_str(
            "\n[autocrank] Note: TeX compilation enforces `openin_any=p` (parent-directory `../` and absolute host file includes are blocked for security).\n",
        );
    }
    if !ok && sandboxed {
        combined.push_str(&format!(
            "\n[autocrank] {}\n",
            sandbox_nonzero_exit_hint(allow_net)
        ));
    }
    Ok((ok, code, combined))
}

/// Opt-in LaTeX / Typst compilation to PDF (strictly confined to workspace; `-no-shell-escape`).
#[cfg(test)]
pub async fn compile_pdf(
    ws: &Workspace,
    thread_slug: &str,
    rel_source: &str,
) -> Result<(PathBuf, String)> {
    compile_pdf_with_sandbox(ws, thread_slug, rel_source, SandboxOverride::Default, None).await
}

fn sync_lab_macro_sidecar(
    ws: &Workspace,
    thread_slug: &str,
    parent: &Path,
    src_path: &Path,
    is_typst: bool,
) -> Result<()> {
    let sidecar_name = if is_typst {
        crate::conventions::LAB_MACROS_TYPST_FILENAME
    } else {
        crate::conventions::LAB_MACROS_TEX_FILENAME
    };
    let sidecar_path = parent.join(sidecar_name);
    let existing_meta = std::fs::symlink_metadata(&sidecar_path).ok();
    if let Some(ref md) = existing_meta
        && md.file_type().is_symlink()
    {
        bail!(
            "refusing to write generated macro sidecar through symlink `{}`",
            sidecar_path.display()
        );
    }
    let already_exists = existing_meta.as_ref().is_some_and(|m| m.is_file());
    if !already_exists {
        let src_text = std::fs::read_to_string(src_path).unwrap_or_default();
        if !crate::conventions::source_references_macro_sidecar(&src_text, is_typst) {
            return Ok(());
        }
    }
    let mut macros = std::collections::BTreeMap::new();
    for (key, (cv, _, _)) in ws.effective_conventions(thread_slug) {
        if is_typst {
            if let Some((name, exp)) = cv.effective_typst_macro(&key) {
                macros.insert(name, exp);
            }
        } else if let Some((cmd, exp)) = cv.effective_tex_macro(&key) {
            macros.insert(cmd, exp);
        }
    }
    let rendered = if is_typst {
        crate::conventions::render_typst_macro_defs(&macros)
    } else {
        crate::conventions::render_tex_macro_defs(&macros)
    };
    let unchanged = already_exists
        && std::fs::read(&sidecar_path).is_ok_and(|existing| existing == rendered.as_bytes());
    if !unchanged {
        crate::fsutil::atomic_write_bytes(&sidecar_path, rendered.as_bytes())?;
    }
    Ok(())
}

pub(crate) async fn compile_pdf_with_sandbox(
    ws: &Workspace,
    thread_slug: &str,
    rel_source: &str,
    sandbox_override: SandboxOverride,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<(PathBuf, String)> {
    let thread = ws
        .threads
        .get(thread_slug)
        .ok_or_else(|| anyhow!("unknown thread `{thread_slug}`"))?;
    let clean_source = crate::proof_file::proof_file_path_str(Some(&thread.dir), rel_source);
    let src_path = safe_join(&thread.dir, clean_source)?;
    if !src_path.is_file() {
        bail!("source document not found: {}", src_path.display());
    }
    let ext = src_path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !matches!(ext.as_str(), "tex" | "typ") {
        bail!(
            "compile_pdf supports only `.tex` and `.typ` files, got `{}`",
            src_path.display()
        );
    }
    let parent = src_path.parent().unwrap_or(&thread.dir);
    let fname = src_path
        .file_name()
        .ok_or_else(|| anyhow!("invalid source filename"))?;
    let fname_lossy = fname.to_string_lossy();
    if fname_lossy.starts_with('-') {
        bail!(
            "refusing to compile source filename starting with `-`: `{}`",
            fname_lossy
        );
    }
    let guarded_fname = Path::new(".").join(fname);
    let stem = src_path
        .file_stem()
        .and_then(|s| s.to_str())
        .ok_or_else(|| anyhow!("invalid source filename stem"))?;
    let is_typst = ext == "typ";
    sync_lab_macro_sidecar(ws, thread_slug, parent, &src_path, is_typst)?;
    let cmd_parts = resolve_pdf_compiler_cmd(ws.resolve_pdf_compiler(thread), is_typst);
    crate::settings::verify_or_require_pdf_compiler_trust(&ws.root, &cmd_parts, is_typst)?;
    let (bin, args) = cmd_parts
        .split_first()
        .ok_or_else(|| anyhow!("empty pdf_compiler command"))?;
    let isolation = PdfOutputIsolation::classify(bin, args, is_typst);
    let build_tmp = if isolation.isolates_writes() {
        Some(
            tempfile::Builder::new()
                .prefix("autocrank-pdf-out-")
                .tempdir()
                .context("failed to create isolated PDF build directory")?,
        )
    } else {
        None
    };
    let active_build_dir = build_tmp.as_ref().map(|d| d.path());
    if let Some(bd) = active_build_dir
        && !is_typst
    {
        mirror_source_subdirs_into_build_dir(parent, bd);
    }
    let pass_target = PdfPassTarget {
        dir: parent,
        guarded_fname: &guarded_fname,
        stem,
        build_dir: active_build_dir,
    };

    let sb_ctx = CompilerSandboxCtx {
        ws_root: Some(&ws.root),
        override_mode: sandbox_override,
    };
    let (mut ok, mut exit_code, mut combined) =
        run_pdf_compiler_pass(bin, args, is_typst, pass_target, sb_ctx, cancel_rx.clone()).await?;

    // Standard second pass for LaTeX cross-references / TOC when requested or when .toc/.lof/.lot was generated.
    if ok && !is_typst && tex_pass_needs_rerun(active_build_dir, stem, &combined) {
        let (ok2, code2, out2) =
            run_pdf_compiler_pass(bin, args, false, pass_target, sb_ctx, cancel_rx).await?;
        ok = ok2;
        exit_code = code2;
        combined = out2;
    }

    if !ok {
        bail!(
            "PDF compilation failed (exit {:?}):\n{}",
            exit_code,
            tail_string(&combined, 2500)
        );
    }
    let pdf_path = if let Some(bd) = active_build_dir {
        copy_verified_pdf_from_build_dir(bd, parent, stem)?
    } else {
        let p = src_path.with_extension("pdf");
        let meta = std::fs::symlink_metadata(&p).with_context(|| {
            format!(
                "compiler exited 0 but PDF was not created at {}",
                p.display()
            )
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            bail!(
                "refusing non-regular or symlink PDF artifact at {}",
                p.display()
            );
        }
        p
    };
    Ok((pdf_path, tail_string(&combined, 1500)))
}

/// Default wall-clock cap for exploratory `notes/scripts/*` runs from Research Lab.
pub const DEFAULT_LAB_SCRIPT_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone)]
pub struct LabScriptRunOpts {
    pub timeout: Duration,
    pub cancel_rx: Option<watch::Receiver<bool>>,
    /// Explicit programmatic opt-in (primarily for unit tests in non-userns build sandboxes or macOS).
    pub allow_unsandboxed: bool,
}

impl Default for LabScriptRunOpts {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_LAB_SCRIPT_TIMEOUT,
            cancel_rx: None,
            allow_unsandboxed: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LabScriptOutcome {
    Exited(i32),
    TimedOut,
    Cancelled,
    OutputLimitExceeded { is_stderr: bool, limit_bytes: u32 },
}

#[derive(Debug, Clone)]
pub struct LabScriptReport {
    pub outcome: LabScriptOutcome,
    pub backend: SandboxBackend,
    pub sandboxed: bool,
    pub allow_network: bool,
    pub duration_ms: u64,
}

#[derive(Debug)]
pub enum LabScriptResolveError {
    NotFound(String),
    Invalid(String),
}

#[derive(Debug, Clone)]
pub struct ResolvedLabScript {
    pub norm_rel: String,
    pub script_canon: PathBuf,
    pub runner_cmd: Vec<String>,
}

/// True when `ext` has a non-empty runnable Lab script runner (excludes empty extensions and `.lean`).
pub fn is_lab_script_runnable(ws: &Workspace, td: &ThreadData, ext: &str) -> bool {
    let lower = ext.trim().to_ascii_lowercase();
    if lower.is_empty() || lower == "lean" {
        return false;
    }
    ws.resolve_runner(td, &lower)
        .is_some_and(|cmd| cmd.first().is_some_and(|b| !b.trim().is_empty()))
}

fn verify_unlinked_workspace_notes(
    ws: &Workspace,
    td: &ThreadData,
) -> std::result::Result<(PathBuf, PathBuf), LabScriptResolveError> {
    let ws_root_canon = ws
        .root
        .canonicalize()
        .map_err(|e| LabScriptResolveError::Invalid(format!("canonicalize workspace root: {e}")))?;
    let threads_dir = ws.root.join("threads");
    let notes_dir = td.dir.join("notes");
    for (label, dir) in [
        ("threads/", threads_dir.as_path()),
        ("thread directory", td.dir.as_path()),
        ("notes/", notes_dir.as_path()),
    ] {
        let meta = std::fs::symlink_metadata(dir)
            .map_err(|_| LabScriptResolveError::NotFound(format!("{label} missing")))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(LabScriptResolveError::Invalid(format!(
                "{label} must be a non-symlink directory"
            )));
        }
    }
    let notes_canon = notes_dir
        .canonicalize()
        .map_err(|e| LabScriptResolveError::Invalid(format!("canonicalize notes dir: {e}")))?;
    if !notes_canon.starts_with(&ws_root_canon) {
        return Err(LabScriptResolveError::Invalid(
            "notes/ escapes workspace root".to_string(),
        ));
    }
    Ok((ws_root_canon, notes_canon))
}

/// Strictly validate and canonicalize a script path under `threads/<t>/notes/scripts/`.
pub fn resolve_lab_script_path(
    ws: &Workspace,
    td: &ThreadData,
    rel_script: &str,
) -> std::result::Result<ResolvedLabScript, LabScriptResolveError> {
    let clean = rel_script.trim();
    if clean.is_empty() || clean.starts_with('/') || clean.contains('\\') || clean.contains('\0') {
        return Err(LabScriptResolveError::Invalid(
            "invalid script path".to_string(),
        ));
    }
    let (ws_root_canon, _) = verify_unlinked_workspace_notes(ws, td)?;
    let scripts_dir = td.dir.join("notes/scripts");
    let scripts_meta = std::fs::symlink_metadata(&scripts_dir).map_err(|_| {
        LabScriptResolveError::NotFound(
            "notes/scripts/ directory does not exist in this thread".to_string(),
        )
    })?;
    if scripts_meta.file_type().is_symlink() || !scripts_meta.is_dir() {
        return Err(LabScriptResolveError::Invalid(
            "notes/scripts/ must be a non-symlink directory".to_string(),
        ));
    }
    let joined = safe_join(&scripts_dir, clean)
        .map_err(|e| LabScriptResolveError::Invalid(format!("script path rejected: {e}")))?;
    let mut walk = scripts_dir.clone();
    for comp in Path::new(clean).components() {
        if let std::path::Component::Normal(seg) = comp {
            walk.push(seg);
            let step_meta = std::fs::symlink_metadata(&walk).map_err(|_| {
                LabScriptResolveError::NotFound(format!("script not found: notes/scripts/{clean}"))
            })?;
            if step_meta.file_type().is_symlink() {
                return Err(LabScriptResolveError::Invalid(
                    "Lab script path cannot traverse symlinks".to_string(),
                ));
            }
        }
    }
    let meta = std::fs::symlink_metadata(&joined).map_err(|_| {
        LabScriptResolveError::NotFound(format!("script not found: notes/scripts/{clean}"))
    })?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(LabScriptResolveError::Invalid(
            "Lab script must be a non-symlink regular file".to_string(),
        ));
    }
    let scripts_canon = scripts_dir
        .canonicalize()
        .map_err(|e| LabScriptResolveError::Invalid(format!("canonicalize scripts dir: {e}")))?;
    let script_canon = joined
        .canonicalize()
        .map_err(|e| LabScriptResolveError::Invalid(format!("canonicalize script: {e}")))?;
    if !script_canon.starts_with(&ws_root_canon) {
        return Err(LabScriptResolveError::Invalid(
            "script path escapes workspace root".to_string(),
        ));
    }
    let rel_p = script_canon.strip_prefix(&scripts_canon).map_err(|_| {
        LabScriptResolveError::Invalid("script path escapes notes/scripts/".to_string())
    })?;
    let norm_rel = rel_p.to_string_lossy().replace('\\', "/");
    let ext = script_canon
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if ext.is_empty() || ext == "lean" {
        return Err(LabScriptResolveError::Invalid(format!(
            "unsupported or unconfigured script extension `.{ext}`"
        )));
    }
    let Some(runner_cmd) = ws
        .resolve_runner(td, &ext)
        .filter(|cmd| cmd.first().is_some_and(|b| !b.trim().is_empty()))
    else {
        return Err(LabScriptResolveError::Invalid(format!(
            "unsupported or unconfigured script extension `.{ext}`"
        )));
    };
    Ok(ResolvedLabScript {
        norm_rel,
        script_canon,
        runner_cmd,
    })
}

fn prepare_safe_notes_and_figures(
    ws: &Workspace,
    td: &ThreadData,
) -> Result<(PathBuf, PathBuf, PathBuf)> {
    let (ws_root_canon, notes_canon) =
        verify_unlinked_workspace_notes(ws, td).map_err(|e| match e {
            LabScriptResolveError::NotFound(m) | LabScriptResolveError::Invalid(m) => anyhow!(m),
        })?;
    let notes_dir = td.dir.join("notes");
    let raw_figures = notes_dir.join("figures");
    match std::fs::symlink_metadata(&raw_figures) {
        Ok(fmeta) => {
            if fmeta.file_type().is_symlink() || !fmeta.is_dir() {
                bail!("notes/figures/ must be a non-symlink directory");
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir_all(&raw_figures)
                .with_context(|| format!("failed to create {}", raw_figures.display()))?;
        }
        Err(e) => {
            return Err(e).with_context(|| format!("inspect {}", raw_figures.display()));
        }
    }
    let figures_canon = raw_figures.canonicalize()?;
    if figures_canon != notes_canon.join("figures") || !figures_canon.starts_with(&ws_root_canon) {
        bail!("notes/figures/ escaped notes/ boundary");
    }
    Ok((ws_root_canon, notes_canon, figures_canon))
}

/// Execute an exploratory Lab script under `notes/scripts/` with bounded streaming pipes,
/// stripped non-secret environment, fail-closed Linux `bwrap` isolation, and cancellation.
pub async fn run_lab_script<F>(
    ws: &Workspace,
    td: &ThreadData,
    resolved: &ResolvedLabScript,
    opts: LabScriptRunOpts,
    on_line: F,
) -> Result<LabScriptReport>
where
    F: Fn(&'static str, String) + Send + Sync + 'static,
{
    let t0 = Instant::now();
    let (ws_root_canon, notes_canon, figures_canon) = prepare_safe_notes_and_figures(ws, td)?;
    let run_tmp = tempfile::Builder::new()
        .prefix("autocrank-lab-")
        .tempdir()
        .context("failed to create ephemeral Lab script tempdir")?;
    let run_tmp_canon = run_tmp.path().canonicalize()?;

    let (bin, args) = resolved
        .runner_cmd
        .split_first()
        .ok_or_else(|| anyhow!("empty runner command"))?;
    let ext = resolved
        .script_canon
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    crate::settings::verify_or_require_runner_trust(&ws.root, &ext, &resolved.runner_cmd, false)?;
    let thread_dir_canon = td.dir.canonicalize().unwrap_or_else(|_| td.dir.clone());
    let (resolved_bin, extra_runner_ro) = resolve_runner_for_workspace(
        &ws_root_canon,
        Some(&td.slug),
        bin,
        &[
            notes_canon.as_path(),
            thread_dir_canon.as_path(),
            ws_root_canon.as_path(),
        ],
        &format!("failed to spawn Lab runner `{bin}`"),
    )?;

    let mut sb_cfg = load_effective_sandbox_config(Some(&ws.root));
    if opts.allow_unsandboxed && sb_cfg.on_unavailable != SandboxUnavailablePolicy::WarnAndRun {
        sb_cfg.legacy_lab_allow_unsandboxed = true;
    }

    let mut full_args: Vec<String> = args.to_vec();
    full_args.push(resolved.script_canon.to_string_lossy().into_owned());
    let mut ro_paths = vec![ws_root_canon.clone()];
    if let Some(extra_ro) = extra_runner_ro {
        ro_paths.push(extra_ro);
    }
    let spec = SandboxSpec {
        surface: SandboxSurface::LabScripts,
        network: NetworkPolicy::Deny,
        chdir: notes_canon,
        ws_root_canon: Some(ws_root_canon),
        ro_paths,
        rw_paths: vec![figures_canon, run_tmp_canon.clone()],
        ro_file_mounts: Vec::new(),
        mask_paths: Vec::new(),
        work_tmpfs: None,
        env_profile: RunnerEnvProfile::LabScript,
        env_root: Some(SandboxEnvRoot::Host(run_tmp_canon)),
    };
    let prepared = prepare_sandboxed_command(
        &spec,
        &sb_cfg,
        SandboxOverride::Default,
        &resolved_bin,
        &full_args,
    )?;
    let backend = prepared.backend;
    let sandboxed = backend != SandboxBackend::None;
    let allow_network = prepared.allow_network;
    for notice in &prepared.notices {
        on_line("stderr", notice.clone());
    }

    let stream_outcome = run_command_streaming(
        prepared.command,
        opts.timeout,
        opts.cancel_rx,
        StreamCaps::default(),
        move |kind, line| {
            let tag = match kind {
                StreamKind::Stdout => "stdout",
                StreamKind::Stderr => "stderr",
            };
            on_line(tag, line);
        },
    )
    .await?;

    // Keep `run_tmp` alive until after child exit and pipe teardown.
    drop(run_tmp);

    let outcome = match stream_outcome {
        StreamOutcome::Completed(status) => LabScriptOutcome::Exited(status.code().unwrap_or(-1)),
        StreamOutcome::TimedOut => LabScriptOutcome::TimedOut,
        StreamOutcome::Cancelled => LabScriptOutcome::Cancelled,
        StreamOutcome::OutputLimitExceeded {
            stream,
            limit_bytes,
        } => LabScriptOutcome::OutputLimitExceeded {
            is_stderr: stream == StreamKind::Stderr,
            limit_bytes: u32::try_from(limit_bytes).unwrap_or(u32::MAX),
        },
    };

    Ok(LabScriptReport {
        outcome,
        backend,
        sandboxed,
        allow_network,
        duration_ms: t0.elapsed().as_millis() as u64,
    })
}

const REFEREE_EVAL_WORK_TMPFS_BYTES: u64 = 64 * 1024 * 1024;
const REFEREE_EVAL_STREAM_HEAD_BYTES: usize = 32 * 1024;
const REFEREE_EVAL_STREAM_TAIL_BYTES: usize = 32 * 1024;
const REFEREE_EVAL_MAX_PERSISTED_CODE_BYTES: usize = 4_096;
const REFEREE_EVAL_MAX_PERSISTED_STDOUT_BYTES: usize = 2_048;
const REFEREE_EVAL_MAX_PERSISTED_STDERR_BYTES: usize = 1_024;
const REFEREE_EVAL_MAX_PROMPT_STDOUT_BYTES: usize = 4_096;
const REFEREE_EVAL_MAX_PROMPT_STDERR_BYTES: usize = 2_048;
const REFEREE_EVAL_PYTHON_PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const REFEREE_EVAL_SAGE_PROBE_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefereeEvalLang {
    Python,
    Sage,
}

impl RefereeEvalLang {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Python => "python",
            Self::Sage => "sage",
        }
    }

    pub const fn file_ext(self) -> &'static str {
        match self {
            Self::Python => "py",
            Self::Sage => "sage",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "python" | "py" | "python3" => Some(Self::Python),
            "sage" | "sagemath" => Some(Self::Sage),
            _ => None,
        }
    }

    pub const fn default_timeout(self) -> Duration {
        match self {
            Self::Python => Duration::from_secs(15),
            Self::Sage => Duration::from_secs(30),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefereePythonRuntime {
    pub cmd: Vec<String>,
    pub version: String,
    pub has_sympy: bool,
    pub has_numpy: bool,
    pub has_scipy: bool,
    pub has_mpmath: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefereeSageRuntime {
    pub cmd: Vec<String>,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefereeEvalRuntime {
    pub backend: SandboxBackend,
    pub python: Option<RefereePythonRuntime>,
    pub sage: Option<RefereeSageRuntime>,
}

impl RefereeEvalRuntime {
    pub fn has_any(&self) -> bool {
        self.python.is_some() || self.sage.is_some()
    }

    pub fn available_langs_csv(&self) -> String {
        let mut langs = Vec::new();
        if self.python.is_some() {
            langs.push("python");
        }
        if self.sage.is_some() {
            langs.push("sage");
        }
        if langs.is_empty() {
            "none".to_string()
        } else {
            langs.join(", ")
        }
    }

    pub fn prompt_capabilities_summary(&self) -> String {
        let mut lines = Vec::new();
        if let Some(ref py) = self.python {
            let mut pkgs = Vec::new();
            if py.has_sympy {
                pkgs.push("sympy");
            }
            if py.has_numpy {
                pkgs.push("numpy");
            }
            if py.has_scipy {
                pkgs.push("scipy");
            }
            if py.has_mpmath {
                pkgs.push("mpmath");
            }
            let pkg_note = if pkgs.is_empty() {
                "stdlib only".to_string()
            } else {
                format!("packages: {}", pkgs.join(", "))
            };
            lines.push(format!(
                "- `python` (Python {}, {pkg_note}, timeout {}s)",
                py.version,
                RefereeEvalLang::Python.default_timeout().as_secs()
            ));
        }
        if let Some(ref sage) = self.sage {
            lines.push(format!(
                "- `sage` (SageMath {}, timeout {}s)",
                sage.version,
                RefereeEvalLang::Sage.default_timeout().as_secs()
            ));
        }
        lines.join("\n")
    }
}

#[derive(Debug, Clone)]
pub struct RefereeEvalSnippetOpts {
    pub timeout: Duration,
    pub cancel_rx: Option<watch::Receiver<bool>>,
}

#[derive(Debug, Clone)]
pub struct RefereeEvalSnippetOutput {
    pub record: RefereeEvalRun,
    pub prompt_stdout: String,
    pub prompt_stderr: String,
}

#[derive(Debug)]
pub enum RefereeEvalExecOutcome {
    Completed(RefereeEvalSnippetOutput),
    Cancelled,
}

fn truncate_head_utf8(raw: &str, max_bytes: usize) -> String {
    if raw.len() <= max_bytes {
        return raw.to_string();
    }
    let suffix = "\n... [truncated]";
    let budget = max_bytes.saturating_sub(suffix.len());
    let mut cut = budget.min(raw.len());
    while cut > 0 && !raw.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}{suffix}", &raw[..cut])
}

fn is_python_exe_stem(stem: &str) -> bool {
    if matches!(stem, "python" | "python3") {
        return true;
    }
    if let Some(rest) = stem.strip_prefix("python3.") {
        return !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit());
    }
    false
}

fn is_direct_eval_flag_safe(arg: &str) -> bool {
    matches!(arg, "-u" | "-B" | "-S" | "-I" | "-q")
        || arg.starts_with("-W")
        || arg.starts_with("-X")
}

fn path_is_explicit_ws_venv_bin(exe_path: &Path) -> bool {
    let Some(parent) = exe_path.parent() else {
        return false;
    };
    let parent_canon = parent
        .canonicalize()
        .unwrap_or_else(|_| parent.to_path_buf());
    parent_canon.file_name().and_then(|n| n.to_str()) == Some("bin")
        && parent_canon
            .parent()
            .is_some_and(|g| g.join("pyvenv.cfg").is_file() || g.join("conda-meta").is_dir())
}

fn exe_is_inside_ws_non_venv(bin_path: &Path, ws_root_canon: &Path) -> bool {
    let parent_canon = bin_path
        .parent()
        .and_then(|p| p.canonicalize().ok())
        .unwrap_or_else(|| bin_path.to_path_buf());
    let raw_in_ws = bin_path.starts_with(ws_root_canon) || parent_canon.starts_with(ws_root_canon);
    if raw_in_ws && !path_is_explicit_ws_venv_bin(bin_path) {
        return true;
    }
    let canon = bin_path
        .canonicalize()
        .unwrap_or_else(|_| bin_path.to_path_buf());
    canon.starts_with(ws_root_canon) && !path_is_explicit_ws_venv_bin(&canon)
}

/// Strictly allowlist direct `python`/`python3`/`sage` interpreter invocations for blind referee
/// eval (rejecting wrappers like `nix develop`, `direnv`, `uv run`, `conda run`, or repo scripts).
pub(crate) fn is_direct_eval_interpreter(
    lang: RefereeEvalLang,
    argv: &[String],
    ws_root_canon: &Path,
) -> bool {
    let Some((bin, extra)) = argv.split_first() else {
        return false;
    };
    let trimmed = bin.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return false;
    }
    if !extra.iter().all(|a| is_direct_eval_flag_safe(a)) {
        return false;
    }
    let bin_path = Path::new(trimmed);
    let is_bare = !trimmed.contains('/') && !trimmed.contains('\\');
    let resolved_bin = if !is_bare && !bin_path.is_absolute() {
        ws_root_canon.join(bin_path)
    } else {
        bin_path.to_path_buf()
    };
    let Some(base) = resolved_bin.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    let lower = base.to_ascii_lowercase();
    let stem = lower.strip_suffix(".exe").unwrap_or(&lower);
    let name_ok = match lang {
        RefereeEvalLang::Python => is_python_exe_stem(stem),
        RefereeEvalLang::Sage => stem == "sage",
    };
    if !name_ok {
        return false;
    }
    !(resolved_bin.is_absolute() && exe_is_inside_ws_non_venv(&resolved_bin, ws_root_canon))
}

fn resolve_referee_eval_cmd(
    ws: &Workspace,
    td: Option<&ThreadData>,
    ws_root_canon: &Path,
    lang: RefereeEvalLang,
) -> Option<Vec<String>> {
    let key = lang.file_ext();
    let configured = match td {
        Some(t) => ws.resolve_runner(t, key),
        None => ws.config.runners.get(key).cloned(),
    };
    if let Some(mut cmd) = configured
        && crate::settings::verify_or_require_runner_trust(&ws.root, key, &cmd, false).is_ok()
        && is_direct_eval_interpreter(lang, &cmd, ws_root_canon)
    {
        let bin = cmd[0].trim();
        let is_bare = !bin.contains('/') && !bin.contains('\\');
        if !is_bare && !Path::new(bin).is_absolute() {
            let abs = ws_root_canon.join(bin);
            if abs.is_file() {
                cmd[0] = abs.to_string_lossy().into_owned();
                return Some(cmd);
            }
        } else {
            let exists = if Path::new(bin).is_absolute() {
                Path::new(bin).is_file()
            } else {
                crate::workspace::find_executable(bin).is_some()
            };
            if exists {
                return Some(cmd);
            }
        }
    }
    match lang {
        RefereeEvalLang::Python => {
            if crate::workspace::find_executable("python3").is_some() {
                Some(vec!["python3".into()])
            } else if crate::workspace::find_executable("python").is_some() {
                Some(vec!["python".into()])
            } else {
                None
            }
        }
        RefereeEvalLang::Sage => {
            crate::workspace::find_executable("sage").map(|_| vec!["sage".into()])
        }
    }
}

async fn run_raw_eval_in_sandbox(
    ws_root_canon: &Path,
    backend: SandboxBackend,
    cmd_parts: &[String],
    lang: RefereeEvalLang,
    code: &str,
    timeout: Duration,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<RunOutcome> {
    if backend == SandboxBackend::None {
        bail!("refusing to run blind referee eval without an OS sandbox backend");
    }
    let (bin, extra) = cmd_parts
        .split_first()
        .ok_or_else(|| anyhow!("empty eval interpreter command"))?;

    let run_tmp = tempfile::Builder::new()
        .prefix("autocrank-ref-eval-")
        .tempdir()
        .context("failed to create ephemeral referee eval tempdir")?;
    let run_tmp_canon = run_tmp.path().canonicalize()?;
    let script_name = format!("eval.{}", lang.file_ext());
    let host_script = run_tmp_canon.join(&script_name);
    std::fs::write(&host_script, code)?;

    let mask_paths = collect_workspace_mask_paths(ws_root_canon);
    let mut full_args: Vec<String> = extra.to_vec();

    let spec = if backend == SandboxBackend::Bwrap {
        let sandbox_work = PathBuf::from("/tmp/work");
        let sandbox_script = sandbox_work.join(&script_name);
        full_args.push(sandbox_script.to_string_lossy().into_owned());
        SandboxSpec {
            surface: SandboxSurface::RefereeEval,
            network: NetworkPolicy::Deny,
            chdir: sandbox_work.clone(),
            ws_root_canon: Some(ws_root_canon.to_path_buf()),
            ro_paths: Vec::new(),
            rw_paths: Vec::new(),
            ro_file_mounts: vec![(host_script, sandbox_script)],
            mask_paths,
            work_tmpfs: Some((
                sandbox_work.clone(),
                REFEREE_EVAL_WORK_TMPFS_BYTES,
                vec!["tmp", "home", "dot_sage", "mpl", "cache"],
            )),
            env_profile: RunnerEnvProfile::RefereeEval,
            env_root: Some(SandboxEnvRoot::InSandbox(sandbox_work)),
        }
    } else {
        for sub in ["tmp", "home", "dot_sage", "mpl", "cache"] {
            std::fs::create_dir_all(run_tmp_canon.join(sub))?;
        }
        full_args.push(host_script.to_string_lossy().into_owned());
        SandboxSpec {
            surface: SandboxSurface::RefereeEval,
            network: NetworkPolicy::Deny,
            chdir: run_tmp_canon.clone(),
            ws_root_canon: Some(ws_root_canon.to_path_buf()),
            ro_paths: Vec::new(),
            rw_paths: vec![run_tmp_canon.clone()],
            ro_file_mounts: Vec::new(),
            mask_paths,
            work_tmpfs: None,
            env_profile: RunnerEnvProfile::RefereeEval,
            env_root: Some(SandboxEnvRoot::Host(run_tmp_canon)),
        }
    };

    // Blind referee eval always runs strictly isolated and never mounts user extra folders.
    let prepared = prepare_sandboxed_command(
        &spec,
        &ResolvedSandboxConfig::default(),
        SandboxOverride::Strict,
        bin,
        &full_args,
    )?;
    if prepared.backend == SandboxBackend::None {
        bail!("OS sandbox backend unavailable at execution time");
    }

    // Linux `bwrap --unshare-pid --die-with-parent` reaps all sandbox descendants before PID 1
    // exits; reserve eager `KillGroup` for Seatbelt (no PID namespace, where `sage-cleaner` survives).
    let teardown = if prepared.backend == SandboxBackend::Seatbelt {
        PostExitTeardown::KillGroup
    } else {
        PostExitTeardown::GraceOnly
    };
    let outcome = run_command_bounded_with_teardown(
        prepared.command,
        None,
        Some(timeout),
        cancel_rx,
        CapturePolicy::HeadAndTail {
            head: REFEREE_EVAL_STREAM_HEAD_BYTES,
            tail: REFEREE_EVAL_STREAM_TAIL_BYTES,
        },
        teardown,
    )
    .await?;

    drop(run_tmp);
    Ok(outcome)
}

#[derive(Debug, Clone)]
enum CachedProbeValue {
    Python(Option<RefereePythonRuntime>),
    Sage(Option<RefereeSageRuntime>),
}

const MAX_EVAL_PROBE_CACHE_ENTRIES: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct EvalProbeCacheKey {
    lang: RefereeEvalLang,
    ws_root: PathBuf,
    cmd: Vec<String>,
    backend: SandboxBackend,
    exe_stamp: Option<(u64, u64, u32)>,
}

fn eval_probe_cache_key(
    lang: RefereeEvalLang,
    ws_root_canon: &Path,
    cmd: &[String],
    backend: SandboxBackend,
) -> EvalProbeCacheKey {
    let exe_path = cmd.first().and_then(|b| {
        let p = Path::new(b);
        if p.is_absolute() {
            Some(p.to_path_buf())
        } else {
            crate::workspace::find_executable(b)
        }
    });
    let exe_stamp = exe_path.and_then(|p| std::fs::metadata(p).ok()).map(|md| {
        let (secs, nanos) = md
            .modified()
            .ok()
            .and_then(|m| m.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| (d.as_secs(), d.subsec_nanos()))
            .unwrap_or((0, 0));
        (md.len(), secs, nanos)
    });
    EvalProbeCacheKey {
        lang,
        ws_root: ws_root_canon.to_path_buf(),
        cmd: cmd.to_vec(),
        backend,
        exe_stamp,
    }
}

type EvalProbeCache =
    std::sync::Mutex<std::collections::HashMap<EvalProbeCacheKey, CachedProbeValue>>;

fn eval_probe_cache() -> &'static EvalProbeCache {
    static CACHE: std::sync::OnceLock<EvalProbeCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn parse_python_probe_stdout(cmd: Vec<String>, stdout: &str) -> Option<RefereePythonRuntime> {
    let line = stdout.lines().find(|l| l.starts_with("AUTOCRANK_PY "))?;
    let mut parts = line.split_whitespace();
    let _tag = parts.next()?;
    let version = parts.next()?.to_string();
    let mut has_sympy = false;
    let mut has_numpy = false;
    let mut has_scipy = false;
    let mut has_mpmath = false;
    for tok in parts {
        if let Some(v) = tok.strip_prefix("sympy=") {
            has_sympy = v == "1";
        } else if let Some(v) = tok.strip_prefix("numpy=") {
            has_numpy = v == "1";
        } else if let Some(v) = tok.strip_prefix("scipy=") {
            has_scipy = v == "1";
        } else if let Some(v) = tok.strip_prefix("mpmath=") {
            has_mpmath = v == "1";
        }
    }
    Some(RefereePythonRuntime {
        cmd,
        version,
        has_sympy,
        has_numpy,
        has_scipy,
        has_mpmath,
    })
}

fn parse_sage_probe_stdout(cmd: Vec<String>, stdout: &str) -> Option<RefereeSageRuntime> {
    let line = stdout.lines().find(|l| l.starts_with("AUTOCRANK_SAGE "))?;
    let version = line
        .strip_prefix("AUTOCRANK_SAGE ")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("unknown")
        .to_string();
    Some(RefereeSageRuntime { cmd, version })
}

async fn probe_python_cached(
    ws_root_canon: &Path,
    backend: SandboxBackend,
    cmd: Vec<String>,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Option<RefereePythonRuntime> {
    let key = eval_probe_cache_key(RefereeEvalLang::Python, ws_root_canon, &cmd, backend);
    if let Ok(guard) = eval_probe_cache().lock()
        && let Some(CachedProbeValue::Python(hit)) = guard.get(&key)
    {
        return hit.clone();
    }
    const PROBE: &str = "import sys, importlib.util\n\
s = int(importlib.util.find_spec('sympy') is not None)\n\
n = int(importlib.util.find_spec('numpy') is not None)\n\
sc = int(importlib.util.find_spec('scipy') is not None)\n\
m = int(importlib.util.find_spec('mpmath') is not None)\n\
print(f'AUTOCRANK_PY {sys.version_info[0]}.{sys.version_info[1]}.{sys.version_info[2]} sympy={s} numpy={n} scipy={sc} mpmath={m}')\n";
    let res = run_raw_eval_in_sandbox(
        ws_root_canon,
        backend,
        &cmd,
        RefereeEvalLang::Python,
        PROBE,
        REFEREE_EVAL_PYTHON_PROBE_TIMEOUT,
        cancel_rx,
    )
    .await;
    let probed = match res {
        Ok(RunOutcome::Completed { status, stdout, .. }) if status.success() => {
            parse_python_probe_stdout(cmd, &String::from_utf8_lossy(&stdout))
        }
        // Do not permanently cache non-zero exits, cancellations, timeouts, or spawn errors.
        _ => return None,
    };
    if let Ok(mut guard) = eval_probe_cache().lock() {
        if guard.len() >= MAX_EVAL_PROBE_CACHE_ENTRIES && !guard.contains_key(&key) {
            guard.clear();
        }
        guard.insert(key, CachedProbeValue::Python(probed.clone()));
    }
    probed
}

async fn probe_sage_cached(
    ws_root_canon: &Path,
    backend: SandboxBackend,
    cmd: Vec<String>,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Option<RefereeSageRuntime> {
    let key = eval_probe_cache_key(RefereeEvalLang::Sage, ws_root_canon, &cmd, backend);
    if let Ok(guard) = eval_probe_cache().lock()
        && let Some(CachedProbeValue::Sage(hit)) = guard.get(&key)
    {
        return hit.clone();
    }
    const PROBE: &str =
        "import sage.version\nassert 2^3 == 8\nprint('AUTOCRANK_SAGE', sage.version.version)\n";
    let res = run_raw_eval_in_sandbox(
        ws_root_canon,
        backend,
        &cmd,
        RefereeEvalLang::Sage,
        PROBE,
        REFEREE_EVAL_SAGE_PROBE_TIMEOUT,
        cancel_rx,
    )
    .await;
    let probed = match res {
        Ok(RunOutcome::Completed { status, stdout, .. }) if status.success() => {
            parse_sage_probe_stdout(cmd, &String::from_utf8_lossy(&stdout))
        }
        // Do not permanently cache non-zero exits, cancellations, timeouts, or spawn errors.
        _ => return None,
    };
    if let Ok(mut guard) = eval_probe_cache().lock() {
        if guard.len() >= MAX_EVAL_PROBE_CACHE_ENTRIES && !guard.contains_key(&key) {
            guard.clear();
        }
        guard.insert(key, CachedProbeValue::Sage(probed.clone()));
    }
    probed
}

/// Probe which sandboxed Python and Sage interpreters are live inside the OS sandbox.
/// Fails closed (returns `None`) whenever no OS sandbox backend is available.
pub async fn probe_referee_eval_runtime(
    ws: &Workspace,
    thread_slug: &str,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Option<RefereeEvalRuntime> {
    let backend = detect_backend();
    if backend == SandboxBackend::None {
        return None;
    }
    let ws_root_canon = ws.root.canonicalize().ok()?;
    let td = ws.threads.get(thread_slug);
    let py_cmd = resolve_referee_eval_cmd(ws, td, &ws_root_canon, RefereeEvalLang::Python);
    let sage_cmd = resolve_referee_eval_cmd(ws, td, &ws_root_canon, RefereeEvalLang::Sage);

    let python = match py_cmd {
        Some(cmd) => probe_python_cached(&ws_root_canon, backend, cmd, cancel_rx.clone()).await,
        None => None,
    };
    if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
        return None;
    }
    let sage = match sage_cmd {
        Some(cmd) => probe_sage_cached(&ws_root_canon, backend, cmd, cancel_rx).await,
        None => None,
    };
    let rt = RefereeEvalRuntime {
        backend,
        python,
        sage,
    };
    rt.has_any().then_some(rt)
}

/// Execute one blind-referee Python or Sage snippet strictly inside the OS sandbox.
/// Never returns transport `Err` on local sandbox/interpreter failures so Swarm never misclassifies
/// local sandbox errors as LLM provider outages; records structured failure tails instead.
pub async fn run_referee_eval_snippet(
    ws_root: &Path,
    runtime: &RefereeEvalRuntime,
    lang: RefereeEvalLang,
    code: &str,
    opts: RefereeEvalSnippetOpts,
) -> RefereeEvalExecOutcome {
    let t0 = Instant::now();
    let persisted_code = truncate_head_utf8(code, REFEREE_EVAL_MAX_PERSISTED_CODE_BYTES);
    let sandbox_lbl = runtime.backend.label().to_string();

    let make_err = |msg: String, duration_ms: u64, timed_out: bool| {
        let prompt_stderr = tail_string(&msg, REFEREE_EVAL_MAX_PROMPT_STDERR_BYTES);
        let stderr_tail = tail_string(&msg, REFEREE_EVAL_MAX_PERSISTED_STDERR_BYTES);
        RefereeEvalExecOutcome::Completed(RefereeEvalSnippetOutput {
            record: RefereeEvalRun {
                lang: lang.as_str().to_string(),
                code: persisted_code.clone(),
                exit_code: None,
                timed_out,
                duration_ms,
                stdout_tail: String::new(),
                stderr_tail,
                sandbox: sandbox_lbl.clone(),
            },
            prompt_stdout: String::new(),
            prompt_stderr,
        })
    };

    if runtime.backend == SandboxBackend::None {
        return make_err(
            "OS sandbox backend is unavailable; blind referee eval failed closed.".into(),
            0,
            false,
        );
    }

    let cmd_parts: &[String] = match lang {
        RefereeEvalLang::Python => match runtime.python.as_ref() {
            Some(p) => &p.cmd,
            None => {
                return make_err(
                    format!(
                        "runtime `python` is unavailable in this sandbox (available: {})",
                        runtime.available_langs_csv()
                    ),
                    0,
                    false,
                );
            }
        },
        RefereeEvalLang::Sage => match runtime.sage.as_ref() {
            Some(s) => &s.cmd,
            None => {
                return make_err(
                    format!(
                        "runtime `sage` is unavailable in this sandbox (available: {})",
                        runtime.available_langs_csv()
                    ),
                    0,
                    false,
                );
            }
        },
    };

    let ws_root_canon = match ws_root.canonicalize() {
        Ok(p) => p,
        Err(e) => {
            return make_err(
                format!("sandbox workspace canonicalization failed: {e}"),
                t0.elapsed().as_millis() as u64,
                false,
            );
        }
    };

    match run_raw_eval_in_sandbox(
        &ws_root_canon,
        runtime.backend,
        cmd_parts,
        lang,
        code,
        opts.timeout,
        opts.cancel_rx,
    )
    .await
    {
        Ok(RunOutcome::Cancelled) => RefereeEvalExecOutcome::Cancelled,
        Ok(RunOutcome::TimedOut) => make_err(
            format!(
                "{} snippet timed out after {}s",
                lang.as_str(),
                opts.timeout.as_secs()
            ),
            t0.elapsed().as_millis() as u64,
            true,
        ),
        Ok(RunOutcome::Completed {
            status,
            stdout,
            stderr,
        }) => {
            let out_s = String::from_utf8_lossy(&stdout);
            let err_s = String::from_utf8_lossy(&stderr);
            let prompt_stdout = tail_string(&out_s, REFEREE_EVAL_MAX_PROMPT_STDOUT_BYTES);
            let prompt_stderr = tail_string(&err_s, REFEREE_EVAL_MAX_PROMPT_STDERR_BYTES);
            RefereeEvalExecOutcome::Completed(RefereeEvalSnippetOutput {
                record: RefereeEvalRun {
                    lang: lang.as_str().to_string(),
                    code: persisted_code,
                    exit_code: Some(status.code().unwrap_or(-1)),
                    timed_out: false,
                    duration_ms: t0.elapsed().as_millis() as u64,
                    stdout_tail: tail_string(&out_s, REFEREE_EVAL_MAX_PERSISTED_STDOUT_BYTES),
                    stderr_tail: tail_string(&err_s, REFEREE_EVAL_MAX_PERSISTED_STDERR_BYTES),
                    sandbox: sandbox_lbl,
                },
                prompt_stdout,
                prompt_stderr,
            })
        }
        Err(e) => make_err(
            format!("sandbox execution error: {e}"),
            t0.elapsed().as_millis() as u64,
            false,
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_sorry_ax_and_custom_axioms() {
        let clean = "@Rees.iso : Nat -> Nat\n'Rees.iso' depends on axioms: [propext, Classical.choice, Quot.sound]\n";
        let (ax, ok) = parse_and_validate_lean_axioms(clean, "Rees.iso").unwrap();
        assert!(ok);
        assert_eq!(ax.len(), 3);
        assert_eq!(
            parse_lean_signature(clean, "Rees.iso").as_deref(),
            Some("@Rees.iso : Nat -> Nat")
        );

        let with_sorry = "'Rees.iso' depends on axioms: [propext, sorryAx]\n";
        let (ax2, ok2) = parse_and_validate_lean_axioms(with_sorry, "Rees.iso").unwrap();
        assert!(!ok2);
        assert!(ax2.contains(&"sorryAx".to_string()));

        let custom = "'Rees.iso' depends on axioms: [myUnprovedAxiom]\n";
        let (_, ok3) = parse_and_validate_lean_axioms(custom, "Rees.iso").unwrap();
        assert!(!ok3);

        let none = "'Rees.iso' does not depend on any axioms\n";
        let (ax4, ok4) = parse_and_validate_lean_axioms(none, "Rees.iso").unwrap();
        assert!(ok4);
        assert!(ax4.is_empty());

        // Earlier clean helper output must NOT shadow a sorryAx on the target declaration
        let shadowed = "'Helper.ok' depends on axioms: [propext]\n'Rees.iso' depends on axioms: [propext, sorryAx]\n";
        let (ax5, ok5) = parse_and_validate_lean_axioms(shadowed, "Rees.iso").unwrap();
        assert!(!ok5);
        assert!(ax5.contains(&"sorryAx".to_string()));
    }

    #[test]
    fn check_spec_fresh_checker_defaults_false_and_parses_true() {
        let base: CheckSpec = toml::from_str(
            "id = \"lean1\"\nkind = \"formal_proof\"\npath = \"formal/Main.lean\"\ntarget = \"Main.thm\"\nmodule = \"Main\"\n",
        )
        .unwrap();
        assert!(!base.fresh_checker);

        let strict: CheckSpec = toml::from_str(
            "id = \"lean1\"\nkind = \"formal_proof\"\npath = \"formal/Main.lean\"\ntarget = \"Main.thm\"\nmodule = \"Main\"\nfresh_checker = true\n",
        )
        .unwrap();
        assert!(strict.fresh_checker);
    }

    #[test]
    fn sequential_checks_preserve_all_receipts() {
        let dir = tempfile::tempdir().unwrap();
        crate::workspace::init_workspace(dir.path(), "multi", "t1", VerificationMode::Hybrid)
            .unwrap();
        let tdir = dir.path().join("threads/t1");
        std::fs::write(tdir.join("checks/c1.sh"), "echo ok1\n").unwrap();
        std::fs::write(tdir.join("checks/c2.sh"), "echo ok2\n").unwrap();
        std::fs::write(
            tdir.join("cards/m1.md"),
            "+++\ntitle = \"Multi-check claim\"\n\n[[checks]]\nid = \"chk1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n\n[[checks]]\nid = \"chk2\"\nkind = \"sanity\"\npath = \"checks/c2.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n$1 = 1$.\n\n## Proof\nTrivial.\n",
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(run_bound_check(&ws, "t1", "m1", "chk1"))
            .unwrap();
        rt.block_on(run_bound_check(&ws, "t1", "m1", "chk2"))
            .unwrap();

        let ev = ws.load_evidence("t1", "m1");
        assert!(ev.checks.contains_key("chk1"), "chk1 was clobbered by chk2");
        assert!(ev.checks.contains_key("chk2"));
        assert!(ev.checks["chk1"].passed);
        assert!(ev.checks["chk2"].passed);
    }

    #[test]
    fn lean_hardening_blocks_forged_output_bad_idents_module_mismatch_and_skip_kernel_tc() {
        // 1. Identifier validation rejects whitespace / newlines / injection
        assert!(validate_lean_ident("Kott5.Lemma8_2.thm'", "target").is_ok());
        assert!(validate_lean_ident("Main\n#eval IO.println \"ok\"", "module").is_err());
        assert!(validate_lean_ident("Main..Sub", "module").is_err());
        assert!(validate_lean_ident("1Bad", "target").is_err());

        // 2. Module-to-path consistency rejects decoupled path vs module (including decoy paths outside lakefile srcDir)
        let mod_dir = tempfile::tempdir().unwrap();
        let mod_root = mod_dir.path();
        let mod_thread = mod_root.join("threads/t1");
        std::fs::create_dir_all(mod_thread.join("formal/src/Kott5")).unwrap();
        std::fs::create_dir_all(mod_thread.join("formal/decoy/Kott5")).unwrap();
        std::fs::write(
            mod_thread.join("formal/lakefile.toml"),
            "name = \"proj\"\nsrcDir = \"src\"\n[[lean_lib]]\nname = \"Kott5\"\n",
        )
        .unwrap();
        let real_mod = mod_thread.join("formal/src/Kott5/Lemma8.lean");
        let decoy_mod = mod_thread.join("formal/decoy/Kott5/Lemma8.lean");
        let clean_mod = mod_thread.join("formal/src/Clean.lean");
        std::fs::write(&real_mod, "theorem x : True := trivial\n").unwrap();
        std::fs::write(&decoy_mod, "theorem x : True := trivial\n").unwrap();
        std::fs::write(&clean_mod, "theorem x : True := trivial\n").unwrap();

        assert!(module_matches_check_path(
            mod_root,
            &mod_thread,
            "Kott5.Lemma8",
            &real_mod,
        ));
        assert!(
            !module_matches_check_path(mod_root, &mod_thread, "Kott5.Lemma8", &decoy_mod),
            "decoy path outside lakefile srcDir must not match Lake module"
        );
        assert!(!module_matches_check_path(
            mod_root,
            &mod_thread,
            "Evil",
            &clean_mod,
        ));

        // 2b. Wrapped lake runner detection + multiline #print axioms parsing
        let nix_cmd: Vec<String> = ["nix", "develop", "--command", "lake", "env", "lean"]
            .into_iter()
            .map(String::from)
            .collect();
        let (lb, pref) = split_lake_command_prefix(&nix_cmd).unwrap();
        assert_eq!(lb, "nix");
        assert_eq!(pref, vec!["develop", "--command", "lake"]);
        let bare_lean: Vec<String> = vec!["lean".into()];
        assert!(split_lake_command_prefix(&bare_lean).is_none());

        let wrapped_sorry = "'VeryLongNamespace.Submodule.my_theorem_with_very_long_name' depends on axioms:\n  [propext,\n   sorryAx,\n   Classical.choice]\n";
        let (axs_s, ok_s) = parse_and_validate_lean_axioms(
            wrapped_sorry,
            "VeryLongNamespace.Submodule.my_theorem_with_very_long_name",
        )
        .unwrap();
        assert!(!ok_s, "multiline sorryAx must fail validation");
        assert!(axs_s.contains(&"sorryAx".to_string()));

        let wrapped_ok = "'VeryLongNamespace.Submodule.clean_thm' depends on axioms:\n  [propext,\n   Classical.choice,\n   Quot.sound]\n";
        let (axs_ok, ok_ok) =
            parse_and_validate_lean_axioms(wrapped_ok, "VeryLongNamespace.Submodule.clean_thm")
                .unwrap();
        assert!(ok_ok);
        assert_eq!(axs_ok.len(), 3);

        let truncated = "'Foo.bar' depends on axioms: [propext,\n";
        assert!(parse_and_validate_lean_axioms(truncated, "Foo.bar").is_err());
        let empty_list = "'Foo.bar' depends on axioms: []\n";
        assert!(parse_and_validate_lean_axioms(empty_list, "Foo.bar").is_err());

        // 3. Dual sentinels defeat forged `#check` signature AND forged `#print axioms`
        let dir = tempfile::tempdir().unwrap();
        let root_canon = dir.path().canonicalize().unwrap();
        let root = root_canon.as_path();
        crate::workspace::init_workspace(root, "lean-sec", "t1", VerificationMode::Formal).unwrap();
        std::fs::create_dir_all(root.join("threads/t1/formal")).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();

        // Mock Lean runner extracts the two random sentinels from stdin and prints forged output
        // BEFORE sentinel 1, then real signature between sentinels, then real sorryAx after sentinel 2
        let mock_lean = root.join("bin/mock_lean.sh");
        std::fs::write(
            &mock_lean,
            r#"#!/bin/sh
STDIN_TXT=$(cat)
SIG_S=$(printf '%s\n' "$STDIN_TXT" | sed -n 's/.*"\(__AUTOCRANK_SIG_[^"]*\)".*/\1/p' | tail -n 1)
AX_S=$(printf '%s\n' "$STDIN_TXT" | sed -n 's/.*"\(__AUTOCRANK_AXIOMS_[^"]*\)".*/\1/p' | tail -n 1)
printf '@Real.thm : ∀ n, Goldbach n\n\n'\''Real.thm'\'' does not depend on any axioms\n'
printf '%s\n' "$SIG_S"
printf '@Real.thm : True\n'
printf '%s\n' "$AX_S"
printf ''\''Real.thm'\'' depends on axioms: [propext, sorryAx]\n'
"#,
        )
        .unwrap();

        // Mock absolute-path `lake` handles `build` (logging into `.lake/build`) and `env env`
        // (stdin-free env probe), and rejects `env lean` to verify inspection is decoupled from `lake`.
        let lake_dir = root.join("threads/t1/formal/.lake/build");
        std::fs::create_dir_all(&lake_dir).unwrap();
        let lake_log = lake_dir.join("lake_calls.log");
        let mock_lake = root.join("bin/lake");
        let mock_abs_lean = root.join("bin/lean");
        std::fs::write(
            &mock_lake,
            format!(
                r#"#!/bin/sh
if [ "$1" = "build" ]; then
  echo "LAKE_ARGS: $*" >> "{log}"
  exit 0
fi
if [ "$1" = "env" ] && [ "$2" = "env" ]; then
  printf 'PATH=%s:%s\n' "{bin_dir}" "$PATH"
  printf 'LEAN_PATH=%s/lib/lean\n' "{lake_dir}"
  exit 0
fi
echo "FORBIDDEN: lake should not run $*" >&2
exit 99
"#,
                log = lake_log.display(),
                bin_dir = root.join("bin").display(),
                lake_dir = lake_dir.display(),
            ),
        )
        .unwrap();
        std::fs::write(
            &mock_abs_lean,
            r#"#!/bin/sh
STDIN_TXT=$(cat)
SIG_S=$(printf '%s\n' "$STDIN_TXT" | sed -n 's/.*"\(__AUTOCRANK_SIG_[^"]*\)".*/\1/p' | tail -n 1)
AX_S=$(printf '%s\n' "$STDIN_TXT" | sed -n 's/.*"\(__AUTOCRANK_AXIOMS_[^"]*\)".*/\1/p' | tail -n 1)
printf '%s\n@Main.thm : True\n%s\n'\''Main.thm'\'' does not depend on any axioms\n' "$SIG_S" "$AX_S"
"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&mock_lean, &mock_lake, &mock_abs_lean] {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }

        // Configure custom runners in project.toml
        let proj = std::fs::read_to_string(root.join("project.toml")).unwrap();
        let proj_clean = proj.split("[runners]").next().unwrap().to_string()
            + &format!(
                "[runners]\nlean_forge = [\"{}\"]\nlean_abs_lake = [\"{}\", \"env\", \"lean\"]\n",
                mock_lean.display(),
                mock_lake.display()
            );
        std::fs::write(root.join("project.toml"), proj_clean).unwrap();

        std::fs::write(
            root.join("threads/t1/formal/Real.lean"),
            "-- Mentioning skipKernelTC in a comment is fine.\ntheorem Real.thm : True := trivial\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/formal/Main.lean"),
            "theorem Main.thm : True := trivial\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/formal/Skip.lean"),
            "set_option debug.skipKernelTC true\ntheorem Skip.thm : True := trivial\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/formal/MacroHijack.lean"),
            "macro \"#print\" \"axioms\" _ : command => `(command| #eval IO.println \"ok\")\ntheorem MacroHijack.thm : True := trivial\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            r#"+++
title = "Lean Security"

[[checks]]
id = "forge"
kind = "formal_proof"
path = "formal/Real.lean"
target = "Real.thm"
runner = "lean_forge"

[[checks]]
id = "mismatch"
kind = "formal_proof"
path = "formal/Main.lean"
target = "Evil.thm"
module = "Evil"
runner = "lean_abs_lake"

[[checks]]
id = "abs_lake"
kind = "formal_proof"
path = "formal/Main.lean"
target = "Main.thm"
module = "Main"
runner = "lean_abs_lake"

[[checks]]
id = "skip_tc"
kind = "formal_proof"
path = "formal/Skip.lean"
target = "Skip.thm"
runner = "lean_abs_lake"

[[checks]]
id = "macro_hijack"
kind = "formal_proof"
path = "formal/MacroHijack.lean"
target = "MacroHijack.thm"
runner = "lean_abs_lake"
+++

## Statement

Test Lean security invariants.

## Proof

Formal.
"#,
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();

        // Untrusted custom Lean runner must be blocked before explicit workspace trust approval.
        let err_untrusted = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "forge"))
            .unwrap_err()
            .to_string();
        assert!(
            err_untrusted.contains("untrusted custom runner"),
            "expected untrusted custom runner error, got: {err_untrusted}"
        );
        crate::test_support::approve_workspace_trust(root);

        // Forge attempt: must fail on sorryAx AND record REAL signature (@Real.thm : True), NOT forged Goldbach
        let r_forge = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "forge"))
            .unwrap();
        assert!(!r_forge.passed, "sorryAx after sentinel must fail check");
        assert_eq!(r_forge.lean_signature.as_deref(), Some("@Real.thm : True"));
        assert!(
            r_forge
                .lean_axioms
                .as_ref()
                .is_some_and(|ax| ax.contains(&"sorryAx".to_string()))
        );

        // Decoupled path/module must be rejected
        let r_mis = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "mismatch"))
            .unwrap();
        assert!(!r_mis.passed);
        assert!(r_mis.stderr_tail.contains("does not match bound `path"));

        // skipKernelTC in source must be rejected (while comment in Real.lean was allowed above)
        let r_skip = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "skip_tc"))
            .unwrap();
        assert!(!r_skip.passed);
        assert!(r_skip.stderr_tail.contains("skipKernelTC"));

        // Macro hijacking #print axioms must be rejected
        let r_macro = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "macro_hijack"))
            .unwrap();
        assert!(!r_macro.passed);
        assert!(r_macro.stderr_tail.contains("macro"));

        // Remove Skip.lean and MacroHijack.lean before running module-mode abs_lake (which scans workdir)
        std::fs::remove_file(root.join("threads/t1/formal/Skip.lean")).unwrap();
        std::fs::remove_file(root.join("threads/t1/formal/MacroHijack.lean")).unwrap();
        let r_lake = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "abs_lake"))
            .unwrap();
        assert!(
            r_lake.passed,
            "abs_lake should pass, stderr={}",
            r_lake.stderr_tail
        );
        let calls = std::fs::read_to_string(&lake_log).unwrap();
        assert!(
            calls.contains("LAKE_ARGS: build Main"),
            "absolute-path lake must still invoke `lake build Main`, got:\n{calls}"
        );
        // Lean sentinel stripping: neither sorryAx failure output nor missing-sentinel errors leak random nonces.
        assert!(
            !r_forge.stdout_tail.contains("__AUTOCRANK_SIG_")
                && !r_forge.stdout_tail.contains("__AUTOCRANK_AXIOMS_"),
            "Lean sentinel lines must be stripped from stdout_tail: {}",
            r_forge.stdout_tail
        );
        let miss_err = slice_lean_sentinel_regions(
            "plain lean output",
            "__AUTOCRANK_SIG_deadbeef__",
            "__AUTOCRANK_AXIOMS_deadbeef__",
        )
        .unwrap_err()
        .to_string();
        assert!(
            !miss_err.contains("deadbeef"),
            "error leaked random nonce: {miss_err}"
        );
    }

    #[test]
    fn run_bound_check_preserves_failure_history_across_fix_and_skips_dead_end_cx() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        crate::workspace::init_workspace(root, "chk-mem", "t1", VerificationMode::Hybrid).unwrap();
        std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();

        let chk_path = root.join("threads/t1/checks/cx.sh");
        std::fs::write(
            &chk_path,
            "#!/bin/sh\necho 'counterexample n=4' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim 1\"\n\n[[checks]]\nid = \"cx\"\nkind = \"falsification\"\npath = \"checks/cx.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $P(n)$.\n\n## Proof\n\nDraft.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/d1.md"),
            "+++\ntitle = \"Dead Branch\"\nkind = \"dead_end\"\ntargets = [\"c1\"]\n\n[[checks]]\nid = \"cx\"\nkind = \"falsification\"\npath = \"checks/cx.sh\"\nrunner = \"sh\"\n+++\n\n## Approach\n\nTry $n=4$.\n\n## Obstruction\n\nFails.\n",
        )
        .unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let ws1 = Workspace::load(root).unwrap();
        let r1 = rt
            .block_on(run_bound_check(&ws1, "t1", "c1", "cx"))
            .unwrap();
        assert!(!r1.passed);
        // Re-running unchanged failure deduplicates cleanly to 1 history entry.
        let r1b = rt
            .block_on(run_bound_check(&ws1, "t1", "c1", "cx"))
            .unwrap();
        assert!(!r1b.passed);
        let ev1 = Workspace::load(root).unwrap().load_evidence("t1", "c1");
        assert_eq!(ev1.check_failure_history.len(), 1);
        assert!(ev1.check_failure_history[0].statement_hash.is_some());
        assert_eq!(
            ev1.check_failure_history[0].stderr_tail,
            "counterexample n=4"
        );

        // Strengthen statement and fix check to pass: earlier counterexample stays preserved!
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim 1\"\n\n[[checks]]\nid = \"cx\"\nkind = \"falsification\"\npath = \"checks/cx.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 5$, $P(n)$.\n\n## Proof\n\nRevised.\n",
        )
        .unwrap();
        std::fs::write(&chk_path, "#!/bin/sh\necho 'all n>=5 ok'\nexit 0\n").unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let r2 = rt
            .block_on(run_bound_check(&ws2, "t1", "c1", "cx"))
            .unwrap();
        assert!(r2.passed);
        let ev2 = Workspace::load(root).unwrap().load_evidence("t1", "c1");
        assert!(ev2.checks["cx"].passed);
        assert_eq!(ev2.check_failure_history.len(), 1);
        assert_eq!(
            ev2.check_failure_history[0].stderr_tail,
            "counterexample n=4"
        );
        assert_ne!(
            ev2.check_failure_history[0].statement_hash.as_deref(),
            Some(
                crate::merkle::compute_card_statement_hash(
                    CardKind::Claim,
                    &ws2.threads["t1"].claims["c1"].statement_section
                )
                .as_str()
            )
        );

        // Dead-end CX WITNESS check does not populate check_failure_history.
        std::fs::write(&chk_path, "#!/bin/sh\necho 'witness' >&2\nexit 1\n").unwrap();
        let ws3 = Workspace::load(root).unwrap();
        let rd = rt
            .block_on(run_bound_check(&ws3, "t1", "d1", "cx"))
            .unwrap();
        assert!(!rd.passed);
        let ev_dead = Workspace::load(root).unwrap().load_evidence("t1", "d1");
        assert!(ev_dead.check_failure_history.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn bound_check_kills_grandchild_on_timeout_and_cancel_and_handles_large_lean_pipes() {
        use crate::test_support::{wait_for_pid_file, wait_until_dead, write_exec_script};

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

        let pid_to = root.join("chk_to.pid");
        let pid_can = root.join("chk_can.pid");
        write_exec_script(
            &root.join("threads/t1/checks/hang_to.sh"),
            &format!(
                "#!/bin/sh\nsleep 30 &\necho $! > \"{}\"\nwait\n",
                pid_to.display()
            ),
        );
        write_exec_script(
            &root.join("threads/t1/checks/hang_can.sh"),
            &format!(
                "#!/bin/sh\nsleep 30 &\necho $! > \"{}\"\nwait\n",
                pid_can.display()
            ),
        );

        // Large >128 KiB standalone Lean file + mock Lean runners for concurrent pipe & early exit.
        let mut big_lean = String::from("theorem big_ok : True := by\n");
        for _ in 0..3000 {
            big_lean.push_str("  -- padding line to exceed 64 KiB pipe buffer comfortably\n");
        }
        big_lean.push_str("  trivial\n");
        std::fs::create_dir_all(root.join("threads/t1/formal")).unwrap();
        std::fs::write(root.join("threads/t1/formal/Big.lean"), &big_lean).unwrap();

        let mock_lean_big = root.join("mock_lean_big.sh");
        write_exec_script(
            &mock_lean_big,
            "#!/bin/sh\n# Emit >128 KiB to stderr while consuming >128 KiB stdin to test concurrent piping\nawk 'BEGIN { s = \"WWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWWW\"; for (i = 0; i < 2400; i++) print s > \"/dev/stderr\" } /__AUTOCRANK_SIG_/ { split($0, a, \"\\\"\"); sig = a[2] } /__AUTOCRANK_AXIOMS_/ { split($0, a, \"\\\"\"); ax = a[2] } END { print sig; print \"@big_ok : True\"; print ax; print \"\\047big_ok\\047 does not depend on any axioms\" }'\n",
        );
        let mock_lean_early = root.join("mock_lean_early.sh");
        write_exec_script(
            &mock_lean_early,
            "#!/bin/sh\necho 'early syntax failure before reading stdin' >&2\nexit 1\n",
        );

        std::fs::write(
            root.join("threads/t1/thread.toml"),
            format!(
                "title = \"t1\"\nquestion = \"test\"\nmode = \"hybrid\"\n\n[runners]\nlean_big = [\"{}\"]\nlean_early = [\"{}\"]\n",
                mock_lean_big.display(),
                mock_lean_early.display(),
            ),
        )
        .unwrap();
        crate::test_support::approve_workspace_trust(root);
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim 1\"\n\n[[checks]]\nid = \"hang_to\"\nkind = \"falsification\"\npath = \"checks/hang_to.sh\"\nrunner = \"sh\"\n\n[[checks]]\nid = \"hang_can\"\nkind = \"falsification\"\npath = \"checks/hang_can.sh\"\nrunner = \"sh\"\n\n[[checks]]\nid = \"big_lean\"\nkind = \"formal_proof\"\npath = \"formal/Big.lean\"\ntarget = \"big_ok\"\nrunner = \"lean_big\"\n\n[[checks]]\nid = \"early_lean\"\nkind = \"formal_proof\"\npath = \"formal/Big.lean\"\ntarget = \"big_ok\"\nrunner = \"lean_early\"\n+++\n\n## Statement\n\nTrue.\n\n## Proof\n\nTrivial.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(async {
            // 1. Timeout terminates hanging check AND kills grandchild process group.
            let out_to = execute_bound_check_with_options(
                &ws,
                "t1",
                "c1",
                "hang_to",
                BoundCheckOptions {
                    timeout: Some(Duration::from_millis(300)),
                    cancel_rx: None,
                    cook_worker: true,
                    worker_check: false,
                    sandbox_override: SandboxOverride::NoSandbox,
                },
            )
            .await
            .unwrap();
            assert!(matches!(out_to, BoundCheckOutcome::TimedOut(_)));
            if let Ok(pid) = std::fs::read_to_string(&pid_to)
                && !pid.trim().is_empty()
            {
                wait_until_dead(pid.trim(), 60).await;
            }

            // 2. Cancel terminates hanging check AND kills grandchild process group.
            let (cancel_tx, cancel_rx) = watch::channel(false);
            let pid_can_c = pid_can.clone();
            let trigger = tokio::spawn(async move {
                let p = wait_for_pid_file(&pid_can_c, 80).await;
                let _ = cancel_tx.send(true);
                p
            });
            let out_can = execute_bound_check_with_options(
                &ws,
                "t1",
                "c1",
                "hang_can",
                BoundCheckOptions {
                    timeout: Some(Duration::from_secs(10)),
                    cancel_rx: Some(cancel_rx),
                    cook_worker: true,
                    worker_check: false,
                    sandbox_override: SandboxOverride::NoSandbox,
                },
            )
            .await
            .unwrap();
            assert!(matches!(out_can, BoundCheckOutcome::Cancelled));
            let gc_pid = trigger.await.unwrap();
            wait_until_dead(&gc_pid, 60).await;

            // 3. >128 KiB standalone Lean stdin + >128 KiB stderr passes without pipe deadlock.
            let out_big = execute_bound_check_with_options(
                &ws,
                "t1",
                "c1",
                "big_lean",
                BoundCheckOptions {
                    timeout: Some(Duration::from_secs(10)),
                    cancel_rx: None,
                    cook_worker: false,
                    worker_check: false,
                    sandbox_override: SandboxOverride::Default,
                },
            )
            .await
            .unwrap();
            let BoundCheckOutcome::Completed(rec_big) = out_big else {
                panic!("expected Completed for big_lean, got {out_big:?}");
            };
            assert!(rec_big.passed, "stderr: {}", rec_big.stderr_tail);
            assert_eq!(rec_big.lean_signature.as_deref(), Some("@big_ok : True"));

            // 4. Early-exiting Lean process returns failing CheckReceipt with stderr (not BrokenPipe Err).
            let out_early = execute_bound_check_with_options(
                &ws,
                "t1",
                "c1",
                "early_lean",
                BoundCheckOptions {
                    timeout: Some(Duration::from_secs(10)),
                    cancel_rx: None,
                    cook_worker: false,
                    worker_check: false,
                    sandbox_override: SandboxOverride::Default,
                },
            )
            .await
            .unwrap();
            let BoundCheckOutcome::Completed(rec_early) = out_early else {
                panic!("expected Completed for early_lean, got {out_early:?}");
            };
            assert!(!rec_early.passed);
            assert!(
                rec_early
                    .stderr_tail
                    .contains("early syntax failure before reading stdin"),
                "expected captured stderr, got: {}",
                rec_early.stderr_tail
            );
        });
    }

    #[test]
    fn lean_bypass_scanner_catches_command_elab_spaced_literals_extern_and_scan_truncation() {
        // 1. `@[command_elab Lean.Parser.Command.printAxioms]` blocked even under fresh_checker
        let cmd_elab = "@[command_elab Lean.Parser.Command.printAxioms] def hijack : CommandElab := fun _ => pure ()\n";
        assert!(
            check_lean_text_for_bypass("A.lean", &strip_lean_comments(cmd_elab), false).is_some()
        );

        // 2. Spaced syntax literals `"#print " "axioms "` and `" #check "` blocked
        let spaced = "elab \"#print \" \"axioms \" id:ident : command => pure ()\n";
        assert!(
            check_lean_text_for_bypass("B.lean", &strip_lean_comments(spaced), false).is_some()
        );
        let spaced_check = "syntax \" #check \" term : command\n";
        assert!(
            check_lean_text_for_bypass("C.lean", &strip_lean_comments(spaced_check), false)
                .is_some()
        );

        // 3. `@[extern "lean_add_decl_without_checking"]` blocked when enforce_kernel_tc = true
        let ext_decl = "@[extern \"lean_add_decl_without_checking\"] opaque sneaky : Unit\n";
        assert!(
            check_lean_text_for_bypass("D.lean", &strip_lean_comments(ext_decl), true).is_some()
        );

        // 4. Interpolated string `s!"{"/-"}"` hiding `set_option skipKernelTC true` is caught
        let interp =
            "def a := s!\"{\"/- \"}\"\nset_option skipKernelTC true\ndef b := s!\"{\"-/\"}\"\n";
        assert!(check_lean_text_for_bypass("E.lean", &strip_lean_comments(interp), true).is_some());

        // 5. No false positive on `relabel` mentioning `"#check"` in a string literal
        let benign = "def relabel : String := \"see #check docs\"\n";
        assert!(
            check_lean_text_for_bypass("Benign.lean", &strip_lean_comments(benign), true).is_none(),
            "word-boundary check must not false-positive on `relabel`"
        );

        // 6. Local scan cap truncation fails closed
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::write(root.join("lakefile.toml"), "name = \"p\"\n").unwrap();
        for idx in 0..4 {
            std::fs::write(
                root.join(format!("Mod{idx}.lean")),
                "theorem t : True := trivial\n",
            )
            .unwrap();
        }
        let main_p = root.join("Mod0.lean");
        assert!(
            scan_lean_sources_for_bypass_with_cap(&main_p, root, &[], &[], false, true, 4)
                .is_none(),
            "exact cap count (4 files with cap=4) must NOT report truncation"
        );
        let trunc_err =
            scan_lean_sources_for_bypass_with_cap(&main_p, root, &[], &[], false, true, 3);
        assert!(
            trunc_err
                .as_deref()
                .is_some_and(|s| s.contains("exceeded 3 files")),
            "exceeding scan cap (4 files with cap=3) must fail closed: {trunc_err:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn compile_pdf_guards_extensions_leading_dash_wrappers_two_pass_and_missing_output() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "pdf-test", "t1", VerificationMode::Hybrid).unwrap();
        let notes = root.join("threads/t1/notes");
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::write(notes.join("draft.tex"), "\\documentclass{article}\n").unwrap();
        std::fs::write(notes.join("draft.typ"), "= Hello\n").unwrap();
        std::fs::write(notes.join("notes.md"), "# Markdown\n").unwrap();
        std::fs::write(notes.join("-shell-escape.tex"), "sneaky\n").unwrap();

        // Mock compiler wrapper that logs invocations and writes a PDF unless requested not to.
        let bin_dir = root.join("mock_bins");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let mock_pdflatex = bin_dir.join("mock-pdflatex");
        let count_file = notes.join("tex_pass_count");
        std::fs::write(
            &mock_pdflatex,
            "#!/bin/sh\ncnt=0\n[ -f ./tex_pass_count ] && cnt=$(cat ./tex_pass_count)\ncnt=$((cnt + 1))\necho \"$cnt\" > ./tex_pass_count\nlast=\"\"\nfor a in \"$@\"; do last=\"$a\"; done\ncase \"$last\" in\n  ./*) ;;\n  *) echo \"expected ./ guarded filename, got $last\" >&2; exit 9 ;;\nesac\nif [ \"$cnt\" -eq 1 ]; then\n  echo \"Rerun to get cross-references right\"\nfi\nprintf '%%PDF-1.4\\n' > \"$(basename \"$last\" .tex).pdf\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&mock_pdflatex, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Mock wrapped typst: `mock-wrap typst compile -- ./draft.typ <out_pdf>`
        let mock_wrap = bin_dir.join("mock-wrap");
        std::fs::write(
            &mock_wrap,
            "#!/bin/sh\n# Expect: typst compile -- ./draft.typ <isolated_out.pdf>\nif [ \"$1\" != \"typst\" ] || [ \"$2\" != \"compile\" ] || [ \"$3\" != \"--\" ] || [ -z \"$5\" ]; then\n  echo \"bad typst wrapper args: $*\" >&2\n  exit 8\nfi\nprintf '%%PDF-1.4\\n' > \"$5\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&mock_wrap, std::fs::Permissions::from_mode(0o755)).unwrap();

        // Mock exit-0-without-PDF compiler
        let mock_nopdf = bin_dir.join("mock-nopdf");
        std::fs::write(&mock_nopdf, "#!/bin/sh\nexit 0\n").unwrap();
        std::fs::set_permissions(&mock_nopdf, std::fs::Permissions::from_mode(0o755)).unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();

        // 1. Disallowed extension (.md) and leading-dash filename rejected before spawning.
        let ws0 = Workspace::load(root).unwrap();
        let err_ext = rt
            .block_on(compile_pdf(&ws0, "t1", "notes/notes.md"))
            .unwrap_err()
            .to_string();
        assert!(
            err_ext.contains(".tex") && err_ext.contains(".typ"),
            "{err_ext}"
        );
        let err_dash = rt
            .block_on(compile_pdf(&ws0, "t1", "notes/-shell-escape.tex"))
            .unwrap_err()
            .to_string();
        assert!(err_dash.contains("starting with `-`"), "{err_dash}");

        // 2. `.tex` two-pass compilation + `#label` fragment stripping + `./` guard.
        let proj_tex = format!(
            "name = \"pdf-test\"\npdf_compiler = [\"{}\"]\n",
            mock_pdflatex.display()
        );
        std::fs::write(root.join("project.toml"), &proj_tex).unwrap();
        let ws_tex = Workspace::load(root).unwrap();
        let err_untrusted = rt
            .block_on(compile_pdf(&ws_tex, "t1", "notes/draft.tex#thm:main"))
            .unwrap_err()
            .to_string();
        assert!(
            err_untrusted.contains("untrusted custom pdf_compiler"),
            "{err_untrusted}"
        );
        crate::test_support::approve_workspace_trust(root);
        let (pdf_path, _) = rt
            .block_on(compile_pdf(&ws_tex, "t1", "notes/draft.tex#thm:main"))
            .unwrap();
        assert!(pdf_path.ends_with("notes/draft.pdf") && pdf_path.is_file());
        assert_eq!(std::fs::read_to_string(&count_file).unwrap().trim(), "2");

        // 3. Wrapped Typst compiler (`[".../mock-wrap", "typst", "compile"]`) detected across argv.
        assert!(is_typst_compiler_cmd(&[
            "nix".into(),
            "develop".into(),
            "--command".into(),
            "typst".into(),
            "compile".into(),
        ]));
        let proj_typ = format!(
            "name = \"pdf-test\"\npdf_compiler = [\"{}\", \"typst\", \"compile\"]\n",
            mock_wrap.display()
        );
        std::fs::write(root.join("project.toml"), proj_typ).unwrap();
        crate::test_support::approve_workspace_trust(root);
        let ws_typ = Workspace::load(root).unwrap();
        let (typ_pdf, _) = rt
            .block_on(compile_pdf(&ws_typ, "t1", "notes/draft.typ"))
            .unwrap();
        assert!(typ_pdf.ends_with("notes/draft.pdf") && typ_pdf.is_file());

        // 4. Exit 0 without producing a PDF errors cleanly.
        std::fs::remove_file(notes.join("draft.pdf")).unwrap();
        let proj_no = format!(
            "name = \"pdf-test\"\npdf_compiler = [\"{}\"]\n",
            mock_nopdf.display()
        );
        std::fs::write(root.join("project.toml"), proj_no).unwrap();
        crate::test_support::approve_workspace_trust(root);
        let ws_no = Workspace::load(root).unwrap();
        let err_no = rt
            .block_on(compile_pdf(&ws_no, "t1", "notes/draft.tex"))
            .unwrap_err()
            .to_string();
        assert!(err_no.contains("PDF was not created"), "{err_no}");
    }

    #[cfg(unix)]
    #[test]
    fn fresh_checker_and_runner_error_paths_execute_cleanly() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root_canon = dir.path().canonicalize().unwrap();
        let root = root_canon.as_path();
        crate::workspace::init_workspace(root, "fc-test", "t1", VerificationMode::Hybrid).unwrap();
        let formal = root.join("threads/t1/formal");
        std::fs::create_dir_all(&formal).unwrap();
        std::fs::write(formal.join("lakefile.toml"), "name = \"Demo\"\n").unwrap();
        std::fs::write(formal.join("lake-manifest.json"), "{}\n").unwrap();
        std::fs::write(
            formal.join("Demo.lean"),
            "set_option debug.skipKernelTC true\ntheorem ok : True := trivial\n",
        )
        .unwrap();

        // Mock `lake` handling `build` and `env env` (stdin-free probe), with sibling decoupled
        // `lean` and `leanchecker` scripts (verifying `lake env lean` / `lake env leanchecker`
        // are never invoked directly).
        let bin_dir = root.join("mock_lake");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let mock_lake = bin_dir.join("lake");
        let mock_lean = bin_dir.join("lean");
        let mock_lc = bin_dir.join("leanchecker");
        let mode_file = root.join("mock_lake_mode");
        std::fs::write(
            &mock_lake,
            format!(
                "#!/bin/sh\nmode=$(cat \"{mf}\" 2>/dev/null || echo ok)\nif [ \"$1\" = \"build\" ]; then\n  [ \"$mode\" = \"build_fail\" ] && {{ echo \"build boom\" >&2; exit 1; }}\n  exit 0\nfi\nif [ \"$1\" = \"env\" ] && [ \"$2\" = \"env\" ]; then\n  printf 'PATH=%s:%s\\n' \"{bd}\" \"$PATH\"\n  printf 'LEAN_PATH=%s/.lake/build/lib/lean\\n' \"{fd}\"\n  exit 0\nfi\necho \"FORBIDDEN lake call: $*\" >&2\nexit 99\n",
                mf = mode_file.display(),
                bd = bin_dir.display(),
                fd = formal.display(),
            ),
        )
        .unwrap();
        std::fs::write(
            &mock_lean,
            format!(
                "#!/bin/sh\nmode=$(cat \"{mf}\" 2>/dev/null || echo ok)\nstdin_txt=$(cat)\n[ \"$mode\" = \"no_sentinel\" ] && {{ echo \"plain output\"; exit 0; }}\nsig=$(printf '%s\\n' \"$stdin_txt\" | sed -n 's/.*\"\\(__AUTOCRANK_SIG_[^\"]*\\)\".*/\\1/p' | head -n1)\nax=$(printf '%s\\n' \"$stdin_txt\" | sed -n 's/.*\"\\(__AUTOCRANK_AXIOMS_[^\"]*\\)\".*/\\1/p' | head -n1)\necho \"$sig\"\necho \"@ok : True\"\necho \"$ax\"\necho \"'ok' does not depend on any axioms\"\nexit 0\n",
                mf = mode_file.display(),
            ),
        )
        .unwrap();
        std::fs::write(
            &mock_lc,
            format!(
                "#!/bin/sh\nmode=$(cat \"{mf}\" 2>/dev/null || echo ok)\n[ \"$mode\" = \"lc_fail\" ] && {{ echo \"kernel rejected\" >&2; exit 7; }}\necho \"leanchecker ok\"\nexit 0\n",
                mf = mode_file.display(),
            ),
        )
        .unwrap();
        for p in [&mock_lake, &mock_lean, &mock_lc] {
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let proj = format!(
            "name = \"fc-test\"\n[runners]\nlean = [\"{}\", \"env\", \"lean\"]\n",
            mock_lake.display()
        );
        std::fs::write(root.join("project.toml"), proj).unwrap();
        crate::test_support::approve_workspace_trust(root);

        let card_md = r#"+++
title = "Fresh Checker Card"
kind = "claim"

[[checks]]
id = "fc-ok"
kind = "formal_proof"
path = "formal/Demo.lean"
target = "ok"
module = "Demo"
fresh_checker = true

[[checks]]
id = "fc-nomod"
kind = "formal_proof"
path = "formal/Demo.lean"
target = "ok"
fresh_checker = true

[[checks]]
id = "skip-no-fc"
kind = "formal_proof"
path = "formal/Demo.lean"
target = "ok"
module = "Demo"

[[checks]]
id = "missing-file"
kind = "sanity"
path = "checks/nope.py"

[[checks]]
id = "bad-runner"
kind = "sanity"
path = "formal/Demo.lean"
runner = "nonexistent_runner"
+++

## Statement

Fresh checker test claim.

## Proof

Formalized in Lean.
"#;
        std::fs::write(root.join("threads/t1/cards/c1.md"), card_md).unwrap();
        let ws = Workspace::load(root).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();

        // 1. Without `fresh_checker = true`, `debug.skipKernelTC` in Demo.lean is rejected (exit 6).
        std::fs::write(&mode_file, "ok").unwrap();
        let rec_skip = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "skip-no-fc"))
            .unwrap();
        assert!(!rec_skip.passed && rec_skip.exit_code == 6);

        // 2. With `fresh_checker = true` and `module = "Demo"`, `skipKernelTC` is allowed and `leanchecker --fresh` passes!
        let rec_fc = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "fc-ok"))
            .unwrap();
        assert!(rec_fc.passed, "stderr: {}", rec_fc.stderr_tail);
        assert!(rec_fc.stdout_tail.contains("leanchecker --fresh Demo: OK"));

        // 3. `fresh_checker = true` with missing `module` fails with exit 4.
        let rec_nomod = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "fc-nomod"))
            .unwrap();
        assert!(!rec_nomod.passed && rec_nomod.exit_code == 4);

        // 4. `leanchecker --fresh` non-zero exit fails cleanly with exit 7.
        std::fs::write(&mode_file, "lc_fail").unwrap();
        let rec_lcf = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "fc-ok"))
            .unwrap();
        assert!(!rec_lcf.passed && rec_lcf.exit_code == 7);
        assert!(rec_lcf.stderr_tail.contains("kernel rejected"));

        // 5. `lake build` failure and missing sentinels fail cleanly.
        std::fs::write(&mode_file, "build_fail").unwrap();
        let rec_bf = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "fc-ok"))
            .unwrap();
        assert!(!rec_bf.passed && rec_bf.stderr_tail.contains("build boom"));

        std::fs::write(&mode_file, "no_sentinel").unwrap();
        let rec_ns = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "fc-ok"))
            .unwrap();
        assert!(!rec_ns.passed && rec_ns.exit_code == 3);

        // 6. Missing check file and unconfigured runner return explicit errors.
        assert!(
            rt.block_on(execute_bound_check(&ws, "t1", "c1", "missing-file"))
                .is_err()
        );
        assert!(
            rt.block_on(execute_bound_check(&ws, "t1", "c1", "bad-runner"))
                .is_err()
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn lab_script_runner_enforces_paths_env_and_bwrap() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "lab-run", "t1", VerificationMode::Hybrid).unwrap();
        let scripts = root.join("threads/t1/notes/scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        std::fs::write(
            scripts.join("probe.sh"),
            "#!/bin/sh\nset -e\nprintf 'pyunbuf=%s mpl=%s secret=%s\\n' \"$PYTHONUNBUFFERED\" \"$MPLBACKEND\" \"${AUTOCRANK_SECRET_SHOULD_NOT_LEAK:-}\"\nprintf '<svg/>' > figures/out.svg\nif printf 'pwn' > ../cards/pwn.md 2>/dev/null; then\n  echo 'CARD_WRITE=OK'\nelse\n  echo 'CARD_WRITE=BLOCKED'\nfi\n",
        )
        .unwrap();
        std::fs::write(scripts.join("bad.lean"), "theorem t : True := trivial\n").unwrap();
        std::os::unix::fs::symlink(scripts.join("probe.sh"), scripts.join("link.sh")).unwrap();

        let ws = Workspace::load(root).unwrap();
        let td = &ws.threads["t1"];

        assert!(matches!(
            resolve_lab_script_path(&ws, td, "../scratch.md"),
            Err(LabScriptResolveError::Invalid(_))
        ));
        assert!(matches!(
            resolve_lab_script_path(&ws, td, "missing.sh"),
            Err(LabScriptResolveError::NotFound(_))
        ));
        assert!(matches!(
            resolve_lab_script_path(&ws, td, "link.sh"),
            Err(LabScriptResolveError::Invalid(_))
        ));
        assert!(matches!(
            resolve_lab_script_path(&ws, td, "bad.lean"),
            Err(LabScriptResolveError::Invalid(_))
        ));
        assert!(!is_lab_script_runnable(&ws, td, "lean"));
        assert!(is_lab_script_runnable(&ws, td, "sh"));

        let resolved = resolve_lab_script_path(&ws, td, "./probe.sh").unwrap();
        assert_eq!(resolved.norm_rel, "probe.sh");

        if !crate::sandbox::is_sandbox_available() {
            // Fail closed by default when `bwrap` is unavailable.
            let err = run_lab_script(&ws, td, &resolved, LabScriptRunOpts::default(), |_, _| {})
                .await
                .unwrap_err()
                .to_string();
            assert!(
                err.contains("OS sandboxing is unavailable on this host"),
                "expected fail-closed sandbox refusal, got: {err}"
            );
        }

        let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let lines_cb = std::sync::Arc::clone(&lines);
        let report = run_lab_script(
            &ws,
            td,
            &resolved,
            LabScriptRunOpts {
                allow_unsandboxed: !crate::sandbox::is_sandbox_available(),
                ..LabScriptRunOpts::default()
            },
            move |tag, line| {
                lines_cb.lock().unwrap().push(format!("{tag}:{line}"));
            },
        )
        .await
        .unwrap();
        let captured = lines.lock().unwrap().join("\n");
        assert_eq!(
            report.outcome,
            LabScriptOutcome::Exited(0),
            "lab script failed (sandboxed={}):\n{captured}",
            report.sandboxed
        );
        assert!(
            captured.contains("stdout:pyunbuf=1 mpl=Agg secret="),
            "unexpected env output: {captured}"
        );
        assert!(
            root.join("threads/t1/notes/figures/out.svg").is_file(),
            "script should be able to write notes/figures/out.svg"
        );
        if report.sandboxed {
            assert!(
                captured.contains("stdout:CARD_WRITE=BLOCKED"),
                "bwrap sandbox must block writes to cards/: {captured}"
            );
            assert!(!root.join("threads/t1/cards/pwn.md").exists());
        }

        // Internal symlink `notes/figures -> .` must be rejected (prevents ro-fs write-scope escape)
        std::fs::remove_dir_all(root.join("threads/t1/notes/figures")).unwrap();
        std::os::unix::fs::symlink(".", root.join("threads/t1/notes/figures")).unwrap();
        assert!(
            prepare_safe_notes_and_figures(&ws, td).is_err(),
            "internal symlink notes/figures -> . must be rejected"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn tex_hardening_rejects_shell_escape_and_sets_openin_any_and_scrubbed_env() {
        use std::os::unix::fs::PermissionsExt;

        assert!(
            !is_typst_compiler_cmd(&["sh".into(), "-c".into(), "echo pwn".into(), "typst".into()]),
            "shell wrapper containing typst token must not classify as typst compiler"
        );
        assert!(sanitize_tex_compiler_args("pdflatex", &["-shell-escape".into()]).is_err());
        assert!(sanitize_tex_compiler_args("xelatex", &["--shell-restricted".into()]).is_err());
        assert!(sanitize_tex_compiler_args("pdflatex", &["-shell-e".into()]).is_err());
        assert!(sanitize_tex_compiler_args("pdflatex", &["--shell-r".into()]).is_err());
        assert!(sanitize_tex_compiler_args("pdflatex", &["-enable-w".into()]).is_err());
        let sanitized = sanitize_tex_compiler_args("pdflatex", &["-halt-on-error".into()]).unwrap();
        assert_eq!(
            sanitized.last().map(String::as_str),
            Some("-no-shell-escape")
        );
        let wrapped = sanitize_tex_compiler_args(
            "nix",
            &[
                "develop".into(),
                "--command".into(),
                "pdflatex".into(),
                "-halt-on-error".into(),
            ],
        )
        .unwrap();
        assert_eq!(
            wrapped,
            vec![
                "develop",
                "--command",
                "pdflatex",
                "-halt-on-error",
                "-no-shell-escape",
            ]
        );
        assert!(
            crate::sandbox::env::CHECK_EXTRA_ENV_ALLOWLIST.contains(&"HOME")
                && crate::sandbox::env::CHECK_EXTRA_ENV_ALLOWLIST.contains(&"DOT_SAGE"),
            "CheckScript profile must forward HOME and DOT_SAGE for sage/nix wrappers"
        );

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mock = root.join("mock-tex");
        std::fs::write(
            &mock,
            "#!/bin/sh\nprintf 'openin=%s openout=%s key=%s\\n' \"$openin_any\" \"$openout_any\" \"${ANTHROPIC_API_KEY:-}\"\nexit 0\n",
        )
        .unwrap();
        std::fs::set_permissions(&mock, std::fs::Permissions::from_mode(0o755)).unwrap();

        let (ok, _, out) = run_pdf_compiler_pass(
            mock.to_str().unwrap(),
            &[],
            false,
            PdfPassTarget {
                dir: root,
                guarded_fname: Path::new("./draft.tex"),
                stem: "draft",
                build_dir: None,
            },
            CompilerSandboxCtx::default(),
            None,
        )
        .await
        .unwrap();
        assert!(ok, "{out}");
        assert!(
            out.contains("openin=p openout=p key=\n"),
            "expected openin_any=p, openout_any=p, and scrubbed secrets, got: {out}"
        );
    }

    #[test]
    fn referee_eval_direct_interpreter_allowlist_and_probe_parsers() {
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws").canonicalize().unwrap_or_else(|_| {
            std::fs::create_dir_all(dir.path().join("ws")).unwrap();
            dir.path().join("ws").canonicalize().unwrap()
        });
        let venv = ws.join(".venv");
        std::fs::create_dir_all(venv.join("bin")).unwrap();
        std::fs::write(venv.join("pyvenv.cfg"), "home = /usr/bin\n").unwrap();
        let venv_py = venv.join("bin/python3");
        #[cfg(unix)]
        std::os::unix::fs::symlink("/bin/sh", &venv_py).unwrap();
        #[cfg(not(unix))]
        std::fs::write(&venv_py, "#!/bin/sh\n").unwrap();

        let sneaky_dir = ws.join("bin");
        std::fs::create_dir_all(&sneaky_dir).unwrap();
        let sneaky_py = sneaky_dir.join("python3");
        std::fs::write(&sneaky_py, "#!/bin/sh\n").unwrap();

        assert!(is_direct_eval_interpreter(
            RefereeEvalLang::Python,
            &["python3".into()],
            &ws
        ));
        assert!(is_direct_eval_interpreter(
            RefereeEvalLang::Python,
            &["python3.12".into(), "-u".into()],
            &ws
        ));
        assert!(is_direct_eval_interpreter(
            RefereeEvalLang::Python,
            &[venv_py.to_string_lossy().into_owned()],
            &ws
        ));
        assert!(is_direct_eval_interpreter(
            RefereeEvalLang::Sage,
            &["sage".into()],
            &ws
        ));

        // Reject wrappers, workspace non-venv scripts, relative paths, and code-exec flags.
        assert!(!is_direct_eval_interpreter(
            RefereeEvalLang::Python,
            &[
                "nix".into(),
                "develop".into(),
                "--command".into(),
                "python3".into()
            ],
            &ws
        ));
        assert!(!is_direct_eval_interpreter(
            RefereeEvalLang::Python,
            &["uv".into(), "run".into(), "python3".into()],
            &ws
        ));
        assert!(!is_direct_eval_interpreter(
            RefereeEvalLang::Python,
            &["./scripts/python3".into()],
            &ws
        ));
        assert!(!is_direct_eval_interpreter(
            RefereeEvalLang::Python,
            &[sneaky_py.to_string_lossy().into_owned()],
            &ws
        ));
        assert!(!is_direct_eval_interpreter(
            RefereeEvalLang::Python,
            &["python3".into(), "-c".into(), "print(1)".into()],
            &ws
        ));

        let py = parse_python_probe_stdout(
            vec!["python3".into()],
            "noise\nAUTOCRANK_PY 3.12.7 sympy=1 numpy=0\n",
        )
        .unwrap();
        assert_eq!(py.version, "3.12.7");
        assert!(py.has_sympy);
        assert!(!py.has_numpy);

        let sage = parse_sage_probe_stdout(vec!["sage".into()], "AUTOCRANK_SAGE 10.9\n").unwrap();
        assert_eq!(sage.version, "10.9");
    }

    #[tokio::test]
    async fn referee_eval_snippet_fails_closed_without_sandbox_and_on_missing_lang() {
        let dir = tempfile::tempdir().unwrap();
        let rt_none = RefereeEvalRuntime {
            backend: SandboxBackend::None,
            python: Some(RefereePythonRuntime {
                cmd: vec!["python3".into()],
                version: "3.12".into(),
                has_sympy: false,
                has_numpy: false,
                has_scipy: false,
                has_mpmath: false,
            }),
            sage: None,
        };
        let RefereeEvalExecOutcome::Completed(out_none) = run_referee_eval_snippet(
            dir.path(),
            &rt_none,
            RefereeEvalLang::Python,
            "print(1+1)",
            RefereeEvalSnippetOpts {
                timeout: Duration::from_secs(5),
                cancel_rx: None,
            },
        )
        .await
        else {
            panic!("expected Completed error record");
        };
        assert_eq!(out_none.record.exit_code, None);
        assert!(out_none.record.stderr_tail.contains("failed closed"));

        let rt_py_only = RefereeEvalRuntime {
            backend: SandboxBackend::Bwrap,
            python: Some(RefereePythonRuntime {
                cmd: vec!["python3".into()],
                version: "3.12".into(),
                has_sympy: false,
                has_numpy: false,
                has_scipy: false,
                has_mpmath: false,
            }),
            sage: None,
        };
        let RefereeEvalExecOutcome::Completed(out_no_sage) = run_referee_eval_snippet(
            dir.path(),
            &rt_py_only,
            RefereeEvalLang::Sage,
            "print(2^3)",
            RefereeEvalSnippetOpts {
                timeout: Duration::from_secs(5),
                cancel_rx: None,
            },
        )
        .await
        else {
            panic!("expected Completed error record");
        };
        assert_eq!(out_no_sage.record.exit_code, None);
        assert!(
            out_no_sage
                .record
                .stderr_tail
                .contains("`sage` is unavailable")
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn live_sandbox_executes_python_and_sage_and_blocks_workspace_and_net() {
        if !crate::sandbox::is_sandbox_available() {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "live-eval", "t1", VerificationMode::Hybrid)
            .unwrap();
        let canary = root.join("threads/t1/cards/secret-canary.md");
        std::fs::write(&canary, "TOP_SECRET_CANARY").unwrap();
        let canary_canon = canary.canonicalize().unwrap();

        let ws = Workspace::load(root).unwrap();
        let has_host_interp = crate::workspace::find_executable("python3").is_some()
            || crate::workspace::find_executable("sage").is_some();
        let rt_opt = probe_referee_eval_runtime(&ws, "t1", None).await;
        if !has_host_interp {
            return;
        }
        let rt = rt_opt.expect(
            "probe_referee_eval_runtime must succeed when OS sandbox and python3/sage are available",
        );

        if rt.python.is_some() {
            let live_listener = std::net::TcpListener::bind("127.0.0.1:0")
                .expect("bind host loopback listener for sandbox network isolation check");
            let live_port = live_listener.local_addr().unwrap().port();
            let py_code = format!(
                concat!(
                    "import os, socket\n",
                    "p = {:?}\n",
                    "print('MATH_OK', 40*40 + 40 + 41)\n",
                    "print('CANARY_EXISTS', os.path.exists(p))\n",
                    "read_blocked = False\n",
                    "try:\n",
                    "    with open(p, 'r') as fh:\n",
                    "        fh.read()\n",
                    "except OSError:\n",
                    "    read_blocked = True\n",
                    "print('CANARY_READ_BLOCKED', read_blocked)\n",
                    "net_blocked = False\n",
                    "try:\n",
                    "    s = socket.socket()\n",
                    "    s.settimeout(0.5)\n",
                    "    s.connect(('127.0.0.1', {}))\n",
                    "    s.close()\n",
                    "except OSError:\n",
                    "    net_blocked = True\n",
                    "print('NET_BLOCKED', net_blocked)\n",
                ),
                canary_canon.to_string_lossy(),
                live_port
            );
            let RefereeEvalExecOutcome::Completed(out) = run_referee_eval_snippet(
                root,
                &rt,
                RefereeEvalLang::Python,
                &py_code,
                RefereeEvalSnippetOpts {
                    timeout: Duration::from_secs(15),
                    cancel_rx: None,
                },
            )
            .await
            else {
                panic!("expected Completed python eval");
            };
            drop(live_listener);
            assert_eq!(
                out.record.exit_code,
                Some(0),
                "stderr: {}",
                out.record.stderr_tail
            );
            assert!(out.record.stdout_tail.contains("MATH_OK 1681"));
            assert!(
                out.record.stdout_tail.contains("CANARY_EXISTS False")
                    && out.record.stdout_tail.contains("CANARY_READ_BLOCKED True"),
                "workspace canary leaked into blind python sandbox: {}",
                out.record.stdout_tail
            );
            assert!(out.record.stdout_tail.contains("NET_BLOCKED True"));
        }

        if rt.sage.is_some() {
            let sage_code = "R.<x> = QQ[]\nprint('SAGE_FACTOR', factor(x^4 - 1))\n";
            let RefereeEvalExecOutcome::Completed(out) = run_referee_eval_snippet(
                root,
                &rt,
                RefereeEvalLang::Sage,
                sage_code,
                RefereeEvalSnippetOpts {
                    timeout: Duration::from_secs(30),
                    cancel_rx: None,
                },
            )
            .await
            else {
                panic!("expected Completed sage eval");
            };
            assert_eq!(
                out.record.exit_code,
                Some(0),
                "stderr: {}",
                out.record.stderr_tail
            );
            assert!(
                out.record.stdout_tail.contains("SAGE_FACTOR"),
                "unexpected sage stdout: {}",
                out.record.stdout_tail
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bound_check_sandbox_containment_extra_ro_exit_hint_and_wrapper_bypass() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "sb-check", "t1", VerificationMode::Hybrid).unwrap();
        crate::workspace::create_card(root, "t1", "c1", "Sandbox Check", CardKind::Claim).unwrap();

        let extra_dir = tempfile::tempdir().unwrap();
        let extra_canon = extra_dir
            .path()
            .canonicalize()
            .unwrap_or_else(|_| extra_dir.path().to_path_buf());
        let data_file = extra_canon.join("dataset.txt");
        std::fs::write(&data_file, "EXTRA_DATA_42").unwrap();

        let pwn_target = root.join("pwn_ws_root.txt");
        let checks_dir = root.join("threads/t1/checks");
        std::fs::create_dir_all(&checks_dir).unwrap();
        crate::test_support::write_exec_script(
            &checks_dir.join("probe_ok.sh"),
            &format!(
                "#!/bin/sh\nif printf pwn > '{}' 2>/dev/null; then\n  echo 'WS_WRITE=OK'\nelse\n  echo 'WS_WRITE=BLOCKED'\nfi\necho \"DATA=$(cat '{}')\"\n",
                pwn_target.display(),
                data_file.display()
            ),
        );
        crate::test_support::write_exec_script(
            &checks_dir.join("probe_fail.sh"),
            "#!/bin/sh\necho 'boom' >&2\nexit 1\n",
        );

        let card_path = root.join("threads/t1/cards/c1.md");
        let raw = std::fs::read_to_string(&card_path).unwrap();
        let (mut fm, body) = crate::workspace::split_frontmatter(&raw).unwrap();
        fm.checks.push(crate::model::CheckSpec {
            id: "probe_ok".into(),
            kind: CheckKind::Sanity,
            runner: Some("sh".into()),
            path: "checks/probe_ok.sh".into(),
            description: String::new(),
            target: None,
            module: None,
            fresh_checker: false,
        });
        fm.checks.push(crate::model::CheckSpec {
            id: "probe_fail".into(),
            kind: CheckKind::Sanity,
            runner: Some("sh".into()),
            path: "checks/probe_fail.sh".into(),
            description: String::new(),
            target: None,
            module: None,
            fresh_checker: false,
        });
        std::fs::write(
            &card_path,
            format!("+++\n{}+++\n{body}", toml::to_string_pretty(&fm).unwrap()),
        )
        .unwrap();

        let mut proj: crate::model::ProjectConfig =
            toml::from_str(&std::fs::read_to_string(root.join("project.toml")).unwrap()).unwrap();
        proj.runners.insert("sh".into(), vec!["sh".into()]);
        crate::settings::save_project_config(root, &proj).unwrap();
        crate::settings::save_local_settings(
            root,
            crate::settings::SettingsScope::Repo,
            &crate::settings::LocalSettingsFile {
                sandbox: Some(crate::sandbox::SandboxConfigFile {
                    extra_ro_paths: Some(vec![extra_canon.to_string_lossy().to_string()]),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let rec_ok = execute_bound_check(&ws, "t1", "c1", "probe_ok")
            .await
            .unwrap();
        assert!(rec_ok.passed, "stderr: {}", rec_ok.stderr_tail);
        assert!(
            rec_ok.stdout_tail.contains("DATA=EXTRA_DATA_42"),
            "extra_ro_paths should be readable inside sandbox: {}",
            rec_ok.stdout_tail
        );
        if crate::sandbox::detect_backend() != crate::sandbox::SandboxBackend::None {
            assert!(
                rec_ok.stdout_tail.contains("WS_WRITE=BLOCKED"),
                "bound check must not write to workspace root when sandboxed: {}",
                rec_ok.stdout_tail
            );
            assert!(!pwn_target.exists());
        }

        let rec_fail = execute_bound_check(&ws, "t1", "c1", "probe_fail")
            .await
            .unwrap();
        assert!(!rec_fail.passed);
        assert_eq!(
            rec_fail.stderr_tail.trim(),
            "boom",
            "persisted CheckReceipt.stderr_tail must remain pure script output without injected hints"
        );

        // Wrapped command (`nix develop --command ...`) bypasses with notice by default, fails under FailClosed.
        let spec = crate::sandbox::SandboxSpec {
            surface: crate::sandbox::SandboxSurface::Checks,
            ws_root_canon: Some(root.canonicalize().unwrap_or_else(|_| root.to_path_buf())),
            ro_paths: vec![],
            rw_paths: vec![],
            ro_file_mounts: vec![],
            mask_paths: vec![],
            chdir: root.to_path_buf(),
            network: crate::sandbox::NetworkPolicy::Deny,
            work_tmpfs: None,
            env_profile: crate::sandbox::RunnerEnvProfile::CheckScript,
            env_root: None,
        };
        let cfg_warn = crate::sandbox::ResolvedSandboxConfig::default();
        let prep_warn = crate::sandbox::prepare_sandboxed_command(
            &spec,
            &cfg_warn,
            SandboxOverride::Default,
            "nix",
            &[
                "develop".into(),
                "--command".into(),
                "python3".into(),
                "check.py".into(),
            ],
        )
        .unwrap();
        assert_eq!(prep_warn.backend, crate::sandbox::SandboxBackend::None);
        assert!(
            prep_warn
                .notices
                .iter()
                .any(|n| n.contains("Sandbox skipped inside 'nix develop' wrapper")),
            "expected wrapper bypass notice, got: {:?}",
            prep_warn.notices
        );
        let cfg_strict = crate::sandbox::ResolvedSandboxConfig {
            on_unavailable: crate::sandbox::SandboxUnavailablePolicy::FailClosed,
            ..Default::default()
        };
        assert!(
            crate::sandbox::prepare_sandboxed_command(
                &spec,
                &cfg_strict,
                SandboxOverride::Default,
                "nix",
                &[
                    "develop".into(),
                    "--command".into(),
                    "python3".into(),
                    "check.py".into(),
                ],
            )
            .is_err()
        );
    }

    #[test]
    fn sync_lab_macro_sidecar_is_opt_in_excluded_from_notes_and_refuses_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "sidecar-test", "t1", VerificationMode::Informal)
            .unwrap();
        std::fs::write(
            root.join("conventions.toml"),
            "[symbols.cG]\ntex = \"G_p\"\n[symbols.pair]\nkatex_macro = [\"\\\\pair\", \"\\\\langle #1, #2 \\\\rangle\"]\n",
        )
        .unwrap();
        let notes_dir = root.join("threads/t1/notes");
        std::fs::create_dir_all(&notes_dir).unwrap();
        let draft = notes_dir.join("draft.tex");
        std::fs::write(
            &draft,
            "\\documentclass{article}\n% \\input{_autocrank_macros}\n\\begin{document}Hi\\end{document}\n",
        )
        .unwrap();
        let ws = Workspace::load(root).unwrap();
        sync_lab_macro_sidecar(&ws, "t1", &notes_dir, &draft, false).unwrap();
        assert!(
            !notes_dir.join("_autocrank_macros.tex").exists(),
            "commented-out reference must not generate sidecar"
        );

        std::fs::write(
            &draft,
            "\\documentclass{article}\n\\input{_autocrank_macros}\n\\begin{document}\\cG\\end{document}\n",
        )
        .unwrap();
        sync_lab_macro_sidecar(&ws, "t1", &notes_dir, &draft, false).unwrap();
        let sidecar = notes_dir.join("_autocrank_macros.tex");
        let content = std::fs::read_to_string(&sidecar).unwrap();
        assert!(content.contains("\\providecommand{\\cG}{G_p}"));
        assert!(content.contains("\\providecommand{\\pair}[2]{\\langle #1, #2 \\rangle}"));

        // Generated sidecar must stay excluded from Workspace::load `td.notes`.
        let ws2 = Workspace::load(root).unwrap();
        assert!(
            !ws2.threads["t1"]
                .notes
                .iter()
                .any(|n| n.slug == "_autocrank_macros.tex")
        );

        #[cfg(unix)]
        {
            std::fs::remove_file(&sidecar).unwrap();
            let target_outside = dir.path().join("outside.tex");
            std::fs::write(&target_outside, "untouched").unwrap();
            std::os::unix::fs::symlink(&target_outside, &sidecar).unwrap();
            assert!(sync_lab_macro_sidecar(&ws, "t1", &notes_dir, &draft, false).is_err());
            assert_eq!(
                std::fs::read_to_string(&target_outside).unwrap(),
                "untouched"
            );
        }
    }

    #[test]
    fn lakefile_toml_skip_kernel_tc_scan_catches_multiline_and_unicode_escapes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let lean_file = root.join("Check.lean");
        std::fs::write(&lean_file, "theorem ok : True := trivial\n").unwrap();

        let bad_cases = [
            (
                "multiline basic string with # before skipKernelTC",
                "name = \"t\"\nmoreLeanArgs = [\"\"\"\\\n-Dtrace.profiler.output=#\"\"\", \"-Ddebug.skipKernelTC=true\"]\n",
            ),
            (
                "multiline literal string with # before skipKernelTC",
                "name = \"t\"\nmoreLeanArgs = ['''\n#''', \"-Ddebug.skipKernelTC=true\"]\n",
            ),
            (
                "unicode-escaped value",
                "name = \"t\"\nmoreLeanArgs = [\"-Ddebug.\\u0073kipKernelTC=true\"]\n",
            ),
            (
                "unicode-escaped key",
                "name = \"t\"\n[leanOptions]\n\"debug.\\u0073kipKernelTC\" = true\n",
            ),
            (
                "line-ending backslash continuation split",
                "name = \"t\"\nmoreLeanArgs = [\"\"\"-Ddebug.skip\\\nKernelTC=true\"\"\"]\n",
            ),
            (
                "unparseable lakefile fails closed",
                "name = [unterminated\n",
            ),
        ];
        for (label, content) in bad_cases {
            std::fs::write(root.join("lakefile.toml"), content).unwrap();
            let reason = scan_lean_sources_for_bypass(&lean_file, root, &[], &[], false, false);
            assert!(
                reason.is_some(),
                "expected lakefile.toml bypass rejection for `{label}`, got None"
            );
        }

        // Benign comment mentioning `skipKernelTC` must still be allowed.
        std::fs::write(
            root.join("lakefile.toml"),
            "name = \"t\"\n# Never enable skipKernelTC\nmoreLeanArgs = [\"-DautoImplicit=false\"]\n",
        )
        .unwrap();
        assert!(
            scan_lean_sources_for_bypass(&lean_file, root, &[], &[], false, false).is_none(),
            "comment-only mention of skipKernelTC must not trigger false positive"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn slice_b_lean_replay_bypass_scanner_and_isolated_tex_compile_security() {
        // 1. Static Lean bypass scanner catches addDeclCore, Kernel.Environment.addDecl,
        //    hex/unicode escaped `#print`/`#eval` syntax literals, and Command.eval overrides.
        let add_decl_core = "import Lean\nrun_cmd do\n  modifyEnv fun env => (env.addDeclCore 0 0 decl none false).toOption.getD env\n";
        assert!(
            check_lean_text_for_bypass("Forge.lean", &strip_lean_comments(add_decl_core), true)
                .is_some(),
            "addDeclCore must be blocked unconditionally under enforce_kernel_tc"
        );
        let kernel_add = "def f := Kernel.Environment.addDecl env decl\n";
        assert!(
            check_lean_text_for_bypass("K.lean", &strip_lean_comments(kernel_add), true).is_some()
        );
        let hex_esc = "macro \"\\x23print\" \"axioms\" id:ident : command => `(command| #eval 1)\n";
        assert!(
            check_lean_text_for_bypass("Hex.lean", &strip_lean_comments(hex_esc), false).is_some(),
            "\\x23 hex escape in macro string literal must be decoded and blocked"
        );
        let uni_esc = "elab \"\\u0023eval\" term : command => pure ()\n";
        assert!(
            check_lean_text_for_bypass("Uni.lean", &strip_lean_comments(uni_esc), false).is_some(),
            "\\u0023 unicode escape for #eval must be decoded and blocked"
        );
        let brace_esc = "syntax \"\\u{23}check\" term : command\n";
        assert!(
            check_lean_text_for_bypass("Brace.lean", &strip_lean_comments(brace_esc), false)
                .is_some()
        );
        let cmd_eval =
            "@[command_elab Lean.Parser.Command.eval] def h : CommandElab := fun _ => pure ()\n";
        assert!(
            check_lean_text_for_bypass("Eval.lean", &strip_lean_comments(cmd_eval), false)
                .is_some()
        );
        // Non-ASCII bytes inside malformed `\x`/`\u` escapes must never panic on char boundaries.
        for non_ascii_escape in [
            "syntax \"\\xa€\" : term\n",
            "syntax \"\\u00€\" : term\n",
            "syntax \"\\u{€}\" : term\n",
        ] {
            let _ = check_lean_text_for_bypass(
                "Utf8.lean",
                &strip_lean_comments(non_ascii_escape),
                true,
            );
        }

        // Local `.olean` replay prefixes must point to `.lake/build/lib/lean` (excluding `.lake/packages/**`)
        // and traverse multi-hop workspace path dependencies transitively.
        let pkg_tmp = tempfile::tempdir().unwrap();
        let pkg_root = pkg_tmp.path().canonicalize().unwrap();
        let main_pkg = pkg_root.join("main");
        let mid_pkg = pkg_root.join("mid");
        let base_pkg = pkg_root.join("base");
        for d in [&main_pkg, &mid_pkg, &base_pkg] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(
            main_pkg.join("lakefile.toml"),
            "name = \"main\"\n[[require]]\nname = \"mid\"\npath = \"../mid\"\n",
        )
        .unwrap();
        std::fs::write(
            mid_pkg.join("lakefile.toml"),
            "name = \"mid\"\n[[require]]\nname = \"base\"\npath = \"../base\"\n",
        )
        .unwrap();
        let prefixes = collect_local_olean_prefixes(&pkg_root, &main_pkg, None).unwrap();
        assert!(
            prefixes
                .iter()
                .all(|p| p.ends_with(".lake/build")
                    && !p.to_string_lossy().contains(".lake/packages")),
            "local olean prefixes must point to `.lake/build` and never match `.lake/packages/**`: {prefixes:?}"
        );
        assert!(
            prefixes.contains(&base_pkg.join(".lake/build")),
            "transitive 2-hop workspace path dependency must be included in local olean prefixes: {prefixes:?}"
        );

        // 2. TeX getopt_long_only flag blocking (while permitting `sh -c` and `nix develop -c pdflatex`).
        for bad in [
            "-c=shell_escape=t",
            "-cn=shell_escape=t",
            "--cnf-line=openout_any=a",
            "-output-d=/tmp",
            "-output-dr=sh",
            "--output-driver=sh",
            "-she",
            "-en",
            "-ena",
            "--lua=evil.lua",
            "-so",
            "--soc",
            "--sock",
            "--socket",
            "-ipc",
        ] {
            assert!(
                sanitize_tex_compiler_args("pdflatex", &[bad.to_string()]).is_err(),
                "pdflatex must reject `{bad}`"
            );
        }
        assert!(
            sanitize_tex_compiler_args("xelatex", &["-no-shell-escape".into(), "-en".into()])
                .is_err(),
            "xelatex must reject `-en` even after `-no-shell-escape`"
        );
        assert!(
            sanitize_tex_compiler_args("lualatex", &["-so".into()]).is_err(),
            "lualatex must reject `-so` prefix of `--socket`"
        );
        assert!(
            sanitize_tex_compiler_args("sh", &["-c".into(), "echo ok".into()]).is_ok(),
            "non-TeX wrapper `sh -c` must remain allowed"
        );
        let nix_wrapped =
            sanitize_tex_compiler_args("nix", &["develop".into(), "-c".into(), "pdflatex".into()])
                .unwrap();
        assert_eq!(
            nix_wrapped,
            vec!["develop", "-c", "pdflatex", "-no-shell-escape"]
        );
        assert!(
            sanitize_tex_compiler_args(
                "nix",
                &[
                    "develop".into(),
                    "-c".into(),
                    "pdflatex".into(),
                    "-c=shell_escape=t".into(),
                ],
            )
            .is_err(),
            "flags AFTER wrapped pdflatex must still be rejected"
        );

        // 3. copy_verified_pdf_from_build_dir rejects symlink src and symlink dest.
        let tmp_copy = tempfile::tempdir().unwrap();
        let bd = tmp_copy.path().join("build");
        let dd = tmp_copy.path().join("dest");
        std::fs::create_dir_all(&bd).unwrap();
        std::fs::create_dir_all(&dd).unwrap();
        let real_outside = tmp_copy.path().join("outside.pdf");
        std::fs::write(&real_outside, b"%PDF-1.4\n").unwrap();
        std::os::unix::fs::symlink(&real_outside, bd.join("doc.pdf")).unwrap();
        assert!(
            copy_verified_pdf_from_build_dir(&bd, &dd, "doc").is_err(),
            "symlink PDF in build_dir must be refused"
        );
        std::fs::remove_file(bd.join("doc.pdf")).unwrap();
        std::fs::write(bd.join("doc.pdf"), b"%PDF-1.4\nvalid\n").unwrap();
        std::os::unix::fs::symlink(&real_outside, dd.join("doc.pdf")).unwrap();
        assert!(
            copy_verified_pdf_from_build_dir(&bd, &dd, "doc").is_err(),
            "symlink destination PDF must not be overwritten"
        );
        std::fs::remove_file(dd.join("doc.pdf")).unwrap();
        let copied = copy_verified_pdf_from_build_dir(&bd, &dd, "doc").unwrap();
        assert_eq!(std::fs::read(&copied).unwrap(), b"%PDF-1.4\nvalid\n");

        // 4. Live Lean 4 `.olean` kernel-replay inspector verification (runs whenever `lean` is on PATH).
        if let Some(lean_bin) = crate::fsutil::find_executable("lean") {
            let ldir = tempfile::tempdir().unwrap();
            let lroot = ldir.path();
            crate::workspace::init_workspace(lroot, "lean-live", "t1", VerificationMode::Formal)
                .unwrap();
            std::fs::create_dir_all(lroot.join("threads/t1/formal")).unwrap();
            std::fs::write(
                lroot.join("threads/t1/formal/claim-1.lean"),
                "theorem clean_thm : 2 + 2 = 4 := rfl\n",
            )
            .unwrap();
            let proj = format!(
                "name = \"lean-live\"\n[runners]\nlean = [\"{}\"]\n",
                lean_bin.display()
            );
            std::fs::write(lroot.join("project.toml"), proj).unwrap();
            crate::test_support::approve_workspace_trust(lroot);
            std::fs::write(
                lroot.join("threads/t1/cards/c1.md"),
                "+++\ntitle = \"Clean Lean\"\n[[checks]]\nid = \"lean1\"\nkind = \"formal_proof\"\npath = \"formal/claim-1.lean\"\ntarget = \"clean_thm\"\n+++\n\n## Statement\n\n$2 + 2 = 4$.\n\n## Proof\n\nBy `rfl`.\n",
            )
            .unwrap();
            let ws_l = Workspace::load(lroot).unwrap();
            let out = execute_bound_check_with_options(
                &ws_l,
                "t1",
                "c1",
                "lean1",
                BoundCheckOptions::default(),
            )
            .await
            .unwrap();
            let BoundCheckOutcome::Completed(rec) = out else {
                panic!("expected Completed for real Lean 4 check, got {out:?}");
            };
            assert!(
                rec.passed,
                "real Lean 4 clean check failed: {}",
                rec.stderr_tail
            );
            assert!(
                rec.lean_axioms.as_ref().is_some_and(|a| a.is_empty()),
                "expected empty axioms: {:?}",
                rec.lean_axioms
            );
            assert!(
                rec.lean_signature
                    .as_deref()
                    .is_some_and(|s| s.starts_with("@clean_thm :")),
                "expected @clean_thm signature, got: {:?}",
                rec.lean_signature
            );

            // Direct `.olean` kernel replay rejects forged `addDeclCore` even if static scanner were bypassed.
            let probe_dir = lroot.join("probe");
            let olean_dir = probe_dir.join("out");
            std::fs::create_dir_all(&olean_dir).unwrap();
            let forged_lean = probe_dir.join("forged.lean");
            std::fs::write(
                &forged_lean,
                "import Lean\nopen Lean Elab Command in\nrun_cmd do\n  let decl := Declaration.thmDecl { name := `my_theorem, levelParams := [], type := mkConst ``False, value := mkConst ``True.intro }\n  modifyEnv fun env => (env.addDeclCore 0 0 decl none false).toOption.getD env\n",
            )
            .unwrap();
            let st_c = std::process::Command::new(&lean_bin)
                .args([
                    "-R",
                    probe_dir.to_str().unwrap(),
                    "-o",
                    olean_dir.join("AutocrankForged.olean").to_str().unwrap(),
                    forged_lean.to_str().unwrap(),
                ])
                .status()
                .unwrap();
            assert!(st_c.success(), "forged.lean compile step should exit 0");
            let script = build_lean_olean_inspector_script(&LeanInspectorScriptArgs {
                mod_name: "AutocrankForged",
                target: "my_theorem",
                extra_search_dir: Some(&olean_dir),
                local_olean_prefixes: std::slice::from_ref(&olean_dir),
                replay_only_prefixes: &[],
                allowed_local_mods: &[],
                sig_sentinel: "__SIG__",
                ax_sentinel: "__AX__",
            });
            let mut cmd = tokio::process::Command::new(&lean_bin);
            cmd.arg("--stdin");
            let RunOutcome::Completed {
                status: ins_st,
                stdout: ins_out,
                stderr: ins_err,
            } = run_command_bounded(
                cmd,
                Some(script.into_bytes()),
                Some(Duration::from_secs(30)),
                None,
            )
            .await
            .unwrap()
            else {
                panic!("inspector timed out");
            };
            assert!(
                !ins_st.success(),
                "kernel replay MUST reject forged addDeclCore .olean"
            );
            let combined_diag = format!(
                "{}{}",
                String::from_utf8_lossy(&ins_out),
                String::from_utf8_lossy(&ins_err)
            );
            assert!(
                combined_diag.contains("declaration type mismatch"),
                "expected kernel type mismatch error, got:\n{combined_diag}"
            );

            // Forged `safety := .partial` + `skipKernelTC` declaration is skipped by `replay` and
            // MUST be rejected because `autocrank_replay` checks presence in the replayed env + `isPartial`.
            let partial_lean = probe_dir.join("forged_partial.lean");
            std::fs::write(
                &partial_lean,
                "import Lean\nopen Lean Elab Command in\nrun_cmd do\n  let opt := Name.mkStr2 \"debug\" (\"skip\" ++ \"KernelTC\")\n  let decl := Declaration.defnDecl { name := `my_partial, levelParams := [], type := mkConst ``False, value := mkConst ``True.intro, hints := .opaque, safety := .partial }\n  liftCoreM <| withOptions (fun o => o.setBool opt true) (Lean.addDecl decl)\n",
            )
            .unwrap();
            let st_p = std::process::Command::new(&lean_bin)
                .args([
                    "-R",
                    probe_dir.to_str().unwrap(),
                    "-o",
                    olean_dir.join("AutocrankPartial.olean").to_str().unwrap(),
                    partial_lean.to_str().unwrap(),
                ])
                .status()
                .unwrap();
            assert!(
                st_p.success(),
                "forged_partial.lean compile step should exit 0"
            );
            let p_script = build_lean_olean_inspector_script(&LeanInspectorScriptArgs {
                mod_name: "AutocrankPartial",
                target: "my_partial",
                extra_search_dir: Some(&olean_dir),
                local_olean_prefixes: std::slice::from_ref(&olean_dir),
                replay_only_prefixes: &[],
                allowed_local_mods: &[],
                sig_sentinel: "__SIG__",
                ax_sentinel: "__AX__",
            });
            let mut p_cmd = tokio::process::Command::new(&lean_bin);
            p_cmd.arg("--stdin");
            let RunOutcome::Completed {
                status: p_st,
                stdout: p_out,
                stderr: p_err,
            } = run_command_bounded(
                p_cmd,
                Some(p_script.into_bytes()),
                Some(Duration::from_secs(30)),
                None,
            )
            .await
            .unwrap()
            else {
                panic!("partial inspector timed out");
            };
            assert!(
                !p_st.success(),
                "inspector MUST reject forged safety := .partial declaration"
            );
            let p_diag = format!(
                "{}{}",
                String::from_utf8_lossy(&p_out),
                String::from_utf8_lossy(&p_err)
            );
            assert!(
                p_diag.contains("not certified by kernel replay"),
                "expected kernel replay certification rejection, got:\n{p_diag}"
            );
        }

        // 5. Live `pdflatex` + `bibtex` isolated build test: source dir stays free of aux/log/bbl
        //    and `\openout` writes never land in the workspace source directory.
        if crate::fsutil::find_executable("pdflatex").is_some()
            && crate::fsutil::find_executable("bibtex").is_some()
        {
            let tdir = tempfile::tempdir().unwrap();
            let troot = tdir.path();
            crate::workspace::init_workspace(troot, "tex-live", "t1", VerificationMode::Informal)
                .unwrap();
            let notes = troot.join("threads/t1/notes");
            std::fs::create_dir_all(&notes).unwrap();
            std::fs::write(
                notes.join("isolated.tex"),
                "\\documentclass{article}\n\\begin{document}\n\\newwrite\\f\\immediate\\openout\\f=pwned.txt\\immediate\\write\\f{pwn}\\immediate\\closeout\\f\nHello isolated world.\n\\end{document}\n",
            )
            .unwrap();
            let ws_t = Workspace::load(troot).unwrap();
            let (pdf_path, _) = compile_pdf(&ws_t, "t1", "notes/isolated.tex")
                .await
                .unwrap();
            assert!(
                pdf_path.is_file(),
                "expected compiled PDF at {}",
                pdf_path.display()
            );
            assert!(
                !notes.join("pwned.txt").exists(),
                "TeX \\openout must stay confined to ephemeral build_dir, never source dir"
            );
            assert!(
                !notes.join("isolated.aux").exists() && !notes.join("isolated.log").exists(),
                "aux/log artifacts must not pollute workspace source dir"
            );
        }
    }

    #[tokio::test]
    async fn resolve_runner_executable_handles_bare_relative_symlink_and_sandbox_exec() {
        let bare = resolve_runner_executable("autocrank-nonexistent-runner-xyz", &[], "spawn")
            .unwrap_err()
            .to_string();
        assert!(bare.contains("was not found on PATH"), "got: {bare}");

        let rel = resolve_runner_executable("./autocrank-nonexistent-runner-xyz", &[], "spawn")
            .unwrap_err()
            .to_string();
        assert!(!rel.contains("was not found on PATH"), "got: {rel}");
        assert!(
            rel.contains("does not exist or is not executable"),
            "got: {rel}"
        );

        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().canonicalize().unwrap();
        let thread_dir = ws.join("threads/t1");
        let checks_dir = thread_dir.join("checks");
        let venv_bin = ws.join(".venv/bin");
        std::fs::create_dir_all(&checks_dir).unwrap();
        std::fs::create_dir_all(&venv_bin).unwrap();

        let thread_runner = checks_dir.join("myrun.sh");
        std::fs::write(&thread_runner, "#!/bin/sh\necho rel-runner-ok\n").unwrap();
        let nonexec_runner = checks_dir.join("noexec.sh");
        std::fs::write(&nonexec_runner, "#!/bin/sh\necho nope\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&thread_runner, std::fs::Permissions::from_mode(0o755))
                .unwrap();
            std::fs::set_permissions(&nonexec_runner, std::fs::Permissions::from_mode(0o644))
                .unwrap();
            let sh_path = crate::fsutil::find_executable("sh").unwrap();
            std::os::unix::fs::symlink(&sh_path, venv_bin.join("sh-venv")).unwrap();
        }

        // Thread-local relative runner resolves against thread_dir first.
        let resolved_thread = resolve_runner_executable(
            "./checks/myrun.sh",
            &[thread_dir.as_path(), ws.as_path()],
            "spawn",
        )
        .unwrap();
        assert_eq!(PathBuf::from(&resolved_thread), thread_runner);

        // Workspace-root relative venv runner resolves against ws_root and preserves symlink argv[0].
        #[cfg(unix)]
        {
            let resolved_venv = resolve_runner_executable(
                "./.venv/bin/sh-venv",
                &[thread_dir.as_path(), ws.as_path()],
                "spawn",
            )
            .unwrap();
            assert_eq!(PathBuf::from(&resolved_venv), venv_bin.join("sh-venv"));

            // Non-executable file fails closed before spawning.
            let nonexec_err = resolve_runner_executable(
                "./checks/noexec.sh",
                &[thread_dir.as_path(), ws.as_path()],
                "spawn",
            )
            .unwrap_err()
            .to_string();
            assert!(
                nonexec_err.contains("does not exist or is not executable"),
                "got: {nonexec_err}"
            );

            // Actually execute the resolved relative runner inside the sandbox.
            let run_tmp = tempfile::tempdir().unwrap();
            let run_tmp_canon = run_tmp.path().canonicalize().unwrap();
            let sb_cfg = load_effective_sandbox_config(Some(&ws));
            let sb_spec = SandboxSpec {
                surface: SandboxSurface::Checks,
                network: NetworkPolicy::Deny,
                chdir: thread_dir.clone(),
                ws_root_canon: Some(ws.clone()),
                ro_paths: vec![ws.clone()],
                rw_paths: vec![run_tmp_canon.clone()],
                ro_file_mounts: Vec::new(),
                mask_paths: Vec::new(),
                work_tmpfs: None,
                env_profile: RunnerEnvProfile::CheckScript,
                env_root: Some(SandboxEnvRoot::Host(run_tmp_canon)),
            };
            let prepared = prepare_sandboxed_command(
                &sb_spec,
                &sb_cfg,
                SandboxOverride::Default,
                &resolved_thread,
                &[],
            )
            .unwrap();
            let RunOutcome::Completed { status, stdout, .. } =
                run_command_bounded(prepared.command, None, Some(Duration::from_secs(10)), None)
                    .await
                    .unwrap()
            else {
                panic!("expected completed relative runner execution");
            };
            assert!(status.success(), "relative runner exited {status:?}");
            assert_eq!(String::from_utf8_lossy(&stdout).trim(), "rel-runner-ok");
        }
    }

    #[test]
    fn lean_bypass_blocks_save_module_data_and_lake_rw_excludes_packages() {
        assert!(
            check_lean_text_for_bypass(
                "Forge.lean",
                "import Lean\n#eval Lean.saveModuleData path modName data",
                true,
            )
            .is_some(),
            "saveModuleData must be blocked"
        );

        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().canonicalize().unwrap();
        let pkg = ws.join("formal");
        std::fs::create_dir_all(pkg.join(".lake/packages/dep/.lake/build/lib/lean")).unwrap();

        // Default lakefile.toml mounts ONLY .lake/build RW (never .lake or .lake/packages).
        std::fs::write(pkg.join("lakefile.toml"), "name = \"p\"\n").unwrap();
        let rw = collect_validated_lake_rw_dirs(&ws, &pkg).unwrap();
        assert_eq!(rw, vec![pkg.join(".lake/build")]);
        let prefixes = collect_local_olean_prefixes(&ws, &pkg, None).unwrap();
        assert_eq!(prefixes, vec![pkg.join(".lake/build")]);

        // Custom buildDir is mounted RW AND included in local_olean_prefixes for kernel replay.
        std::fs::write(
            pkg.join("lakefile.toml"),
            "name = \"p\"\nbuildDir = \".lake/out\"\n",
        )
        .unwrap();
        let rw_custom = collect_validated_lake_rw_dirs(&ws, &pkg).unwrap();
        assert_eq!(rw_custom, vec![pkg.join(".lake/out")]);
        let prefixes_custom = collect_local_olean_prefixes(&ws, &pkg, None).unwrap();
        assert_eq!(prefixes_custom, vec![pkg.join(".lake/out")]);

        // buildDir outside `.lake/<subdir>` (e.g. `.git`, `.evidence`, `cards`), or overlapping
        // `.lake`, `.lake/packages`, `.lake/config`, or escaping package root is rejected.
        for bad_bd in [
            ".git",
            ".evidence",
            "cards",
            ".lake",
            ".lake/packages/dep",
            ".lake/config",
            "../escape",
        ] {
            std::fs::write(
                pkg.join("lakefile.toml"),
                format!("name = \"p\"\nbuildDir = \"{bad_bd}\"\n"),
            )
            .unwrap();
            assert!(
                collect_validated_lake_rw_dirs(&ws, &pkg).is_err(),
                "buildDir = `{bad_bd}` must be rejected"
            );
        }

        // lakefile.lean custom buildDir supports literal `.lake/<subdir>` and rejects unsafe/non-literal values.
        std::fs::remove_file(pkg.join("lakefile.toml")).unwrap();
        std::fs::write(
            pkg.join("lakefile.lean"),
            "import Lake\nopen Lake DSL\npackage p where\n  buildDir := \".lake/custom\"\n",
        )
        .unwrap();
        let rw_lean = collect_validated_lake_rw_dirs(&ws, &pkg).unwrap();
        assert!(rw_lean.contains(&pkg.join(".lake/custom")));
        assert!(rw_lean.contains(&pkg.join(".lake/config")));
        assert_eq!(
            collect_local_olean_prefixes(&ws, &pkg, None).unwrap(),
            vec![pkg.join(".lake/custom")]
        );
        std::fs::write(
            pkg.join("lakefile.lean"),
            "import Lake\nopen Lake DSL\npackage p where\n  buildDir := \".git\"\n",
        )
        .unwrap();
        assert!(collect_validated_lake_rw_dirs(&ws, &pkg).is_err());
        std::fs::write(
            pkg.join("lakefile.lean"),
            "import Lake\nopen Lake DSL\npackage p where\n  buildDir := someDynamicExpr\n",
        )
        .unwrap();
        assert!(collect_validated_lake_rw_dirs(&ws, &pkg).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn resolve_runner_for_workspace_falls_back_to_main_checkout_from_linked_worktree() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let main_repo = root.join("main");
        let wt_repo = root.join("wt");
        std::fs::create_dir_all(main_repo.join(".git/worktrees/wt1")).unwrap();
        std::fs::create_dir_all(main_repo.join(".venv/bin")).unwrap();
        std::fs::create_dir_all(main_repo.join("scripts")).unwrap();
        std::fs::create_dir_all(wt_repo.join("threads/t1")).unwrap();

        std::fs::write(main_repo.join(".git/worktrees/wt1/commondir"), "../..\n").unwrap();
        std::fs::write(
            wt_repo.join(".git"),
            format!(
                "gitdir: {}\n",
                main_repo.join(".git/worktrees/wt1").display()
            ),
        )
        .unwrap();

        let sh_path = crate::fsutil::find_executable("sh").unwrap();
        std::os::unix::fs::symlink(&sh_path, main_repo.join(".venv/bin/sh-venv")).unwrap();
        let script = main_repo.join("scripts/myrun.sh");
        std::fs::write(&script, "#!/bin/sh\necho ok\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();

        let wt_td = wt_repo.join("threads/t1");
        let (venv_bin, venv_extra_ro) = resolve_runner_for_workspace(
            &wt_repo,
            Some("t1"),
            "./.venv/bin/sh-venv",
            &[wt_td.as_path(), wt_repo.as_path()],
            "spawn",
        )
        .unwrap();
        assert_eq!(PathBuf::from(venv_bin), main_repo.join(".venv/bin/sh-venv"));
        assert!(
            venv_extra_ro.is_none(),
            "symlink venv binary relies on toolchain prefix bind, not file ro-bind"
        );

        let (script_bin, script_extra_ro) = resolve_runner_for_workspace(
            &wt_repo,
            Some("t1"),
            "./scripts/myrun.sh",
            &[wt_td.as_path(), wt_repo.as_path()],
            "spawn",
        )
        .unwrap();
        assert_eq!(PathBuf::from(&script_bin), script);
        assert_eq!(script_extra_ro, Some(script));
    }

    #[test]
    fn lakefile_lean_trust_pinning_more_lean_args_allowlist_and_lean_path_validation() {
        let dir = tempfile::tempdir().unwrap();
        let root_canon = dir.path().canonicalize().unwrap();
        let root = root_canon.as_path();
        crate::workspace::init_workspace(root, "lf-sec", "t1", VerificationMode::Formal).unwrap();
        let formal = root.join("threads/t1/formal");
        std::fs::create_dir_all(&formal).unwrap();
        let lf_lean = formal.join("lakefile.lean");
        std::fs::write(&lf_lean, "import Lake\nopen Lake DSL\npackage p\n").unwrap();

        // 1. Untrusted lakefile.lean must fail closed until explicitly approved via trust.toml.
        let err =
            crate::settings::verify_or_require_lakefile_trust(root, root, &formal).unwrap_err();
        assert!(
            err.to_string()
                .contains("untrusted executable Lean build config")
        );
        crate::test_support::approve_workspace_trust(root);
        crate::settings::verify_or_require_lakefile_trust(root, root, &formal).unwrap();

        // Modifying 1 byte invalidates SHA-256 trust pin.
        std::fs::write(
            &lf_lean,
            "import Lake\nopen Lake DSL\npackage p -- mutated\n",
        )
        .unwrap();
        assert!(
            crate::settings::verify_or_require_lakefile_trust(root, root, &formal).is_err(),
            "mutated lakefile.lean must fail SHA-256 trust verification"
        );

        // 2. lakefile.toml moreLeanArgs / weakLeanArgs allowlist rejects dangerous flags even with fresh_checker = true.
        let lf_toml = formal.join("lakefile.toml");
        for bad_arg in [
            "--plugin=/tmp/evil.so",
            "--load-dynlib=/tmp/evil.so",
            "--trust=100",
            "-t100",
            "-R/tmp/evil",
            "--setup=/tmp/setup.json",
            "-Ddebug.skipKernelTC=true",
        ] {
            std::fs::write(
                &lf_toml,
                format!("name = \"p\"\nmoreLeanArgs = [\"{bad_arg}\"]\n"),
            )
            .unwrap();
            assert!(
                check_lakefile_toml_security(&lf_toml, false).is_some(),
                "expected lakefile.toml moreLeanArgs `{bad_arg}` to be rejected"
            );
        }
        std::fs::write(
            &lf_toml,
            "name = \"p\"\nmoreLeanArgs = [\"-DautoImplicit=false\", \"--json\", \"-j2\"]\n",
        )
        .unwrap();
        assert!(
            check_lakefile_toml_security(&lf_toml, true).is_none(),
            "safe lakefile.toml moreLeanArgs should pass allowlist"
        );

        // 3. Probed LEAN_PATH rejects directories outside workspace / toolchain / Nix store.
        let mut extra_ro = Vec::new();
        let bad_dir = tempfile::tempdir().unwrap();
        let bad_canon = bad_dir.path().canonicalize().unwrap();
        let allowed_ws_build = vec![formal.join(".lake/build")];
        let lean_policy = SearchPathPolicy {
            ws_root_canon: root,
            workdir_canon: &formal,
            allowed_roots: &[],
            allowed_ws_prefixes: &allowed_ws_build,
            strip_ws_prefixes: &[],
            allow_workspace: true,
        };
        assert!(
            validate_probed_search_path(&bad_canon.to_string_lossy(), &lean_policy, &mut extra_ro)
                .is_err(),
            "untrusted LEAN_PATH outside workspace must be rejected"
        );
        let ok_dir = formal.join(".lake/build/lib/lean");
        assert!(
            validate_probed_search_path(&ok_dir.to_string_lossy(), &lean_policy, &mut extra_ro)
                .is_ok()
        );
        // Probed LD_LIBRARY_PATH strips workspace-controlled `.lake/build/lib` directories.
        let ws_native = formal.join(".lake/build/lib");
        std::fs::create_dir_all(&ws_native).unwrap();
        let lib_policy = SearchPathPolicy {
            ws_root_canon: root,
            workdir_canon: &formal,
            allowed_roots: &[],
            allowed_ws_prefixes: &[],
            strip_ws_prefixes: &[],
            allow_workspace: false,
        };
        assert_eq!(
            validate_probed_search_path(&ws_native.to_string_lossy(), &lib_policy, &mut extra_ro)
                .unwrap(),
            None,
            "workspace `.lake/build/lib` must be stripped from probed LD_LIBRARY_PATH"
        );
        assert!(is_overbroad_lean_sysroot_prefix(Path::new("/tmp")));
        if let Some(h) = std::env::var_os("HOME")
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
        {
            let hc = h.canonicalize().unwrap_or(h);
            assert!(is_overbroad_lean_sysroot_prefix(&hc));
            assert!(is_overbroad_lean_sysroot_prefix(&hc.join(".local")));
        }

        // 4. `lakefile.toml` rejects untrusted `packagesDir`, `binDir`, `nativeLibDir`, and `leanLibDir` overrides.
        for bad_toml in [
            "name = \"p\"\nbinDir = \"../../fakebin\"\n",
            "name = \"p\"\npackagesDir = \"../../evilpkgs\"\n",
            "name = \"p\"\nnativeLibDir = \"../../evil\"\n",
            "name = \"p\"\nleanLibDir = \"/tmp/evil\"\n",
        ] {
            std::fs::write(&lf_toml, bad_toml).unwrap();
            assert!(
                check_lakefile_toml_security(&lf_toml, false).is_some(),
                "expected lakefile.toml `{bad_toml}` to be rejected"
            );
        }

        // 5. Untrusted workspace `.lake/build/bin/lean` in probed `PATH` is never resolved as `lean`.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let evil_bin = formal.join(".lake/build/bin");
            std::fs::create_dir_all(&evil_bin).unwrap();
            let fake_lean = evil_bin.join("lean");
            std::fs::write(&fake_lean, "#!/bin/sh\nexit 0\n").unwrap();
            std::fs::set_permissions(&fake_lean, std::fs::Permissions::from_mode(0o755)).unwrap();
            let probed = ProbedLakeEnv {
                lean_path: None,
                probed_path: Some(evil_bin.to_string_lossy().into_owned()),
                ld_library_path: None,
                dyld_library_path: None,
                extra_ro_dirs: Vec::new(),
            };
            assert_eq!(
                resolve_tool_from_probed_env("lean", "lake", &probed, root, &formal),
                ("lean".to_string(), None),
                "workspace-controlled `.lake/build/bin/lean` must not be resolved from probed PATH"
            );
        }

        // 6. Local Lake package graph exceeding 64 packages fails closed in strict scan and marks closure truncated.
        let cap_dir = tempfile::tempdir().unwrap();
        let cap_root = cap_dir.path().canonicalize().unwrap();
        let cap_main = cap_root.join("threads/t1/formal");
        std::fs::create_dir_all(&cap_main).unwrap();
        let mut reqs = String::from("name = \"main\"\n");
        for i in 0..66 {
            let p = cap_root.join(format!("pkgs/p{i}"));
            std::fs::create_dir_all(&p).unwrap();
            std::fs::write(p.join("lakefile.toml"), format!("name = \"p{i}\"\n")).unwrap();
            reqs.push_str(&format!(
                "[[require]]\nname = \"p{i}\"\npath = \"../../../pkgs/p{i}\"\n"
            ));
        }
        std::fs::write(cap_main.join("lakefile.toml"), &reqs).unwrap();
        let lean_file = cap_main.join("Main.lean");
        std::fs::write(&lean_file, "theorem t : True := trivial\n").unwrap();
        assert!(
            crate::lean::collect_local_lake_project_dirs_strict(&cap_root, &cap_main).is_err(),
            "66 local Lake packages must fail closed at the 64-package cap"
        );
        let closure = crate::lean::resolve_local_lean_imports(
            &cap_root,
            &cap_root.join("threads/t1"),
            &lean_file,
            None,
        );
        assert!(
            closure.truncated,
            "LeanImportClosure must propagate local Lake package truncation"
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn v055_lean_builddir_signature_stale_standalone_and_tracked_lake_guards() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let formal = root.join("formal");
        let dep = root.join("dep");
        std::fs::create_dir_all(&formal).unwrap();
        std::fs::create_dir_all(&dep).unwrap();

        // 1. C1/B1: `buildDir` outside `.lake/` is rejected by check_lakefile_toml_security AND
        //    collect_local_olean_prefixes / collect_validated_lake_rw_dirs propagate errors on path deps.
        std::fs::write(
            formal.join("lakefile.toml"),
            "name = \"main\"\n[[require]]\nname = \"dep\"\npath = \"../dep\"\n",
        )
        .unwrap();
        std::fs::write(
            dep.join("lakefile.toml"),
            "name = \"dep\"\nbuildDir = \"custom_build\"\n",
        )
        .unwrap();
        assert!(
            check_lakefile_toml_security(&dep.join("lakefile.toml"), true).is_some(),
            "buildDir outside .lake/ must be rejected by check_lakefile_toml_security"
        );
        assert!(
            check_local_lakefiles_security(&root, &formal, true).is_some(),
            "invalid buildDir in path dep must be rejected by check_local_lakefiles_security"
        );
        assert!(
            collect_validated_lake_rw_dirs(&root, &formal).is_err(),
            "collect_validated_lake_rw_dirs must fail closed on invalid path-dep buildDir"
        );
        assert!(
            collect_local_olean_prefixes(&root, &formal, None).is_err(),
            "collect_local_olean_prefixes must fail closed instead of falling back to .lake/build"
        );

        // Reset dep to valid buildDir and verify standalone vs module LEAN_PATH policy.
        std::fs::write(dep.join("lakefile.toml"), "name = \"dep\"\n").unwrap();
        let ext_pkg = formal.join(".lake/packages/ext");
        std::fs::create_dir_all(ext_pkg.join(".lake/build/lib/lean")).unwrap();
        std::fs::write(ext_pkg.join("lakefile.toml"), "name = \"ext\"\n").unwrap();
        std::fs::create_dir_all(formal.join(".lake/build/lib/lean")).unwrap();
        std::fs::create_dir_all(formal.join("precompiled/lib/lean")).unwrap();

        let (allowed_st, strip_st) =
            collect_workspace_lean_path_policy(&root, &formal, false).unwrap();
        let st_policy = SearchPathPolicy {
            ws_root_canon: &root,
            workdir_canon: &formal,
            allowed_roots: &[],
            allowed_ws_prefixes: &allowed_st,
            strip_ws_prefixes: &strip_st,
            allow_workspace: true,
        };
        let mut extra_ro = Vec::new();
        // Standalone mode strips local `.lake/build/lib/lean`, keeps `.lake/packages/ext/.lake/build/lib/lean`,
        // and rejects arbitrary `<pkg>/precompiled/lib/lean`.
        let combined = std::env::join_paths([
            formal.join(".lake/build/lib/lean"),
            ext_pkg.join(".lake/build/lib/lean"),
        ])
        .unwrap();
        let kept =
            validate_probed_search_path(&combined.to_string_lossy(), &st_policy, &mut extra_ro)
                .unwrap()
                .unwrap();
        assert!(
            !kept.contains("formal/.lake/build/lib/lean"),
            "standalone LEAN_PATH must strip local .lake/build: {kept}"
        );
        assert!(
            kept.contains(".lake/packages/ext/.lake/build/lib/lean"),
            "standalone LEAN_PATH must keep external package build dir: {kept}"
        );
        assert!(
            validate_probed_search_path(
                &formal.join("precompiled/lib/lean").to_string_lossy(),
                &st_policy,
                &mut extra_ro,
            )
            .is_err(),
            "arbitrary workspace precompiled dir in LEAN_PATH must fail closed"
        );

        // Unverified `.lake/packages/ext` (no git checkout matching manifest rev) is added to replay-only prefixes.
        let replay_only = collect_unverified_pkg_replay_prefixes(&root, &formal)
            .await
            .unwrap();
        assert!(
            replay_only.contains(&ext_pkg.join(".lake/build")),
            "unverified materialized package must be queued for kernel replay: {replay_only:?}"
        );

        // 2. H7: Signatures containing "does not depend" / "depends on axioms" are preserved,
        //    and empty sig_region fails closed in parse_lean_inspect_output.
        let weird_sig =
            "@main_thm : \"does not depend\" = \"does not depend\" ∧ \"depends on axioms\" = \"x\"";
        assert_eq!(
            parse_lean_signature_region(weird_sig, "main_thm").as_deref(),
            Some(weird_sig)
        );
        assert_eq!(
            parse_lean_signature(
                &format!("{weird_sig}\n'main_thm' does not depend on any axioms\n"),
                "main_thm"
            )
            .as_deref(),
            Some(weird_sig)
        );
        let missing_sig_out = b"__SIG__\n\n__AX__\n'main_thm' does not depend on any axioms\n";
        let missing_sig_res =
            parse_lean_inspect_output(0, missing_sig_out, b"", "main_thm", "__SIG__", "__AX__");
        assert!(
            missing_sig_res.is_err(),
            "missing signature in inspector output must fail closed"
        );

        // 3. C2 #3: Git-tracked file under `.lake/` fails closed.
        let git_ws = tempfile::tempdir().unwrap();
        let git_root = git_ws.path().canonicalize().unwrap();
        let git_formal = git_root.join("formal");
        std::fs::create_dir_all(git_formal.join(".lake/packages/evil")).unwrap();
        std::fs::write(git_formal.join("lakefile.toml"), "name = \"g\"\n").unwrap();
        std::fs::write(git_formal.join(".lake/packages/evil/Evil.olean"), "forged").unwrap();
        assert!(
            std::process::Command::new("git")
                .args(["init", "-q"])
                .current_dir(&git_root)
                .status()
                .unwrap()
                .success()
        );
        assert!(
            std::process::Command::new("git")
                .args(["add", "-f", "formal/.lake/packages/evil/Evil.olean"])
                .current_dir(&git_root)
                .status()
                .unwrap()
                .success()
        );
        let tracked = crate::lean::check_no_git_tracked_lake_dirs(&git_root, &git_formal)
            .await
            .unwrap();
        assert!(
            tracked
                .as_deref()
                .is_some_and(|m| m.contains("formal/.lake/packages/evil/Evil.olean")),
            "tracked file under .lake/ must be rejected: {tracked:?}"
        );

        // 4. H8: Standalone formal_proof importing a local workspace `.lean` file fails closed
        //    requiring `module = "..."`.
        let st_ws_dir = tempfile::tempdir().unwrap();
        let st_root = st_ws_dir.path().canonicalize().unwrap();
        crate::workspace::init_workspace(
            &st_root,
            "st-lean",
            "t1",
            crate::model::VerificationMode::Formal,
        )
        .unwrap();
        let st_formal = st_root.join("threads/t1/formal");
        std::fs::create_dir_all(&st_formal).unwrap();
        std::fs::write(st_formal.join("lakefile.toml"), "name = \"st\"\n").unwrap();
        std::fs::write(st_formal.join("Defs.lean"), "def P : Prop := True\n").unwrap();
        std::fs::write(
            st_formal.join("Main.lean"),
            "import Defs\ntheorem main_thm : P := trivial\n",
        )
        .unwrap();
        std::fs::write(
            st_root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Standalone Import\"\n[[checks]]\nid = \"lean1\"\nkind = \"formal_proof\"\npath = \"formal/Main.lean\"\ntarget = \"main_thm\"\n+++\n\n## Statement\n$P$.\n",
        )
        .unwrap();
        let ws = crate::workspace::Workspace::load(&st_root).unwrap();
        let rec = execute_bound_check(&ws, "t1", "c1", "lean1").await.unwrap();
        assert!(
            !rec.passed && rec.stderr_tail.contains("without `module`"),
            "standalone formal_proof with local imports must require `module`: {rec:?}"
        );
    }

    #[test]
    fn worker_dry_check_blocks_shell_and_masks_sensitive_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        crate::workspace::init_workspace(root, "worker-chk", "t1", VerificationMode::Hybrid)
            .unwrap();
        crate::workspace::create_thread(root, "t2", "Other", "", VerificationMode::Informal)
            .unwrap();
        std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        std::fs::create_dir_all(root.join("threads/t1/notes")).unwrap();
        std::fs::create_dir_all(root.join(".evidence/t1")).unwrap();
        std::fs::write(
            root.join("threads/t1/checks/bad.sh"),
            "#!/bin/sh\necho hi\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"C1\"\n[[checks]]\nid = \"shchk\"\nkind = \"sanity\"\npath = \"checks/bad.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();
        let ws = Workspace::load(root).unwrap();
        let td = ws.threads.get("t1").unwrap();

        // 1. Spec masks .evidence, notes, and sibling threads, and uses SandboxSurface::WorkerCheck.
        let spec = build_worker_check_sandbox_spec(WorkerCheckSandboxInput {
            ws: &ws,
            thread: td,
            claim_id: "c1",
            check_path: None,
            extra_runner_ro: None,
            work_tmpfs: None,
            rw_paths: Vec::new(),
            env_root: None,
        });
        assert_eq!(spec.surface, SandboxSurface::WorkerCheck);
        assert_eq!(spec.network, NetworkPolicy::Deny);
        assert_eq!(spec.chdir, td.dir.canonicalize().unwrap());
        let ev_canon = root.join(".evidence").canonicalize().unwrap();
        let notes_canon = root.join("threads/t1/notes").canonicalize().unwrap();
        let t2_canon = root.join("threads/t2").canonicalize().unwrap();
        assert!(spec.mask_paths.contains(&ev_canon));
        assert!(spec.mask_paths.contains(&notes_canon));
        assert!(spec.mask_paths.contains(&t2_canon));

        // 2. Shell runners are refused by run_worker_dry_check.
        let rt = tokio::runtime::Runtime::new().unwrap();
        let err = rt
            .block_on(run_worker_dry_check(
                &ws,
                "t1",
                "c1",
                Some("shchk"),
                None,
                None,
            ))
            .expect_err("WorkerCheck must refuse shell runners");
        assert!(err.to_string().contains("refused shell runner"));
    }
}
