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

/// Walk `root` -> `sub_rel` component-by-component via `symlink_metadata`, rejecting any
/// symlinked or non-directory intermediate component so a symlinked workspace subdirectory
/// (e.g. `library/blobs -> /etc`) cannot escape `root`. Works under symlinked `TMPDIR` roots
/// and tolerates a non-existent tail directory.
pub(crate) fn verify_anchored_dir_chain(root: &Path, sub_rel: &str) -> Result<PathBuf> {
    let root_c = root
        .canonicalize()
        .with_context(|| format!("canonicalize root {}", root.display()))?;
    let sub_path = Path::new(sub_rel);
    if sub_path.is_absolute() {
        bail!("absolute sub-directory is not allowed: {sub_rel}");
    }
    let mut cur = root_c.clone();
    let mut missing_tail = false;
    for comp in sub_path.components() {
        let seg = match comp {
            Component::CurDir => continue,
            Component::Normal(seg) => seg,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("sub-directory escapes workspace root: {sub_rel}");
            }
        };
        cur.push(seg);
        if missing_tail {
            continue;
        }
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    bail!("symlinked directory is not allowed inside workspace: {sub_rel}");
                }
                if !meta.is_dir() {
                    bail!("expected directory inside workspace: {sub_rel}");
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
    if !cur.starts_with(&root_c) {
        bail!("sub-directory escapes workspace root: {sub_rel}");
    }
    Ok(cur)
}

/// Root-anchored `safe_join`: verifies the directory chain `root -> sub_rel` contains no symlinks
/// escaping `root`, then joins `rel` strictly confined within `sub_base`.
pub(crate) fn safe_join_anchored(root: &Path, sub_rel: &str, rel: &str) -> Result<PathBuf> {
    let sub_base = verify_anchored_dir_chain(root, sub_rel)?;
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
    let mut cur = sub_base.clone();
    let mut missing_tail = !sub_base.exists();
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
                    if !target_c.starts_with(&sub_base) {
                        bail!("symlink escapes confined directory `{sub_rel}`: {rel}");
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
    if !cur.starts_with(&sub_base) {
        bail!("path escapes confined directory `{sub_rel}`: {rel}");
    }
    Ok(cur)
}

/// Root-anchored `safe_join_strict_child`: verifies `root -> sub_rel` contains no symlinks and
/// confines `rel` strictly to a proper descendant of `sub_base`.
pub(crate) fn safe_join_strict_child_anchored(
    root: &Path,
    sub_rel: &str,
    rel: &str,
) -> Result<PathBuf> {
    let sub_base = verify_anchored_dir_chain(root, sub_rel)?;
    let target = safe_join_anchored(root, sub_rel, rel)?;
    if target == sub_base || !target.starts_with(&sub_base) {
        bail!("path `{rel}` must be strictly inside `{sub_rel}`");
    }
    Ok(target)
}

/// Read a non-symlink regular file up to `max_bytes`, failing closed on symlinks, directories,
/// or oversized files.
pub(crate) fn read_regular_file_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let md = fs::symlink_metadata(path).with_context(|| format!("stat {}", path.display()))?;
    if md.file_type().is_symlink() || !md.is_file() {
        bail!("refusing non-regular or symlinked file {}", path.display());
    }
    if md.len() > max_bytes {
        bail!(
            "file {} ({} bytes) exceeds {} byte limit",
            path.display(),
            md.len(),
            max_bytes
        );
    }
    let file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut buf = Vec::with_capacity(md.len().min(64 * 1024) as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)
        .with_context(|| format!("read {}", path.display()))?;
    if buf.len() as u64 > max_bytes {
        bail!("file {} exceeds {} byte limit", path.display(), max_bytes);
    }
    Ok(buf)
}

pub(crate) const MAX_FIGURE_BYTES: u64 = 5 * 1024 * 1024;
pub(crate) const MAX_WORKSPACE_TEXT_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// Find the byte offset of the closing `>` of an HTML/XML tag starting at `slice[0..]`, ignoring
/// `>` characters inside single- or double-quoted attribute values.
pub(crate) fn find_html_tag_end(slice: &str) -> Option<usize> {
    let bytes = slice.as_bytes();
    let mut quote: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'>' {
            return Some(i);
        }
    }
    None
}

/// Scan `.html` (or `.svg` `<style>`) source for external `http(s)://` or protocol-relative `//`
/// resource-loading constructs (`<script src=`, `<link href=`, `@import`, `fetch(`, `XMLHttpRequest`,
/// dynamic `import(`, static ES `import ... from`) across multi-line markup while ignoring XML
/// namespaces and literal URLs in prose/captions.
pub(crate) fn find_blocked_external_resource(html: &str) -> Option<(usize, String)> {
    let low = html.to_ascii_lowercase();
    if let Some(hit) = scan_html_tag_attr_url(html, &low, "<script", "src") {
        return Some(hit);
    }
    if let Some(hit) = scan_html_tag_attr_url(html, &low, "<link", "href") {
        return Some(hit);
    }
    if let Some(hit) = scan_keyword_external_url(html, &low, "@import") {
        return Some(hit);
    }
    for kw in ["fetch(", "import(", ".open("] {
        if let Some(hit) = scan_call_external_url(html, &low, kw) {
            return Some(hit);
        }
    }
    scan_es_module_from_url(html, &low)
}

fn line_number_at(s: &str, byte_idx: usize) -> usize {
    s.as_bytes()[..byte_idx.min(s.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

fn is_blocked_external_url(url: &str) -> bool {
    let u = url.trim().to_ascii_lowercase();
    if u.starts_with("http://www.w3.org/") || u.starts_with("https://www.w3.org/") {
        return false;
    }
    u.starts_with("https://")
        || u.starts_with("http://")
        || (u.starts_with("//") && u.len() > 2 && !u[2..].starts_with('/'))
}

fn read_attr_or_quoted_value(s: &str) -> Option<&str> {
    let t = s.trim_start();
    let first = t.as_bytes().first().copied()?;
    if first == b'"' || first == b'\'' || first == b'`' {
        let rest = &t[1..];
        let end = rest.find(first as char)?;
        Some(&rest[..end])
    } else {
        let end = t
            .find(|c: char| c.is_ascii_whitespace() || matches!(c, '>' | ')' | ';'))
            .unwrap_or(t.len());
        Some(&t[..end])
    }
}

fn scan_html_tag_attr_url(html: &str, low: &str, tag: &str, attr: &str) -> Option<(usize, String)> {
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find(tag) {
        let start = pos + rel;
        let after_tag = start + tag.len();
        let next_b = low.as_bytes().get(after_tag).copied().unwrap_or(b' ');
        pos = after_tag;
        if !(next_b.is_ascii_whitespace() || next_b == b'>' || next_b == b'/') {
            continue;
        }
        let Some(gt_rel) = find_html_tag_end(&low[after_tag..]) else {
            break;
        };
        let tag_end = after_tag + gt_rel;
        let tag_low = &low[after_tag..tag_end];
        let tag_orig = &html[after_tag..tag_end];
        let mut ap = 0usize;
        while let Some(ar) = tag_low[ap..].find(attr) {
            let a_idx = ap + ar;
            let prev_ok = a_idx == 0
                || tag_low.as_bytes()[a_idx - 1].is_ascii_whitespace()
                || matches!(tag_low.as_bytes()[a_idx - 1], b'/' | b'"' | b'\'');
            let after_attr = tag_orig[a_idx + attr.len()..].trim_start();
            ap = a_idx + attr.len();
            if prev_ok
                && let Some(after_eq) = after_attr.strip_prefix('=')
                && let Some(val) = read_attr_or_quoted_value(after_eq)
                && is_blocked_external_url(val)
            {
                return Some((line_number_at(html, start), val.trim().to_string()));
            }
        }
        pos = tag_end + 1;
    }
    None
}

fn scan_keyword_external_url(html: &str, low: &str, kw: &str) -> Option<(usize, String)> {
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find(kw) {
        let start = pos + rel;
        pos = start + kw.len();
        let after = html[pos..].trim_start();
        let after_url = if after.len() >= 4 && after.as_bytes()[..4].eq_ignore_ascii_case(b"url(") {
            &after[4..]
        } else {
            after
        };
        if let Some(val) = read_attr_or_quoted_value(after_url)
            && is_blocked_external_url(val)
        {
            return Some((line_number_at(html, start), val.trim().to_string()));
        }
    }
    None
}

fn scan_call_external_url(html: &str, low: &str, kw: &str) -> Option<(usize, String)> {
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find(kw) {
        let start = pos + rel;
        let prev_ok = start == 0
            || kw.starts_with('.')
            || !(low.as_bytes()[start - 1].is_ascii_alphanumeric()
                || low.as_bytes()[start - 1] == b'_');
        pos = start + kw.len();
        if !prev_ok {
            continue;
        }
        let mut window_end = (pos + 240).min(html.len());
        while window_end > pos && !html.is_char_boundary(window_end) {
            window_end -= 1;
        }
        let slice = &html[pos..window_end];
        let upto_close = slice.split(')').next().unwrap_or(slice);
        for (i, ch) in upto_close.char_indices() {
            if matches!(ch, '"' | '\'' | '`')
                && let Some(val) = read_attr_or_quoted_value(&upto_close[i..])
                && is_blocked_external_url(val)
            {
                return Some((line_number_at(html, start), val.trim().to_string()));
            }
        }
    }
    None
}

fn scan_es_module_from_url(html: &str, low: &str) -> Option<(usize, String)> {
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find("from") {
        let start = pos + rel;
        let prev_ok = start == 0 || low.as_bytes()[start - 1].is_ascii_whitespace();
        let after = start + 4;
        let next_ok = low
            .as_bytes()
            .get(after)
            .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'"' | b'\''));
        pos = after;
        if !(prev_ok && next_ok) {
            continue;
        }
        let line_start = html[..start].rfind('\n').map_or(0, |i| i + 1);
        if !low[line_start..start].contains("import") {
            continue;
        }
        let trimmed = html[after..].trim_start();
        if trimmed.starts_with(['"', '\''])
            && let Some(val) = read_attr_or_quoted_value(trimmed)
            && is_blocked_external_url(val)
        {
            return Some((line_number_at(html, start), val.trim().to_string()));
        }
    }
    None
}

fn scan_svg_tag_attrs(tag_body: &str) -> Option<String> {
    let bytes = tag_body.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && bytes[i] != b'='
            && bytes[i] != b'/'
        {
            i += 1;
        }
        let raw_name = &tag_body[name_start..i];
        let name_low = raw_name.to_ascii_lowercase();
        let local_attr = name_low
            .rsplit_once(':')
            .map_or(name_low.as_str(), |(_, l)| l);
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            if local_attr.starts_with("on")
                && local_attr.len() > 2
                && local_attr.bytes().all(|b| b.is_ascii_alphabetic())
            {
                return Some(format!("inline event handler attribute `{raw_name}`"));
            }
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let val_slice = if i < bytes.len() && matches!(bytes[i], b'"' | b'\'') {
                let q = bytes[i];
                i += 1;
                let vs = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let val = &tag_body[vs..i];
                if i < bytes.len() {
                    i += 1;
                }
                val
            } else {
                let vs = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                &tag_body[vs..i]
            };
            let is_xmlns = name_low == "xmlns" || name_low.starts_with("xmlns:");
            if !is_xmlns {
                let compact: String = val_slice
                    .chars()
                    .filter(|c| !c.is_control() && !c.is_whitespace())
                    .collect::<String>()
                    .to_ascii_lowercase();
                if compact.contains("&#") {
                    return Some(format!(
                        "XML character reference inside attribute `{raw_name}`"
                    ));
                }
                if compact.contains("javascript:")
                    || compact.contains("vbscript:")
                    || compact.contains("data:text/html")
                    || compact.contains("data:image/svg")
                {
                    return Some(format!("active URI scheme in attribute `{raw_name}`"));
                }
                if is_blocked_external_url(val_slice)
                    || compact.contains("url(http://")
                    || compact.contains("url(https://")
                    || compact.contains("url(//")
                {
                    return Some(format!("external resource URL in attribute `{raw_name}`"));
                }
            }
        }
    }
    None
}

/// Strictly scan an `.svg` file before copying into static HTML export (where it may be opened
/// top-level without a server `Content-Security-Policy: sandbox` header). Rejects active scripts,
/// SMIL animation/attribute mutators, `foreignObject`, event handlers, entity-obfuscated URIs,
/// XML stylesheets, and external network fetches.
pub(crate) fn find_unsafe_static_svg(svg: &str) -> Option<String> {
    if let Some((line, url)) = find_blocked_external_resource(svg) {
        return Some(format!("external resource `{url}` at line {line}"));
    }
    let bytes = svg.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let Some(rel) = svg[i..].find('<') else {
            break;
        };
        let lt = i + rel;
        let rest = &svg[lt + 1..];
        if rest.starts_with("!--") {
            match rest.find("-->") {
                Some(end) => {
                    i = lt + 1 + end + 3;
                    continue;
                }
                None => return Some("unterminated XML comment".into()),
            }
        }
        if rest.starts_with("![CDATA[") {
            match rest.find("]]>") {
                Some(end) => {
                    i = lt + 1 + end + 3;
                    continue;
                }
                None => return Some("unterminated CDATA section".into()),
            }
        }
        if rest.starts_with('?') {
            let pi_low = rest.to_ascii_lowercase();
            if pi_low.starts_with("?xml-stylesheet") {
                return Some("`<?xml-stylesheet?>` processing instruction".into());
            }
            match rest.find("?>") {
                Some(end) => {
                    i = lt + 1 + end + 2;
                    continue;
                }
                None => return Some("unterminated processing instruction".into()),
            }
        }
        if rest.starts_with('!') {
            let Some(end) = find_html_tag_end(rest) else {
                return Some("unterminated XML declaration".into());
            };
            let decl = &rest[..end];
            let decl_low = decl.to_ascii_lowercase();
            if decl_low.starts_with("!entity") || decl_low.contains("<!entity") {
                return Some("`<!ENTITY>` declaration".into());
            }
            if decl.contains('[') {
                return Some("XML internal DTD subset".into());
            }
            if !decl_low.starts_with("!doctype") {
                return Some("disallowed XML `<!` declaration".into());
            }
            if decl_low.contains("system") || find_blocked_external_resource(decl).is_some() {
                return Some("external DTD declaration".into());
            }
            i = lt + 1 + end + 1;
            continue;
        }
        let Some(gt_rel) = find_html_tag_end(rest) else {
            return Some("unterminated SVG tag".into());
        };
        let tag_inner = &rest[..gt_rel];
        i = lt + 1 + gt_rel + 1;
        let trimmed = tag_inner.trim_start();
        if trimmed.starts_with('/') {
            continue;
        }
        let name_end = trimmed
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .unwrap_or(trimmed.len());
        let raw_tag = &trimmed[..name_end];
        let tag_low = raw_tag.to_ascii_lowercase();
        let local_tag = tag_low
            .rsplit_once(':')
            .map_or(tag_low.as_str(), |(_, l)| l);
        if matches!(
            local_tag,
            "script"
                | "foreignobject"
                | "animate"
                | "animatemotion"
                | "animatetransform"
                | "set"
                | "handler"
                | "listener"
                | "iframe"
                | "object"
                | "embed"
        ) {
            return Some(format!("disallowed active SVG element `<{raw_tag}>`"));
        }
        if let Some(reason) = scan_svg_tag_attrs(&trimmed[name_end..]) {
            return Some(reason);
        }
    }
    None
}

/// Check whether `path` is a regular executable file (checking Unix `+x` bits).
pub fn is_executable_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(path).is_ok_and(|md| (md.permissions().mode() & 0o111) != 0)
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Lexically normalize `.` and `..` path components without dereferencing symlinks
/// (preserving virtualenv symlink paths such as `<ws>/.venv/bin/python` for `argv[0]`).
pub fn lexical_clean_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(out.components().next_back(), Some(Component::Normal(_))) {
                    out.pop();
                } else if !out.has_root() {
                    out.push("..");
                }
            }
            Component::Normal(seg) => out.push(seg),
        }
    }
    out
}

/// Locate an executable binary on `PATH` (or at an absolute path) without spawning a shell.
pub fn find_executable(bin: &str) -> Option<PathBuf> {
    let bin_path = Path::new(bin);
    if bin_path.is_absolute() {
        return is_executable_file(bin_path).then(|| bin_path.to_path_buf());
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(bin);
        if is_executable_file(&cand) {
            return Some(cand);
        }
    }
    None
}

/// Resolve an executable command: bare names are searched on `PATH`, absolute paths are verified
/// directly, and relative paths (`./...`, `scripts/...`) are searched against `search_dirs` in
/// order while preserving symlinks.
pub fn resolve_executable_in_dirs(bin: &str, search_dirs: &[&Path]) -> Option<PathBuf> {
    let trimmed = bin.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.contains('/') && !trimmed.contains('\\') {
        return find_executable(trimmed);
    }
    let bin_path = Path::new(trimmed);
    if bin_path.is_absolute() {
        return is_executable_file(bin_path).then(|| bin_path.to_path_buf());
    }
    for dir in search_dirs {
        let cand = lexical_clean_path(&dir.join(bin_path));
        if is_executable_file(&cand) {
            return Some(cand);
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

/// Valid `[symbols.<key>]` identifier in `conventions.toml`: allows mixed-case TeX macro stems
/// (e.g. `Sht`, `cO`, `FrobX`) as well as traditional lowercase slugs (`frob_x`, `g-grp`).
pub fn is_valid_convention_key(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        && !s.starts_with('-')
}

/// Valid `[defaults]` key in `conventions.toml` / `library/index.toml`: bare `snake_case`
/// (e.g. `frobenius`, `derived_functors`) or single-dot namespaced `<domain>.<key>`
/// (e.g. `pde.fourier_norm`, `gr.metric_signature`).
pub fn is_valid_default_key(s: &str) -> bool {
    if s.is_empty() || s.len() > 64 {
        return false;
    }
    let valid_seg = |seg: &str| -> bool {
        !seg.is_empty()
            && seg.bytes().next().is_some_and(|b| b.is_ascii_lowercase())
            && seg
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    };
    match s.split_once('.') {
        Some((dom, rest)) => !rest.contains('.') && valid_seg(dom) && valid_seg(rest),
        None => valid_seg(s),
    }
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
    strip_frontmatter_block_inner(norm, true)
}

/// Strip a leading `+++` TOML frontmatter block ONLY (never treating Markdown `---` horizontal
/// rules as frontmatter). Used for Lab trails and freeform notes.
pub fn strip_plus_frontmatter_block(
    norm: &str,
) -> std::result::Result<Option<(&str, &str, usize)>, &'static str> {
    strip_frontmatter_block_inner(norm, false)
}

fn strip_frontmatter_block_inner(
    norm: &str,
    allow_dashes: bool,
) -> std::result::Result<Option<(&str, &str, usize)>, &'static str> {
    let mut lines = norm.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return Ok(None);
    };
    let delim = match first.trim() {
        "+++" => "+++",
        "---" if allow_dashes => "---",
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_blocked_external_resource_respects_quoted_gt_in_tag_attrs() {
        let html = r#"<!doctype html><html><body><script data-x=">" src="https://evil.example/x.js"></script></body></html>"#;
        let hit = find_blocked_external_resource(html)
            .expect("must detect external script after quoted > in attribute");
        assert_eq!(hit.1, "https://evil.example/x.js");

        // HTML5 attribute delimiters (`/`, `"`, `'`) and mixed-case CSS `Url(...)`.
        for (label, payload) in [
            (
                "slash sep",
                r#"<script/src="https://evil.example/a.js"></script>"#,
            ),
            (
                "adjacent attr",
                r#"<script data-a="1"src="https://evil.example/b.js"></script>"#,
            ),
            (
                "mixed-case css url",
                r#"<style>@import Url("https://evil.example/c.css");</style>"#,
            ),
        ] {
            assert!(
                find_blocked_external_resource(payload).is_some(),
                "must detect external resource for `{label}`"
            );
        }

        // Multi-byte UTF-8 across the 240-byte scan window must never panic.
        let utf8_math = format!("fetch(a{})", "α".repeat(130));
        assert_eq!(find_blocked_external_resource(&utf8_math), None);
    }

    #[test]
    fn find_unsafe_static_svg_rejects_active_constructs_and_allows_static_plot() {
        let safe = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100"><rect x="0" y="0" width="50" height="50" fill="#224466"/><text x="10" y="20">x &lt; y</text></svg>"##;
        assert_eq!(find_unsafe_static_svg(safe), None);

        for (label, bad) in [
            (
                "namespaced script",
                r#"<svg xmlns:x="http://www.w3.org/2000/svg"><x:script>alert(1)</x:script></svg>"#,
            ),
            ("spaced event handler", r#"<svg onload = "alert(1)"></svg>"#),
            (
                "entity obfuscated uri",
                r#"<svg><a href="&#x6a;avascript:alert(1)">x</a></svg>"#,
            ),
            (
                "smil animate",
                r#"<svg><animate attributeName="href" to="javascript:alert(1)"/></svg>"#,
            ),
            (
                "xml stylesheet pi",
                r#"<?xml-stylesheet type="text/xsl" href="https://evil.example/a.xsl"?><svg/>"#,
            ),
            (
                "external image href",
                r#"<svg><image href="https://evil.example/p.png"/></svg>"#,
            ),
            (
                "foreignObject",
                r#"<svg><foreignObject><div>hi</div></foreignObject></svg>"#,
            ),
            (
                "internal dtd entity",
                r#"<!DOCTYPE svg [ <!ENTITY x "<script xmlns='http://www.w3.org/2000/svg'>alert(1)</script>"> ]><svg xmlns="http://www.w3.org/2000/svg">&x;</svg>"#,
            ),
            (
                "external dtd system",
                r#"<!DOCTYPE svg SYSTEM "https://evil.example/x.dtd"><svg/>"#,
            ),
        ] {
            assert!(
                find_unsafe_static_svg(bad).is_some(),
                "expected `{label}` SVG to be rejected"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn safe_join_anchored_allows_symlinked_root_but_rejects_symlinked_intermediate() {
        use std::os::unix::fs::symlink;
        let outer = tempfile::tempdir().unwrap();
        let real_root = outer.path().join("real-ws");
        fs::create_dir_all(real_root.join("threads/t1/notes")).unwrap();
        let link_root = outer.path().join("link-ws");
        symlink(&real_root, &link_root).unwrap();

        let outside = outer.path().join("outside");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("secret.svg"), b"<svg/>").unwrap();
        symlink(&outside, real_root.join("threads/t1/notes/figures")).unwrap();

        // Symlinked root itself works for clean subdirs.
        let ok = safe_join_anchored(&link_root, "threads/t1/notes", "scratch.md").unwrap();
        assert!(ok.ends_with("threads/t1/notes/scratch.md"));

        // Symlinked intermediate `figures` dir under symlinked root must be rejected.
        let err = safe_join_anchored(&link_root, "threads/t1/notes/figures", "secret.svg")
            .expect_err("symlinked intermediate dir must be rejected");
        assert!(
            err.to_string().contains("symlink"),
            "unexpected error: {err}"
        );
    }
}
