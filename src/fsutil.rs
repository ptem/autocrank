//! Pure filesystem, hashing, slug, frontmatter, and Markdown-fence primitives.
//!
//! Leaf module: zero imports from any other `crate::*` module.

use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// Canonicalize whitespace so minor line-wrap edits do not churn hashes,
/// while preserving every mathematical token and line-level structure.
pub(crate) fn canonicalize_text(s: &str) -> String {
    s.replace("\r\n", "\n")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

pub fn sha256_file(path: &Path) -> Option<String> {
    fs::read(path).ok().map(|b| sha256_bytes(&b))
}

/// Atomically write `bytes` to `path` via a unique same-directory `NamedTempFile` and rename.
/// On Unix, preserves existing file permissions if `path` exists or uses `0o644` for new files
/// so shared lab workstations and separate-user `--read-only` servers can read workspace artifacts.
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        anyhow!(
            "cannot atomically write path without parent: {}",
            path.display()
        )
    })?;
    fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    #[cfg(unix)]
    let target_perms = fs::metadata(path).ok().map(|m| m.permissions());
    let mut tmp = tempfile::Builder::new()
        .prefix(".autocrank-tmp-")
        .tempfile_in(parent)
        .with_context(|| format!("create temp file in {}", parent.display()))?;
    tmp.write_all(bytes)
        .with_context(|| format!("write temp file for {}", path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = target_perms.unwrap_or_else(|| fs::Permissions::from_mode(0o644));
        let _ = tmp.as_file().set_permissions(perms);
    }
    tmp.persist(path)
        .map_err(|e| anyhow!("persist {}: {}", path.display(), e.error))?;
    Ok(())
}

/// Ensure `dir` exists with owner-only `0o700` permissions on Unix.
pub(crate) fn ensure_private_dir(dir: &Path) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

/// Atomically write `bytes` to `path` with owner-only `0o600` file permissions (and `0o700` parent
/// directory) set on the temporary file before persisting, for private user config and state files.
pub(crate) fn atomic_write_private_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        anyhow!(
            "cannot atomically write path without parent: {}",
            path.display()
        )
    })?;
    ensure_private_dir(parent)?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".autocrank-tmp-")
        .tempfile_in(parent)
        .with_context(|| format!("create temp file in {}", parent.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        tmp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .with_context(|| format!("chmod 0600 temp file for {}", path.display()))?;
    }
    tmp.write_all(bytes)
        .with_context(|| format!("write temp file for {}", path.display()))?;
    tmp.persist(path)
        .map_err(|e| anyhow!("persist {}: {}", path.display(), e.error))?;
    Ok(())
}

/// Root directory for user-global autocrank config (`~/.config/autocrank`).
/// Honors `AUTOCRANK_CONFIG_DIR` first; in unit tests (`#[cfg(test)]`), stays isolated from the
/// developer's ambient `~/.config` unless `AUTOCRANK_CONFIG_DIR` is explicitly set.
pub(crate) fn autocrank_config_root() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("AUTOCRANK_CONFIG_DIR")
        && !explicit.is_empty()
    {
        return Some(PathBuf::from(explicit));
    }
    #[cfg(test)]
    {
        None
    }
    #[cfg(not(test))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("HOME")
                    .filter(|v| !v.is_empty())
                    .map(|h| PathBuf::from(h).join(".config"))
            })
            .map(|d| d.join("autocrank"))
    }
}

fn repo_config_base_dir() -> Option<PathBuf> {
    if let Some(root) = autocrank_config_root() {
        return Some(root);
    }
    #[cfg(test)]
    {
        let dir = std::env::temp_dir().join(format!("autocrank-test-cfg-{}", std::process::id()));
        (!dir.as_os_str().is_empty()).then_some(dir)
    }
    #[cfg(not(test))]
    {
        None
    }
}

/// Root directory for out-of-repo per-workspace machine config (`~/.config/autocrank/repos/<key>`).
/// In unit tests (`#[cfg(test)]`), falls back to a process-private directory under `temp_dir()` so
/// parallel tests and pure Nix builds (`HOME=/homeless-shelter`) stay isolated and writable.
pub(crate) fn repo_config_dir_from_identity(identity: &str) -> Option<PathBuf> {
    let base = repo_config_base_dir()?;
    let digest = sha256_bytes(identity.as_bytes());
    Some(base.join("repos").join(&digest[..32]))
}

/// Create a brand-new file exclusively (`O_CREAT | O_EXCL`) so concurrent creates cannot clobber
/// an existing card or note.
pub(crate) fn write_new_file_exclusive(path: &Path, bytes: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .with_context(|| format!("create new file {}", path.display()))?;
    f.write_all(bytes)
        .with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

/// Strictly confine a relative path inside `base` (blocks `..`, root paths, live escaping symlinks,
/// and dangling leaf or intermediate symlinks).
pub fn safe_join(base: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        bail!("absolute path is not allowed: {rel}");
    }
    let mut normal_comps: Vec<&std::ffi::OsStr> = Vec::new();
    for comp in rel_path.components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => normal_comps.push(seg),
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("path escapes workspace root: {rel}");
            }
        }
    }
    let base_c = base
        .canonicalize()
        .with_context(|| format!("canonicalize base {}", base.display()))?;
    let mut cur = base_c.clone();
    let mut missing_tail = false;
    for seg in normal_comps {
        cur.push(seg);
        if missing_tail {
            continue;
        }
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    let target_c = cur.canonicalize().map_err(|_| {
                        anyhow!("dangling symlink is not allowed inside workspace: {rel}")
                    })?;
                    if !target_c.starts_with(&base_c) {
                        bail!("symlink escapes workspace root: {rel}");
                    }
                    cur = target_c;
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                missing_tail = true;
            }
            Err(e) => {
                return Err(e).with_context(|| format!("inspect path component {}", cur.display()));
            }
        }
    }
    if !cur.starts_with(&base_c) {
        bail!("path escapes workspace root: {rel}");
    }
    Ok(cur)
}

/// Normalize a relative `/`-separated path lexically without touching the filesystem.
/// Preserves leading `..` segments instead of silently popping past root so path-escape checks
/// remain honest.
pub(crate) fn normalize_rel_path_lexical(path: &str) -> String {
    let norm = path.replace('\\', "/");
    let mut parts: Vec<&str> = Vec::new();
    for seg in norm.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if matches!(parts.last(), Some(&last) if last != "..") {
                    parts.pop();
                } else {
                    parts.push("..");
                }
            }
            other => parts.push(other),
        }
    }
    parts.join("/")
}

/// Strictly confine `rel_under_dir` to a proper descendant of `dir` (never `dir` itself and never
/// escaping through symlinks or `..`).
pub(crate) fn safe_join_strict_child(dir: &Path, rel_under_dir: &str) -> Result<PathBuf> {
    let dir_c = dir
        .canonicalize()
        .with_context(|| format!("canonicalize {}", dir.display()))?;
    let target = safe_join(dir, rel_under_dir)?;
    if target == dir_c || !target.starts_with(&dir_c) {
        bail!(
            "path `{rel_under_dir}` must be strictly inside `{}`",
            dir.display()
        );
    }
    Ok(target)
}

/// Locate an executable binary on `PATH` without spawning a shell subprocess.
pub fn find_executable(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(bin);
        if cand.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(md) = fs::metadata(&cand)
                    && (md.permissions().mode() & 0o111) != 0
                {
                    return Some(cand);
                }
            }
            #[cfg(not(unix))]
            {
                return Some(cand);
            }
        }
    }
    None
}

/// Resolve the local or global Git `user.name` for optional contributor attribution on human
/// sign-offs and excerpt verification receipts. Returns `None` cleanly if Git is unavailable or
/// `user.name` is unset/empty (never blocks sign-off).
pub fn resolve_git_user_name(root: &Path) -> Option<String> {
    let out = Command::new("git")
        .args([
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=/dev/null",
            "-C",
        ])
        .arg(root)
        .args(["config", "--get", "user.name"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    let cleaned: String = raw.trim().chars().filter(|c| !c.is_control()).collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Returns true when `path` is a Lean/Lake build/toolchain config file at any depth
/// (including nested `threads/<t>/formal/lakefile.{toml,lean}` or `lake-manifest.json`).
pub(crate) fn is_lean_project_config_path(path: &str) -> bool {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| {
            matches!(
                n,
                "lakefile.toml" | "lakefile.lean" | "lake-manifest.json" | "lean-toolchain"
            )
        })
}

pub fn is_valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && !s.starts_with('-')
}

pub fn validate_no_control_bytes(s: &str, field: &str) -> std::result::Result<(), String> {
    if let Some(ctrl) = s
        .bytes()
        .find(|&c| c < 0x20 && !matches!(c, b'\n' | b'\r' | b'\t'))
    {
        return Err(format!("{field} contains ASCII control byte 0x{ctrl:02x}"));
    }
    Ok(())
}

/// Derive a clean URL/file-safe slug from a human title (max 48 chars, hyphen-separated).
pub fn slugify(title: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = true;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() {
        return "untitled".to_string();
    }
    if trimmed.len() <= 48 {
        return trimmed.to_string();
    }
    let cut = &trimmed[..48];
    match cut.rfind('-') {
        Some(idx) if idx >= 12 => cut[..idx].to_string(),
        _ => cut.trim_end_matches('-').to_string(),
    }
}

/// Pick a unique slug inside `dir` (checking `<slug><suffix>`), appending `-2`, `-3`, ... on collision
/// while guaranteeing the resulting slug stays within `is_valid_slug`'s 64-character limit.
pub fn unique_slug_in(dir: &Path, base: &str, suffix: &str) -> String {
    let clean = if is_valid_slug(base) {
        base.to_string()
    } else {
        slugify(base)
    };
    if !dir.join(format!("{clean}{suffix}")).exists() {
        return clean;
    }
    let capped = if clean.len() > 58 {
        let cut = clean[..58].trim_end_matches('-');
        if cut.is_empty() { "card" } else { cut }
    } else {
        clean.as_str()
    };
    for n in 2..1000 {
        let cand = format!("{capped}-{n}");
        if !dir.join(format!("{cand}{suffix}")).exists() {
            return cand;
        }
    }
    format!("{capped}-new")
}

/// Strip a leading `+++` or `---` frontmatter block from normalized LF text.
/// Returns `Ok(Some((frontmatter_inner, body_after_closing_delim, body_start_line_offset)))`,
/// `Ok(None)` if the text does not start with a frontmatter fence, or `Err(delim)` if unterminated.
pub fn strip_frontmatter_block(
    norm: &str,
) -> std::result::Result<Option<(&str, &str, usize)>, &'static str> {
    let mut lines = norm.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return Ok(None);
    };
    let delim = match first.trim() {
        "+++" => "+++",
        "---" => "---",
        _ => return Ok(None),
    };

    let fm_start = first.len();
    let mut consumed = first.len();
    let mut fm_end = fm_start;
    let mut closed = false;
    for line in lines {
        if line.trim() == delim {
            fm_end = consumed;
            consumed += line.len();
            closed = true;
            break;
        }
        consumed += line.len();
    }
    if !closed {
        return Err(delim);
    }
    let line_offset = norm.as_bytes()[..consumed]
        .iter()
        .filter(|&&b| b == b'\n')
        .count();
    Ok(Some((
        &norm[fm_start..fm_end],
        &norm[consumed..],
        line_offset,
    )))
}

/// Normalize BOM/CRLF and split a `+++` or `---` TOML frontmatter header from its Markdown body.
pub(crate) fn split_toml_frontmatter_raw(raw: &str, kind_label: &str) -> Result<(String, String)> {
    let stripped_bom = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let norm = stripped_bom.replace("\r\n", "\n");
    if norm.is_empty() {
        bail!("empty {kind_label} file (missing TOML frontmatter)");
    }
    let Some((fm_str, body_str, _)) = strip_frontmatter_block(&norm)
        .map_err(|delim| anyhow!("unterminated frontmatter block (missing closing `{delim}`)"))?
    else {
        bail!("missing TOML frontmatter in {kind_label} (expected opening `+++` or `---`)");
    };
    Ok((fm_str.to_string(), body_str.to_string()))
}

/// Serialize a TOML frontmatter struct and Markdown body in canonical `+++` format.
pub(crate) fn serialize_toml_frontmatter<T: serde::Serialize>(
    fm: &T,
    body: &str,
) -> Result<String> {
    Ok(format!("+++\n{}+++\n{body}", toml::to_string_pretty(fm)?))
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct FenceState {
    pub(crate) active: Option<(u8, usize)>,
}

impl FenceState {
    /// Feed one line and return `true` if this line is inside (or opens/closes) a CommonMark
    /// fenced code block (` ``` ` or `~~~`, >= 3 fence chars, up to 3 leading spaces).
    pub(crate) fn step(&mut self, line: &str) -> bool {
        let bytes = line.as_bytes();
        let mut indent = 0usize;
        while indent < bytes.len() && bytes[indent] == b' ' {
            indent += 1;
        }
        if indent <= 3 && indent < bytes.len() {
            let ch = bytes[indent];
            if ch == b'`' || ch == b'~' {
                let run = bytes[indent..].iter().take_while(|&&b| b == ch).count();
                if run >= 3 {
                    let after = &line[indent + run..];
                    match self.active {
                        None => {
                            if ch == b'~' || !after.contains('`') {
                                self.active = Some((ch, run));
                                return true;
                            }
                        }
                        Some((fch, flen))
                            if fch == ch && run >= flen && after.trim().is_empty() =>
                        {
                            self.active = None;
                            return true;
                        }
                        _ => {}
                    }
                }
            }
        }
        self.active.is_some()
    }

    pub(crate) fn is_open(&self) -> bool {
        self.active.is_some()
    }
}

/// Return true if `line` is a CommonMark top-level `## ` heading (at most 3 leading spaces).
pub(crate) fn is_h2_heading(line: &str) -> bool {
    let lead_ws = line.len() - line.trim_start().len();
    lead_ws <= 3 && line[lead_ws..].starts_with("## ")
}

/// Match a top-level `## <keyword>...` Markdown heading with an ASCII word boundary after the
/// keyword (allowing EOL, whitespace, `:`, `(`, `-`, etc., while rejecting `## Statements`).
/// Returns `(prefix_before_keyword, matched_keyword, suffix_after_keyword)`.
pub(crate) fn match_h2_keyword<'a>(
    line: &'a str,
    keywords: &[&str],
) -> Option<(&'a str, &'a str, &'a str)> {
    let lead_ws = line.len() - line.trim_start().len();
    if lead_ws > 3 {
        return None;
    }
    let rest = &line[lead_ws..];
    let after_hashes = rest.strip_prefix("## ")?;
    let ws_after = after_hashes.len() - after_hashes.trim_start().len();
    let title = &after_hashes[ws_after..];
    let prefix_len = lead_ws + 3 + ws_after;
    for &kw in keywords {
        if title.len() >= kw.len()
            && title.is_char_boundary(kw.len())
            && title[..kw.len()].eq_ignore_ascii_case(kw)
        {
            let suffix = &title[kw.len()..];
            let boundary_ok = suffix.is_empty()
                || suffix
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_');
            if boundary_ok {
                return Some((&line[..prefix_len], &title[..kw.len()], suffix));
            }
        }
    }
    None
}
