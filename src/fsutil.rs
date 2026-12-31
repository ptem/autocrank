//! Pure filesystem, hashing, slug, frontmatter, and Markdown-fence primitives.
//!
//! Leaf module: zero imports from any other `crate::*` module.

use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

/// Canonicalize text by normalizing CRLF and collapsing all whitespace runs (including
/// newlines) to single spaces so minor re-wrapping does not churn hashes.
/// Callers hashing line-comment-sensitive languages (e.g. external `.tex`/`.typ` `proof_file`
/// fragments) must mask comments before calling this helper.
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

/// Normalize trailing slashes and verify that an output path (e.g. CLI `--out ./pages/` or
/// `./link/sub`) has no symlink leaf or intermediate symlink component. For relative paths, walks
/// every component starting from `cwd` (never flagging OS symlinks above `cwd` such as macOS
/// `/var -> /private/var`). For absolute paths, normalizes trailing slashes via `Path::components`
/// and checks the leaf plus any components below `cwd` or `temp_dir()`.
pub(crate) fn reject_symlink_out_path(path: &Path, label: &str) -> Result<()> {
    let normalized: PathBuf = path.components().collect();
    if normalized.as_os_str().is_empty() {
        bail!("empty {label} path");
    }
    if !normalized.is_absolute() {
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let mut cur = cwd;
        for comp in normalized.components() {
            match comp {
                Component::CurDir => {}
                Component::Normal(seg) => {
                    cur.push(seg);
                    if let Ok(md) = fs::symlink_metadata(&cur)
                        && md.file_type().is_symlink()
                    {
                        bail!("refusing symlinked {label} path: {}", cur.display());
                    }
                }
                Component::ParentDir => {
                    cur.pop();
                }
                Component::RootDir | Component::Prefix(_) => {}
            }
        }
        return Ok(());
    }
    if let Ok(md) = fs::symlink_metadata(&normalized)
        && md.file_type().is_symlink()
    {
        bail!("refusing symlinked {label} path: {}", normalized.display());
    }
    let mut bases = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        bases.push(cwd.clone());
        if let Ok(c) = cwd.canonicalize()
            && !bases.contains(&c)
        {
            bases.push(c);
        }
    }
    let tmp = std::env::temp_dir();
    if !bases.contains(&tmp) {
        bases.push(tmp.clone());
    }
    if let Ok(tc) = tmp.canonicalize()
        && !bases.contains(&tc)
    {
        bases.push(tc);
    }
    for base in bases {
        if let Ok(rel) = normalized.strip_prefix(&base) {
            let mut cur = base;
            for comp in rel.components() {
                match comp {
                    Component::CurDir => {}
                    Component::Normal(seg) => {
                        cur.push(seg);
                        if let Ok(md) = fs::symlink_metadata(&cur)
                            && md.file_type().is_symlink()
                        {
                            bail!("refusing symlinked {label} path: {}", cur.display());
                        }
                    }
                    Component::ParentDir => {
                        cur.pop();
                    }
                    Component::RootDir | Component::Prefix(_) => {}
                }
            }
            break;
        }
    }
    Ok(())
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
                    bail!("refusing symlink inside `{sub_rel}`: {rel}");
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
/// inode swaps between stat and open, or oversized files.
pub(crate) fn read_regular_file_bounded(path: &Path, max_bytes: u64) -> Result<Vec<u8>> {
    use std::io::Read;
    let pre_md = fs::symlink_metadata(path).with_context(|| format!("stat {}", path.display()))?;
    if pre_md.file_type().is_symlink() || !pre_md.is_file() {
        bail!("refusing non-regular or symlinked file {}", path.display());
    }
    if pre_md.len() > max_bytes {
        bail!(
            "file {} ({} bytes) exceeds {} byte limit",
            path.display(),
            pre_md.len(),
            max_bytes
        );
    }
    let file = fs::File::open(path).with_context(|| format!("open {}", path.display()))?;
    let post_md = file
        .metadata()
        .with_context(|| format!("fstat {}", path.display()))?;
    if !post_md.is_file() {
        bail!("refusing non-regular file after open {}", path.display());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if pre_md.dev() != post_md.dev() || pre_md.ino() != post_md.ino() {
            bail!(
                "file {} changed identity between stat and open (possible symlink race)",
                path.display()
            );
        }
    }
    let mut buf = Vec::with_capacity(post_md.len().min(64 * 1024) as usize);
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

/// Find the byte offset of the closing `>` of an HTML/XML tag starting at `slice[0..]`, following
/// HTML5 attribute tokenization (WHATWG HTML §13.2.5.32-38): distinguishes tag name,
/// before-attribute-name (where `=` starts an attribute name rather than opening a quote),
/// attribute name, after-attribute-name, before-attribute-value, unquoted value, and quoted value.
pub(crate) fn find_html_tag_end(slice: &str) -> Option<usize> {
    #[derive(Clone, Copy)]
    enum State {
        TagName,
        BeforeAttrName,
        AttrName,
        AfterAttrName,
        BeforeAttrVal,
        UnquotedVal,
        Quoted(u8),
    }
    let mut state = State::TagName;
    for (i, &b) in slice.as_bytes().iter().enumerate() {
        match state {
            State::TagName => match b {
                b'>' => return Some(i),
                b'/' => state = State::BeforeAttrName,
                b if b.is_ascii_whitespace() => state = State::BeforeAttrName,
                _ => {}
            },
            State::BeforeAttrName => match b {
                b'>' => return Some(i),
                b'/' => {}
                b if b.is_ascii_whitespace() => {}
                _ => state = State::AttrName,
            },
            State::AttrName => match b {
                b'>' => return Some(i),
                b'=' => state = State::BeforeAttrVal,
                b'/' => state = State::BeforeAttrName,
                b if b.is_ascii_whitespace() => state = State::AfterAttrName,
                _ => {}
            },
            State::AfterAttrName => match b {
                b'>' => return Some(i),
                b'=' => state = State::BeforeAttrVal,
                b'/' => state = State::BeforeAttrName,
                b if b.is_ascii_whitespace() => {}
                _ => state = State::AttrName,
            },
            State::BeforeAttrVal => match b {
                b'>' => return Some(i),
                b'"' | b'\'' => state = State::Quoted(b),
                b if b.is_ascii_whitespace() => {}
                _ => state = State::UnquotedVal,
            },
            State::UnquotedVal => match b {
                b'>' => return Some(i),
                b if b.is_ascii_whitespace() => state = State::BeforeAttrName,
                _ => {}
            },
            State::Quoted(q) => {
                if b == q {
                    state = State::BeforeAttrName;
                }
            }
        }
    }
    None
}

/// Locate the byte offset immediately past the end of an HTML comment whose `<!--` prefix has
/// already been stripped, recognizing both `-->` and HTML5's `--!>` (plus abrupt `<!-->` / `<!--->`).
fn find_html_comment_end(after_open: &str) -> usize {
    if after_open.starts_with('>') {
        return 1;
    }
    if after_open.starts_with("->") {
        return 2;
    }
    let bytes = after_open.as_bytes();
    let mut i = 0usize;
    while i + 2 < bytes.len() {
        if bytes[i] == b'-' && bytes[i + 1] == b'-' {
            if bytes[i + 2] == b'>' {
                return i + 3;
            }
            if bytes[i + 2] == b'!' && bytes.get(i + 3) == Some(&b'>') {
                return i + 4;
            }
        }
        i += 1;
    }
    after_open.len()
}

/// Scan `.html` (or `.svg` `<style>`) source for external `http(s)://`, `ws(s)://`, or
/// protocol-relative `//` resource-loading constructs across markup, CSS, and JS while stripping
/// HTML comments and JS comments inside `<script>` blocks and ignoring literal prose URLs.
pub(crate) fn find_blocked_external_resource(html: &str) -> Option<(usize, String)> {
    if let Some(hit) = scan_html_tags_external(html) {
        return Some(hit);
    }
    let scrubbed = strip_script_js_comments(html);
    let low = scrubbed.to_ascii_lowercase();
    if let Some(hit) = scan_keyword_external_url(&scrubbed, &low, "@import") {
        return Some(hit);
    }
    if let Some(hit) = scan_css_url_external(&scrubbed, &low) {
        return Some(hit);
    }
    for kw in [
        "fetch(",
        "import(",
        ".open(",
        "sendbeacon(",
        "websocket(",
        "eventsource(",
        "worker(",
        "sharedworker(",
        "importscripts(",
        "image-set(",
    ] {
        if let Some(hit) = scan_call_external_url(&scrubbed, &low, kw) {
            return Some(hit);
        }
    }
    if let Some(hit) = scan_js_location_navigation(&scrubbed, &low) {
        return Some(hit);
    }
    scan_es_module_from_url(&scrubbed, &low)
}

fn find_raw_close_tag(low: &str, from: usize, close_tag: &str) -> Option<usize> {
    let mut pos = from;
    while let Some(rel) = low[pos..].find(close_tag) {
        let idx = pos + rel;
        let after = idx + close_tag.len();
        if low
            .as_bytes()
            .get(after)
            .is_none_or(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/'))
        {
            return Some(idx);
        }
        pos = after;
    }
    None
}

/// Replace `//...` and `/*...*/` JS comments inside `<script>...</script>` blocks with ASCII
/// spaces while preserving string/template literals and `\n` bytes so line numbers stay exact.
fn strip_script_js_comments(html: &str) -> String {
    let low = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut pos = 0usize;
    while pos < html.len() {
        let Some(rel) = html[pos..].find('<') else {
            out.push_str(&html[pos..]);
            break;
        };
        let lt = pos + rel;
        out.push_str(&html[pos..lt]);
        let rest_low = &low[lt..];
        if rest_low.starts_with("<!--") {
            let end = lt + 4 + find_html_comment_end(&html[lt + 4..]);
            out.push_str(&html[lt..end]);
            pos = end;
            continue;
        }
        if rest_low.starts_with("<script")
            && rest_low
                .as_bytes()
                .get(7)
                .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'>' | b'/'))
            && let Some(gt_rel) = find_html_tag_end(&html[lt + 1..])
        {
            let body_start = lt + 1 + gt_rel + 1;
            out.push_str(&html[lt..body_start]);
            let body_end = find_raw_close_tag(&low, body_start, "</script").unwrap_or(html.len());
            strip_js_comments_preserving_newlines(&html[body_start..body_end], &mut out);
            pos = body_end;
            continue;
        }
        out.push('<');
        pos = lt + 1;
    }
    out
}

fn is_js_regex_prefix_keyword(ident: &str) -> bool {
    matches!(
        ident,
        "return"
            | "case"
            | "throw"
            | "in"
            | "instanceof"
            | "typeof"
            | "void"
            | "delete"
            | "new"
            | "do"
            | "else"
            | "yield"
            | "await"
            | "of"
    )
}

fn copy_js_regex_literal(js: &str, start: usize, out: &mut String) -> usize {
    let bytes = js.as_bytes();
    out.push('/');
    let mut i = start + 1;
    let mut escaped = false;
    let mut in_class = false;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\n' || b == b'\r' {
            break;
        }
        let ch = js[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
        if escaped {
            escaped = false;
            continue;
        }
        if b == b'\\' {
            escaped = true;
        } else if b == b'[' {
            in_class = true;
        } else if b == b']' && in_class {
            in_class = false;
        } else if b == b'/' && !in_class {
            break;
        }
    }
    i
}

fn strip_js_comments_preserving_newlines(js: &str, out: &mut String) {
    let bytes = js.as_bytes();
    let mut i = 0usize;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut regex_allowed = true;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            let ch = js[i..].chars().next().unwrap_or(' ');
            out.push(ch);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
                regex_allowed = false;
            }
            i += ch.len_utf8();
            continue;
        }
        if matches!(b, b'"' | b'\'' | b'`') {
            quote = Some(b);
            out.push(b as char);
            i += 1;
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'/') {
            while i < bytes.len() && bytes[i] != b'\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        if b == b'/' && bytes.get(i + 1) == Some(&b'*') {
            out.push_str("  ");
            i += 2;
            while i < bytes.len() {
                if bytes[i] == b'*' && bytes.get(i + 1) == Some(&b'/') {
                    out.push_str("  ");
                    i += 2;
                    break;
                }
                if bytes[i] == b'\n' {
                    out.push('\n');
                    i += 1;
                } else {
                    let ch_len = js[i..].chars().next().map_or(1, char::len_utf8);
                    out.push(' ');
                    i += ch_len;
                }
            }
            continue;
        }
        if b == b'/' && regex_allowed {
            i = copy_js_regex_literal(js, i, out);
            regex_allowed = false;
            continue;
        }
        if b.is_ascii_alphabetic() || b == b'_' || b == b'$' {
            let start = i;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'$')
            {
                i += 1;
            }
            let ident = &js[start..i];
            out.push_str(ident);
            regex_allowed = is_js_regex_prefix_keyword(ident);
            continue;
        }
        if b.is_ascii_digit() {
            out.push(b as char);
            regex_allowed = false;
            i += 1;
            continue;
        }
        if !b.is_ascii_whitespace() {
            regex_allowed = !matches!(b, b')' | b']');
        }
        let ch = js[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
}

fn scan_srcset_external(val: &str) -> Option<String> {
    for token in val.split_ascii_whitespace() {
        let trimmed = token.trim_matches(',');
        if is_blocked_external_url(trimmed) {
            return Some(trimmed.to_string());
        }
        if token.contains(',') {
            for part in token.split(',') {
                let p = part.trim();
                if is_blocked_external_url(p) {
                    return Some(p.to_string());
                }
            }
        }
    }
    None
}

fn scan_meta_refresh_external(content: &str) -> Option<String> {
    let sep = content.find([';', ','])?;
    let mut rest = content[sep + 1..].trim_start();
    if rest.len() >= 3 && rest[..3].eq_ignore_ascii_case("url") {
        let after_url = rest[3..].trim_start();
        if let Some(after_eq) = after_url.strip_prefix('=') {
            rest = after_eq.trim_start();
        }
    }
    let val = read_attr_or_quoted_value(rest)?;
    is_blocked_external_url(val).then(|| val.trim().to_string())
}

fn parse_html_tag_attrs(tag_body: &str) -> Vec<(String, String)> {
    let bytes = tag_body.as_bytes();
    let mut i = 0usize;
    let mut out = Vec::new();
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
        let name_low = tag_body[name_start..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < bytes.len() && bytes[i] == b'=' {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let val = if i < bytes.len() && matches!(bytes[i], b'"' | b'\'') {
                let q = bytes[i];
                i += 1;
                let vs = i;
                while i < bytes.len() && bytes[i] != q {
                    i += 1;
                }
                let s = &tag_body[vs..i];
                if i < bytes.len() {
                    i += 1;
                }
                s
            } else {
                let vs = i;
                while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                &tag_body[vs..i]
            };
            out.push((name_low, val.to_string()));
        }
    }
    out
}

fn check_html_tag_external(tag_low: &str, tag_body: &str) -> Option<String> {
    let is_target = matches!(
        tag_low,
        "script"
            | "link"
            | "img"
            | "iframe"
            | "image"
            | "audio"
            | "video"
            | "source"
            | "object"
            | "embed"
            | "meta"
    );
    if !is_target {
        return None;
    }
    let attrs = parse_html_tag_attrs(tag_body);
    if tag_low == "meta" {
        let is_refresh = attrs
            .iter()
            .any(|(k, v)| k == "http-equiv" && v.trim().eq_ignore_ascii_case("refresh"));
        if is_refresh {
            for (k, v) in &attrs {
                if k == "content"
                    && let Some(u) = scan_meta_refresh_external(v)
                {
                    return Some(u);
                }
            }
        }
        return None;
    }
    for (k, v) in &attrs {
        let check_single = match tag_low {
            "script" | "iframe" | "audio" | "embed" => k == "src",
            "link" => k == "href",
            "img" | "source" => k == "src",
            "video" => k == "src" || k == "poster",
            "object" => k == "data",
            "image" => k == "href" || k == "xlink:href",
            _ => false,
        };
        if check_single && is_blocked_external_url(v) {
            return Some(v.trim().to_string());
        }
        if matches!(tag_low, "img" | "source")
            && k == "srcset"
            && let Some(u) = scan_srcset_external(v)
        {
            return Some(u);
        }
    }
    None
}

fn scan_html_tags_external(html: &str) -> Option<(usize, String)> {
    let low = html.to_ascii_lowercase();
    let mut pos = 0usize;
    while pos < html.len() {
        let Some(rel) = html[pos..].find('<') else {
            break;
        };
        let lt = pos + rel;
        let rest = &html[lt + 1..];
        if let Some(after_open) = rest.strip_prefix("!--") {
            pos = lt + 4 + find_html_comment_end(after_open);
            continue;
        }
        let Some(first_b) = rest.as_bytes().first().copied() else {
            break;
        };
        if !first_b.is_ascii_alphabetic() {
            pos = lt + 1;
            continue;
        }
        let Some(gt_rel) = find_html_tag_end(rest) else {
            pos = lt + 1;
            continue;
        };
        let tag_inner = &rest[..gt_rel];
        let name_end = tag_inner
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .unwrap_or(tag_inner.len());
        let tag_low = tag_inner[..name_end].to_ascii_lowercase();
        let tag_body = &tag_inner[name_end..];
        if let Some(url) = check_html_tag_external(&tag_low, tag_body) {
            return Some((line_number_at(html, lt), url));
        }
        let after_gt = lt + 1 + gt_rel + 1;
        if tag_low == "script" {
            pos = find_raw_close_tag(&low, after_gt, "</script").unwrap_or(html.len());
        } else if tag_low == "style" {
            pos = find_raw_close_tag(&low, after_gt, "</style").unwrap_or(html.len());
        } else {
            pos = after_gt;
        }
    }
    None
}

fn scan_js_location_navigation(js: &str, low: &str) -> Option<(usize, String)> {
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find("location") {
        let start = pos + rel;
        let after = start + "location".len();
        let prev_ok = start == 0
            || !(low.as_bytes()[start - 1].is_ascii_alphanumeric()
                || matches!(low.as_bytes()[start - 1], b'_' | b'$'));
        let next_ok = low
            .as_bytes()
            .get(after)
            .is_none_or(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$')));
        pos = after;
        if !(prev_ok && next_ok) {
            continue;
        }
        let tail_orig = &js[after..];
        let tail_low = &low[after..];
        let ws = tail_low.len() - tail_low.trim_start().len();
        let rest_orig = &tail_orig[ws..];
        let rest_low = &tail_low[ws..];

        // Case 1: `location = "https://..."`
        if let Some(after_eq) = rest_orig.strip_prefix('=')
            && !after_eq.starts_with('=')
            && let Some(val) = read_attr_or_quoted_value(after_eq)
            && is_blocked_external_url(val)
        {
            return Some((line_number_at(js, start), val.trim().to_string()));
        }
        // Case 2: `location.href = "..."`, `location.assign("...")`, `location.replace("...")`
        if let Some(after_dot_low) = rest_low.strip_prefix('.') {
            let dot_ws = after_dot_low.len() - after_dot_low.trim_start().len();
            let prop_low = &after_dot_low[dot_ws..];
            let prop_orig = &rest_orig[1 + dot_ws..];
            if let Some(url) = match_location_prop_nav(prop_orig, prop_low) {
                return Some((line_number_at(js, start), url));
            }
        }
        // Case 3: `location["href"] = "..."` / `location['href'] = "..."`
        if let Some(after_br_low) = rest_low.strip_prefix('[') {
            let br_trim = after_br_low.trim_start();
            let br_off = rest_low.len() - br_trim.len();
            let prop_hit = br_trim
                .strip_prefix("\"href\"")
                .or_else(|| br_trim.strip_prefix("'href'"));
            if let Some(after_key) = prop_hit
                && let Some(after_close) = after_key.trim_start().strip_prefix(']')
            {
                let consumed = br_off + (br_trim.len() - after_close.len());
                let after_close_orig = rest_orig[consumed..].trim_start();
                if let Some(after_eq) = after_close_orig.strip_prefix('=')
                    && !after_eq.starts_with('=')
                    && let Some(val) = read_attr_or_quoted_value(after_eq)
                    && is_blocked_external_url(val)
                {
                    return Some((line_number_at(js, start), val.trim().to_string()));
                }
            }
        }
    }
    None
}

fn match_location_prop_nav(prop_orig: &str, prop_low: &str) -> Option<String> {
    if let Some(after_href) = prop_low.strip_prefix("href")
        && after_href
            .as_bytes()
            .first()
            .is_none_or(|b| !(b.is_ascii_alphanumeric() || matches!(b, b'_' | b'$')))
    {
        let tail = prop_orig[4..].trim_start();
        if let Some(after_eq) = tail.strip_prefix('=')
            && !after_eq.starts_with('=')
            && let Some(val) = read_attr_or_quoted_value(after_eq)
            && is_blocked_external_url(val)
        {
            return Some(val.trim().to_string());
        }
    }
    for meth in ["assign", "replace"] {
        if let Some(after_m) = prop_low.strip_prefix(meth) {
            let trimmed_low = after_m.trim_start();
            if trimmed_low.starts_with('(') {
                let paren_off = meth.len() + (after_m.len() - trimmed_low.len()) + 1;
                let mut window_end = (paren_off + 240).min(prop_orig.len());
                while window_end > paren_off && !prop_orig.is_char_boundary(window_end) {
                    window_end -= 1;
                }
                let slice = &prop_orig[paren_off..window_end];
                let upto_close = slice.split(')').next().unwrap_or(slice);
                for (i, ch) in upto_close.char_indices() {
                    if matches!(ch, '"' | '\'' | '`')
                        && let Some(val) = read_attr_or_quoted_value(&upto_close[i..])
                        && is_blocked_external_url(val)
                    {
                        return Some(val.trim().to_string());
                    }
                }
            }
        }
    }
    None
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
    u.starts_with("https://")
        || u.starts_with("http://")
        || u.starts_with("wss://")
        || u.starts_with("ws://")
        || (u.starts_with("//") && u.len() > 2 && !u[2..].starts_with('/'))
}

fn preceded_by_js_new(low: &str, start: usize) -> bool {
    let before = low[..start].trim_end();
    let Some(prefix) = before.strip_suffix("new") else {
        return false;
    };
    prefix.is_empty()
        || !(prefix.as_bytes()[prefix.len() - 1].is_ascii_alphanumeric()
            || matches!(prefix.as_bytes()[prefix.len() - 1], b'_' | b'$'))
}

fn scan_css_url_external(html: &str, low: &str) -> Option<(usize, String)> {
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find("url(") {
        let start = pos + rel;
        let prev_ok = start == 0
            || !(low.as_bytes()[start - 1].is_ascii_alphanumeric()
                || matches!(low.as_bytes()[start - 1], b'_' | b'-'));
        pos = start + 4;
        if !prev_ok || preceded_by_js_new(low, start) {
            continue;
        }
        if let Some(val) = read_attr_or_quoted_value(&html[pos..])
            && is_blocked_external_url(val)
        {
            return Some((line_number_at(html, start), val.trim().to_string()));
        }
    }
    None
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
        let prev_ok = start == 0
            || low.as_bytes()[start - 1].is_ascii_whitespace()
            || matches!(low.as_bytes()[start - 1], b'}' | b'*');
        let after = start + 4;
        let next_ok = low
            .as_bytes()
            .get(after)
            .is_some_and(|b| b.is_ascii_whitespace() || matches!(b, b'"' | b'\''));
        pos = after;
        if !(prev_ok && next_ok) {
            continue;
        }
        let mut win_start = start.saturating_sub(2048);
        while win_start < start && !low.is_char_boundary(win_start) {
            win_start += 1;
        }
        let ctx_full = &low[win_start..start];
        let ctx = ctx_full.rsplit_once(';').map_or(ctx_full, |(_, tail)| tail);
        let ctx = ctx.rsplit_once("<script").map_or(ctx, |(_, tail)| tail);
        if !contains_js_keyword(ctx, "import") && !contains_js_keyword(ctx, "export") {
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

fn contains_js_keyword(haystack: &str, kw: &str) -> bool {
    let mut pos = 0usize;
    while let Some(rel) = haystack[pos..].find(kw) {
        let start = pos + rel;
        let end = start + kw.len();
        let prev_ok = start == 0
            || !(haystack.as_bytes()[start - 1].is_ascii_alphanumeric()
                || matches!(haystack.as_bytes()[start - 1], b'_' | b'$'));
        let next_ok = end >= haystack.len()
            || !(haystack.as_bytes()[end].is_ascii_alphanumeric()
                || matches!(haystack.as_bytes()[end], b'_' | b'$'));
        if prev_ok && next_ok {
            return true;
        }
        pos = end;
    }
    false
}

const ALLOWED_STATIC_SVG_ELEMENTS: &[&str] = &[
    "svg",
    "g",
    "defs",
    "symbol",
    "use",
    "title",
    "desc",
    "style",
    "path",
    "rect",
    "circle",
    "ellipse",
    "line",
    "polyline",
    "polygon",
    "text",
    "tspan",
    "textpath",
    "image",
    "lineargradient",
    "radialgradient",
    "stop",
    "pattern",
    "clippath",
    "mask",
    "marker",
    "filter",
    "feblend",
    "fecolormatrix",
    "fecomponenttransfer",
    "fefuncr",
    "fefuncg",
    "fefuncb",
    "fefunca",
    "fecomposite",
    "feconvolvematrix",
    "fediffuselighting",
    "fedisplacementmap",
    "fedistantlight",
    "fedropshadow",
    "feflood",
    "fegaussianblur",
    "femerge",
    "femergenode",
    "femorphology",
    "feoffset",
    "fepointlight",
    "fespecularlighting",
    "fespotlight",
    "fetile",
    "feturbulence",
    "switch",
    "view",
];

fn is_allowed_svg_xmlns_uri(uri: &str) -> bool {
    let norm = uri.trim().to_ascii_lowercase();
    matches!(
        norm.as_str(),
        "http://www.w3.org/2000/svg"
            | "http://www.w3.org/1999/xlink"
            | "http://www.w3.org/xml/1998/namespace"
    )
}

fn is_safe_svg_raster_data_uri(uri: &str) -> bool {
    let norm = uri.trim().to_ascii_lowercase();
    norm.starts_with("data:image/png;base64,")
        || norm.starts_with("data:image/jpeg;base64,")
        || norm.starts_with("data:image/jpg;base64,")
        || norm.starts_with("data:image/webp;base64,")
}

fn scan_unsafe_svg_css(css: &str, ctx: &str) -> Option<String> {
    if css.contains('\\') {
        return Some(format!("CSS escape sequence inside {ctx}"));
    }
    if css.contains('&') {
        return Some(format!("XML entity inside {ctx}"));
    }
    if css.contains("/*") {
        return Some(format!("CSS comment inside {ctx}"));
    }
    let low = css.to_ascii_lowercase();
    for bad in [
        "@import",
        "expression(",
        "-moz-binding",
        "behavior:",
        "image-set(",
    ] {
        if low.contains(bad) {
            return Some(format!("disallowed CSS directive `{bad}` inside {ctx}"));
        }
    }
    let mut pos = 0usize;
    while let Some(rel) = low[pos..].find("url(") {
        let start = pos + rel;
        pos = start + 4;
        let rest = css[pos..].trim_start();
        let Some(close_rel) = rest.find(')') else {
            return Some(format!("unterminated CSS `url(...)` inside {ctx}"));
        };
        let mut inner = rest[..close_rel].trim();
        if inner.len() >= 2
            && ((inner.starts_with('"') && inner.ends_with('"'))
                || (inner.starts_with('\'') && inner.ends_with('\'')))
        {
            inner = inner[1..inner.len() - 1].trim();
        }
        if !inner.starts_with('#') || inner.len() < 2 {
            return Some(format!("non-local CSS `url(...)` target inside {ctx}"));
        }
    }
    None
}

fn is_safe_w3c_svg_public_doctype(decl: &str) -> bool {
    let decl_low = decl.to_ascii_lowercase();
    if decl_low.contains("system") || !decl_low.starts_with("!doctype") {
        return false;
    }
    let mut pos = 0usize;
    while let Some(rel) = decl[pos..].find(['"', '\'']) {
        let q_idx = pos + rel;
        let q = decl.as_bytes()[q_idx] as char;
        let after = &decl[q_idx + 1..];
        let Some(end) = after.find(q) else {
            return false;
        };
        let val = after[..end].trim();
        let val_low = val.to_ascii_lowercase();
        if is_blocked_external_url(val)
            && !val_low.starts_with("http://www.w3.org/graphics/svg/")
            && !val_low.starts_with("https://www.w3.org/graphics/svg/")
        {
            return false;
        }
        pos = q_idx + 1 + end + 1;
    }
    true
}

const CSS_VALUED_SVG_ATTRS: &[&str] = &[
    "style",
    "fill",
    "stroke",
    "filter",
    "mask",
    "clip-path",
    "marker",
    "marker-start",
    "marker-mid",
    "marker-end",
    "cursor",
    "background",
    "background-image",
    "color",
    "stop-color",
    "flood-color",
    "lighting-color",
    "shape-outside",
    "offset-path",
];

fn validate_svg_attr_value(
    local_tag: &str,
    raw_name: &str,
    name_low: &str,
    local_attr: &str,
    val_slice: &str,
) -> Option<String> {
    if name_low == "xmlns" || name_low.starts_with("xmlns:") {
        if !is_allowed_svg_xmlns_uri(val_slice) {
            return Some(format!(
                "disallowed XML namespace `{val_slice}` in `{raw_name}`"
            ));
        }
        return None;
    }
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
    if (CSS_VALUED_SVG_ATTRS.contains(&local_attr)
        || compact.contains("url(")
        || compact.contains("image-set("))
        && let Some(reason) = scan_unsafe_svg_css(val_slice, &format!("attribute `{raw_name}`"))
    {
        return Some(reason);
    }
    if local_attr == "href" {
        if local_tag == "image" {
            if !is_safe_svg_raster_data_uri(val_slice) {
                return Some(format!("disallowed `<image>` href target in `{raw_name}`"));
            }
            return None;
        }
        let trimmed = val_slice.trim();
        if !trimmed.starts_with('#')
            || trimmed.len() < 2
            || trimmed.contains('&')
            || trimmed.chars().any(char::is_whitespace)
        {
            return Some(format!("non-local href target in attribute `{raw_name}`"));
        }
        return None;
    }
    if compact.contains("javascript:")
        || compact.contains("vbscript:")
        || compact.contains("data:text/html")
        || compact.contains("data:image/svg")
    {
        return Some(format!("active URI scheme in attribute `{raw_name}`"));
    }
    if is_blocked_external_url(val_slice)
        || [
            "url(http://",
            "url(https://",
            "url(//",
            "url('http://",
            "url('https://",
            "url('//",
            "url(\"http://",
            "url(\"https://",
            "url(\"//",
        ]
        .iter()
        .any(|pat| compact.contains(pat))
    {
        return Some(format!("external resource URL in attribute `{raw_name}`"));
    }
    None
}

fn scan_svg_tag_attrs(local_tag: &str, tag_body: &str) -> Option<String> {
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
            if let Some(reason) =
                validate_svg_attr_value(local_tag, raw_name, &name_low, local_attr, val_slice)
            {
                return Some(reason);
            }
        }
    }
    None
}

/// Strip balanced `<metadata>...</metadata>` blocks (such as Matplotlib and Inkscape
/// Dublin Core / RDF provenance blocks) before static SVG allowlist validation. Unclosed
/// `<metadata>` blocks are left untouched so `find_unsafe_static_svg` rejects them fail-closed.
pub(crate) fn strip_inert_svg_metadata(svg: &str) -> String {
    let mut out = String::with_capacity(svg.len());
    let mut i = 0usize;
    let mut meta_start: Option<usize> = None;
    let mut meta_depth: usize = 0;
    while i < svg.len() {
        let Some(rel) = svg[i..].find('<') else {
            if meta_depth == 0 {
                out.push_str(&svg[i..]);
            }
            break;
        };
        let lt = i + rel;
        if meta_depth == 0 {
            out.push_str(&svg[i..lt]);
        }
        let rest = &svg[lt + 1..];
        let next_i = if rest.starts_with("!--") {
            match rest.find("-->") {
                Some(end) => lt + 1 + end + 3,
                None => svg.len(),
            }
        } else if rest.starts_with("![CDATA[") {
            match rest.find("]]>") {
                Some(end) => lt + 1 + end + 3,
                None => svg.len(),
            }
        } else if let Some(gt_rel) = find_html_tag_end(rest) {
            let tag_inner = rest[..gt_rel].trim();
            let end_i = lt + 1 + gt_rel + 1;
            let is_close = tag_inner.starts_with('/');
            let self_close = !is_close && tag_inner.ends_with('/');
            let name_src = tag_inner
                .strip_prefix('/')
                .unwrap_or(tag_inner)
                .trim_start();
            let name_end = name_src
                .find(|c: char| c.is_ascii_whitespace() || c == '/')
                .unwrap_or(name_src.len());
            let name_low = name_src[..name_end].to_ascii_lowercase();
            let local = name_low
                .rsplit_once(':')
                .map_or(name_low.as_str(), |(_, l)| l);
            if local == "metadata" && !self_close {
                if is_close && meta_depth > 0 {
                    meta_depth -= 1;
                    if meta_depth == 0 {
                        meta_start = None;
                    }
                    i = end_i;
                    continue;
                } else if !is_close {
                    if meta_depth == 0 {
                        meta_start = Some(lt);
                    }
                    meta_depth += 1;
                    i = end_i;
                    continue;
                }
            } else if local == "metadata" && self_close && meta_depth == 0 {
                i = end_i;
                continue;
            }
            end_i
        } else {
            svg.len()
        };
        if meta_depth == 0 {
            out.push_str(&svg[lt..next_i]);
        }
        i = next_i;
    }
    if meta_depth > 0
        && let Some(start) = meta_start
    {
        out.push_str(&svg[start..]);
    }
    out
}

fn validate_svg_open_tag(trimmed: &str) -> Result<(&str, bool), String> {
    let self_closing = trimmed.ends_with('/');
    let name_end = trimmed
        .find(|c: char| c.is_ascii_whitespace() || c == '/')
        .unwrap_or(trimmed.len());
    let raw_tag = &trimmed[..name_end];
    let tag_low = raw_tag.to_ascii_lowercase();
    let (prefix_opt, local_tag) = match tag_low.split_once(':') {
        Some((p, l)) => (Some(p), l),
        None => (None, tag_low.as_str()),
    };
    if let Some(prefix) = prefix_opt
        && prefix != "svg"
    {
        return Err(format!("disallowed XML namespace prefix on `<{raw_tag}>`"));
    }
    if !ALLOWED_STATIC_SVG_ELEMENTS.contains(&local_tag) {
        return Err(format!("disallowed SVG element `<{raw_tag}>`"));
    }
    if let Some(reason) = scan_svg_tag_attrs(local_tag, &trimmed[name_end..]) {
        return Err(reason);
    }
    let is_style = local_tag == "style";
    Ok((raw_tag, is_style && !self_closing))
}

fn validate_svg_decl(decl: &str) -> Option<String> {
    let decl_low = decl.to_ascii_lowercase();
    if decl_low.starts_with("!entity") || decl_low.contains("<!entity") {
        return Some("`<!ENTITY>` declaration".into());
    }
    if decl.contains('[') {
        return Some("XML internal DTD subset".into());
    }
    if !is_safe_w3c_svg_public_doctype(decl) {
        return Some("disallowed XML `<!` or external DTD declaration".into());
    }
    None
}

/// Strictly scan an `.svg` file before copying into static HTML export (where it may be opened
/// top-level without a server `Content-Security-Policy: sandbox` header). Enforces an explicit
/// static SVG element and XML namespace allowlist, local-only `href` and CSS `url(#...)` targets,
/// and rejects scripts, SMIL, `foreignObject`, `feImage`, event handlers, CSS escapes/entities,
/// non-XML processing instructions, and external DTDs or network fetches.
pub(crate) fn find_unsafe_static_svg(svg: &str) -> Option<String> {
    if let Some((line, url)) = find_blocked_external_resource(svg) {
        return Some(format!("external resource `{url}` at line {line}"));
    }
    let bytes = svg.as_bytes();
    let mut i = 0usize;
    let mut in_style_depth: usize = 0;
    let mut style_buf = String::new();
    while i < bytes.len() {
        let Some(rel) = svg[i..].find('<') else {
            if in_style_depth > 0 {
                style_buf.push_str(&svg[i..]);
                if let Some(reason) = scan_unsafe_svg_css(&style_buf, "`<style>` body") {
                    return Some(reason);
                }
            }
            break;
        };
        let lt = i + rel;
        if in_style_depth > 0 {
            style_buf.push_str(&svg[i..lt]);
        }
        let rest = &svg[lt + 1..];
        if rest.starts_with("!--") {
            if in_style_depth > 0 {
                return Some("XML comment inside `<style>`".into());
            }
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
                    if in_style_depth > 0 {
                        style_buf.push_str(&rest[8..end]);
                    }
                    i = lt + 1 + end + 3;
                    continue;
                }
                None => return Some("unterminated CDATA section".into()),
            }
        }
        if rest.starts_with('?') {
            let is_xml_decl = rest.len() >= 5
                && rest[..4].eq_ignore_ascii_case("?xml")
                && rest.as_bytes()[4].is_ascii_whitespace();
            if !is_xml_decl {
                return Some("disallowed XML processing instruction".into());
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
            if let Some(reason) = validate_svg_decl(&rest[..end]) {
                return Some(reason);
            }
            i = lt + 1 + end + 1;
            continue;
        }
        let Some(gt_rel) = find_html_tag_end(rest) else {
            return Some("unterminated SVG tag".into());
        };
        let trimmed = rest[..gt_rel].trim();
        i = lt + 1 + gt_rel + 1;
        if let Some(closing) = trimmed.strip_prefix('/') {
            let close_name = closing
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let close_local = close_name
                .rsplit_once(':')
                .map_or(close_name.as_str(), |(_, l)| l);
            if close_local == "style" && in_style_depth > 0 {
                in_style_depth -= 1;
                if in_style_depth == 0 {
                    if let Some(reason) = scan_unsafe_svg_css(&style_buf, "`<style>` body") {
                        return Some(reason);
                    }
                    style_buf.clear();
                }
            }
            continue;
        }
        match validate_svg_open_tag(trimmed) {
            Ok((_, opens_style)) => {
                if opens_style {
                    in_style_depth += 1;
                }
            }
            Err(reason) => return Some(reason),
        }
    }
    if in_style_depth > 0
        && let Some(reason) = scan_unsafe_svg_css(&style_buf, "`<style>` body")
    {
        return Some(reason);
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
        .find(|&c| (c < 0x20 && !matches!(c, b'\n' | b'\r' | b'\t')) || c == 0x7f)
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

/// Canonical cross-process lock domains ordered to prevent multi-domain deadlocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LockDomain {
    Cards = 0,
    Evidence = 1,
    Conventions = 2,
    Manuscript = 3,
    LibraryIndex = 4,
}

impl LockDomain {
    pub fn file_stem(self) -> &'static str {
        match self {
            Self::Cards => "cards",
            Self::Evidence => "evidence",
            Self::Conventions => "conventions",
            Self::Manuscript => "manuscript",
            Self::LibraryIndex => "library-index",
        }
    }
}

const DOMAIN_LOCK_STALE_SECS: u64 = 30;
const DOMAIN_RECLAIM_STALE_SECS: u64 = 60;
const DOMAIN_LOCK_TIMEOUT_SECS: u64 = 15;
const DOMAIN_LOCK_EMPTY_GRACE_SECS: u64 = 2;
const MAX_LOCK_FILE_BYTES: u64 = 4096;

thread_local! {
    static HELD_DOMAIN_LOCKS: std::cell::RefCell<std::collections::HashMap<PathBuf, usize>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

#[cfg(target_os = "linux")]
fn parse_linux_proc_stat_state_and_start_ticks(raw: &str) -> Option<(char, u64)> {
    let rparen = raw.rfind(')')?;
    let tail = raw.get(rparen + 1..)?.trim();
    let mut fields = tail.split_whitespace();
    let state = fields.next()?.chars().next()?;
    // Field 3 is `state` (index 0 after `)`); field 22 is `starttime` (index 19 after `)`).
    let start_ticks = fields.nth(18)?.parse::<u64>().ok()?;
    Some((state, start_ticks))
}

fn current_process_start_ticks() -> u64 {
    #[cfg(target_os = "linux")]
    {
        fs::read_to_string("/proc/self/stat")
            .ok()
            .and_then(|raw| parse_linux_proc_stat_state_and_start_ticks(&raw))
            .map(|(_, ticks)| ticks)
            .unwrap_or(0)
    }
    #[cfg(not(target_os = "linux"))]
    {
        0
    }
}

fn current_pid_namespace() -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        fs::read_link("/proc/self/ns/pid")
            .ok()
            .map(|p| p.to_string_lossy().replace(':', "_"))
            .filter(|s| !s.is_empty())
    }
    #[cfg(not(target_os = "linux"))]
    {
        None
    }
}

fn generate_lock_token() -> String {
    let pid = std::process::id();
    let start_ticks = current_process_start_ticks();
    let pid_ns = current_pid_namespace();
    let mut buf = [0u8; 8];
    let nonce = if getrandom::fill(&mut buf).is_ok() {
        hex::encode(buf)
    } else {
        format!("{}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0))
    };
    match (start_ticks > 0, pid_ns) {
        (true, Some(ns)) => format!("{pid}:{nonce}:{start_ticks}:{ns}"),
        (true, None) => format!("{pid}:{nonce}:{start_ticks}"),
        _ => format!("{pid}:{nonce}"),
    }
}

fn parse_lock_token_meta(raw: &str) -> Option<(u32, u64, Option<&str>)> {
    let trimmed = raw.trim();
    let mut parts = trimmed.split(':');
    let pid = parts.next()?.parse::<u32>().ok()?;
    let _nonce = parts.next()?;
    let ticks = parts
        .next()
        .and_then(|t| t.parse::<u64>().ok())
        .unwrap_or(0);
    let pid_ns = parts.next().filter(|s| !s.is_empty());
    Some((pid, ticks, pid_ns))
}

/// Check whether `pid` (bound to Linux `start_ticks` and PID namespace) is definitely dead
/// (`Some(true)`), definitely alive (`Some(false)`), or indeterminate (`None`, falling back to
/// mtime grace so cross-PID-namespace locks in `bwrap`/containers and non-Linux PID reuse stay safe).
fn is_lock_pid_dead(
    pid: u32,
    recorded_start_ticks: u64,
    recorded_pid_ns: Option<&str>,
) -> Option<bool> {
    if pid == 0 {
        return Some(true);
    }
    #[cfg(target_os = "linux")]
    {
        let cur_ns = current_pid_namespace()?;
        let rec_ns = recorded_pid_ns?;
        if rec_ns != cur_ns || recorded_start_ticks == 0 {
            // Different PID namespace (e.g. `bwrap --unshare-pid` vs host) or legacy token:
            // PIDs are not comparable across namespaces, so fall back to mtime staleness.
            return None;
        }
        if pid == std::process::id() {
            let cur_ticks = current_process_start_ticks();
            if cur_ticks > 0 && recorded_start_ticks != cur_ticks {
                return Some(true);
            }
            return Some(false);
        }
        let stat_path = format!("/proc/{pid}/stat");
        match fs::read_to_string(&stat_path) {
            Ok(raw) => {
                let (state, live_ticks) = parse_linux_proc_stat_state_and_start_ticks(&raw)?;
                if matches!(state, 'Z' | 'X' | 'x') {
                    return Some(true);
                }
                if live_ticks != recorded_start_ticks {
                    return Some(true);
                }
                Some(false)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(true),
            Err(_) => None,
        }
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        let _ = (recorded_start_ticks, recorded_pid_ns);
        if pid == std::process::id() {
            return Some(false);
        }
        let out = std::process::Command::new("ps")
            .args(["-p", &pid.to_string(), "-o", "pid="])
            .output()
            .ok()?;
        if !out.status.success() || String::from_utf8_lossy(&out.stdout).trim().is_empty() {
            Some(true)
        } else {
            // Without start-time verification on non-Linux Unix, fall back to mtime grace so a
            // reused PID after a crash can never block lock recovery forever.
            None
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (recorded_start_ticks, recorded_pid_ns);
        None
    }
}

fn ensure_private_subdir(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_dir() {
                bail!(
                    "refusing symlink or non-directory lock path {}",
                    path.display()
                );
            }
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                match fs::DirBuilder::new().mode(0o700).create(path) {
                    Ok(()) => Ok(()),
                    Err(ce) if ce.kind() == std::io::ErrorKind::AlreadyExists => {
                        let md = fs::symlink_metadata(path)
                            .with_context(|| format!("stat {}", path.display()))?;
                        if md.file_type().is_symlink() || !md.is_dir() {
                            bail!(
                                "refusing symlink or non-directory lock path {}",
                                path.display()
                            );
                        }
                        Ok(())
                    }
                    Err(ce) => Err(ce).with_context(|| format!("create {}", path.display())),
                }
            }
            #[cfg(not(unix))]
            {
                fs::create_dir(path).with_context(|| format!("create {}", path.display()))
            }
        }
        Err(e) => Err(e).with_context(|| format!("stat {}", path.display())),
    }
}

/// Best-effort pure-std append of `.autocrank/` and `.autocrank-tx-*` to `<common_dir>/info/exclude`
/// when inside a Git repository, refusing any symlinks along `.git`, `info`, or `exclude`.
fn ensure_autocrank_git_excludes_best_effort(root_canon: &Path) {
    let mut cur = root_canon.to_path_buf();
    let common_dir = loop {
        let dot_git = cur.join(".git");
        if let Ok(md) = fs::symlink_metadata(&dot_git) {
            if md.file_type().is_symlink() {
                return;
            }
            if md.is_dir() {
                break dot_git;
            }
            if md.is_file() {
                let Ok(bytes) = read_regular_file_bounded(&dot_git, 64 * 1024) else {
                    return;
                };
                let Ok(raw) = String::from_utf8(bytes) else {
                    return;
                };
                let Some(line) = raw
                    .lines()
                    .find_map(|l| l.trim().strip_prefix("gitdir:"))
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    return;
                };
                let p = PathBuf::from(line);
                let git_dir = if p.is_absolute() { p } else { cur.join(p) };
                let cd_file = git_dir.join("commondir");
                let resolved = if let Ok(cd_bytes) = read_regular_file_bounded(&cd_file, 64 * 1024)
                    && let Ok(cd_raw) = String::from_utf8(cd_bytes)
                    && !cd_raw.trim().is_empty()
                {
                    let cdp = PathBuf::from(cd_raw.trim());
                    if cdp.is_absolute() {
                        cdp
                    } else {
                        git_dir.join(cdp)
                    }
                } else {
                    git_dir
                };
                break resolved;
            }
            return;
        }
        if !cur.pop() {
            return;
        }
    };
    if !fs::symlink_metadata(&common_dir).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) {
        return;
    }
    let info_dir = common_dir.join("info");
    match fs::symlink_metadata(&info_dir) {
        Ok(md) if !md.file_type().is_symlink() && md.is_dir() => {}
        Ok(_) => return,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if fs::create_dir(&info_dir).is_err() {
                return;
            }
        }
        Err(_) => return,
    }
    let exclude = info_dir.join("exclude");
    let existing = match fs::symlink_metadata(&exclude) {
        Ok(md) if !md.file_type().is_symlink() && md.is_file() => {
            match read_regular_file_bounded(&exclude, 1024 * 1024)
                .ok()
                .and_then(|b| String::from_utf8(b).ok())
            {
                Some(s) => s,
                None => return,
            }
        }
        Ok(_) => return,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(_) => return,
    };
    let missing: Vec<&str> = [".autocrank/", ".autocrank-tx-*"]
        .into_iter()
        .filter(|pat| !existing.lines().any(|l| l.trim() == *pat))
        .collect();
    if missing.is_empty() {
        return;
    }
    if let Ok(mut f) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&exclude)
    {
        if !existing.is_empty() && !existing.ends_with('\n') {
            let _ = f.write_all(b"\n");
        }
        for pat in missing {
            let _ = writeln!(f, "{pat}");
        }
    }
}

/// Deterministic lock directory for `root`: always `<root>/.autocrank/locks/` (anchored against
/// symlinks, gitignored by `init`, and excluded from staging) so host processes, sandboxed agents
/// with read-only `.git`, linked worktrees, and `--no-git` workspaces all coordinate on one file.
fn resolve_domain_lock_dir(root: &Path) -> Result<PathBuf> {
    let root_canon = root
        .canonicalize()
        .with_context(|| format!("canonicalize workspace root {}", root.display()))?;
    let dir = verify_anchored_dir_chain(&root_canon, ".autocrank/locks")?;
    let created = !dir.exists();
    ensure_private_subdir(&root_canon.join(".autocrank"))?;
    ensure_private_subdir(&dir)?;
    if created {
        ensure_autocrank_git_excludes_best_effort(&root_canon);
    }
    Ok(dir)
}

fn read_lock_token_bounded(path: &Path) -> Option<String> {
    let bytes = read_regular_file_bounded(path, MAX_LOCK_FILE_BYTES).ok()?;
    String::from_utf8(bytes).ok()
}

fn inspect_lock_file_staleness(lock_path: &Path, fallback_stale_secs: u64) -> Result<bool> {
    let md = match fs::symlink_metadata(lock_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e).with_context(|| format!("stat lock {}", lock_path.display())),
    };
    if md.file_type().is_symlink() {
        return Ok(true);
    }
    if !md.is_file() {
        bail!(
            "refusing non-regular lock entry at {} (remove the unexpected directory or special file)",
            lock_path.display()
        );
    }
    let Some(raw) = read_lock_token_bounded(lock_path) else {
        return Ok(false);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        let past_grace = md
            .modified()
            .ok()
            .and_then(|m| m.elapsed().ok())
            .is_some_and(|age| age > std::time::Duration::from_secs(DOMAIN_LOCK_EMPTY_GRACE_SECS));
        return Ok(past_grace);
    }
    if let Some((pid, start_ticks, pid_ns)) = parse_lock_token_meta(trimmed)
        && let Some(is_dead) = is_lock_pid_dead(pid, start_ticks, pid_ns)
    {
        return Ok(is_dead);
    }
    let stale_by_mtime = md
        .modified()
        .ok()
        .and_then(|m| m.elapsed().ok())
        .is_some_and(|age| age > std::time::Duration::from_secs(fallback_stale_secs));
    Ok(stale_by_mtime)
}

fn remove_owned_lock_file(path: &Path, token: &str) {
    if let Some(existing) = read_lock_token_bounded(path)
        && existing.trim() == token
    {
        let _ = fs::remove_file(path);
    }
}

struct ReclaimLockGuard {
    path: PathBuf,
    token: String,
}

impl Drop for ReclaimLockGuard {
    fn drop(&mut self) {
        remove_owned_lock_file(&self.path, &self.token);
    }
}

fn try_acquire_reclaim_lock(reclaim_path: &Path) -> Result<Option<ReclaimLockGuard>> {
    if inspect_lock_file_staleness(reclaim_path, DOMAIN_RECLAIM_STALE_SECS)? {
        let _ = fs::remove_file(reclaim_path);
    }
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(reclaim_path)
    {
        Ok(mut f) => {
            let token = generate_lock_token();
            if f.write_all(token.as_bytes())
                .and_then(|()| f.flush())
                .is_err()
            {
                let _ = fs::remove_file(reclaim_path);
                return Ok(None);
            }
            Ok(Some(ReclaimLockGuard {
                path: reclaim_path.to_path_buf(),
                token,
            }))
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(None),
        Err(e) => {
            Err(e).with_context(|| format!("acquire reclaim lock {}", reclaim_path.display()))
        }
    }
}

fn acquire_raw_domain_lock_file(lock_dir: &Path, domain: LockDomain) -> Result<(PathBuf, String)> {
    let lock_path = lock_dir.join(format!("{}.lock", domain.file_stem()));
    let reclaim_path = lock_dir.join(format!("{}.lock.reclaim", domain.file_stem()));
    let deadline =
        std::time::Instant::now() + std::time::Duration::from_secs(DOMAIN_LOCK_TIMEOUT_SECS);
    loop {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock_path)
        {
            Ok(mut file) => {
                let token = generate_lock_token();
                if let Err(e) = file.write_all(token.as_bytes()).and_then(|()| file.flush()) {
                    let _ = fs::remove_file(&lock_path);
                    return Err(e)
                        .with_context(|| format!("write lock token {}", lock_path.display()));
                }
                return Ok((lock_path, token));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                if inspect_lock_file_staleness(&lock_path, DOMAIN_LOCK_STALE_SECS)?
                    && let Some(_reclaim) = try_acquire_reclaim_lock(&reclaim_path)?
                    && inspect_lock_file_staleness(&lock_path, DOMAIN_LOCK_STALE_SECS)?
                {
                    let _ = fs::remove_file(&lock_path);
                    continue;
                }
                if std::time::Instant::now() >= deadline {
                    bail!(
                        "timed out waiting for `{}` domain lock at {}",
                        domain.file_stem(),
                        lock_path.display()
                    );
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(e) => {
                return Err(e).with_context(|| format!("acquire lock {}", lock_path.display()));
            }
        }
    }
}

/// Exclusive cross-process, same-thread-reentrant domain lock guard.
/// Must never be held across `.await` points (use `CrossProcessDomainLocks` /
/// `acquire_all_domain_locks_async` when locking across async Git subprocess steps).
pub struct FileLock {
    path: PathBuf,
    token: Option<String>,
}

impl FileLock {
    #[cfg(test)]
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    #[cfg(test)]
    pub(crate) fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let release_os_lock = HELD_DOMAIN_LOCKS.with(|map| {
            let mut m = map.borrow_mut();
            if let Some(cnt) = m.get_mut(&self.path) {
                if *cnt > 1 {
                    *cnt -= 1;
                    return false;
                }
                m.remove(&self.path);
            }
            true
        });
        if release_os_lock && let Some(ref tok) = self.token {
            remove_owned_lock_file(&self.path, tok);
        }
    }
}

/// Send-safe non-thread-local cross-process domain lock bundle suitable for holding across async
/// Git operations (`sync`, `cook merge`, `land_branch_into_workspace`).
pub struct CrossProcessDomainLocks {
    held: Vec<(PathBuf, String)>,
}

impl Drop for CrossProcessDomainLocks {
    fn drop(&mut self) {
        for (path, tok) in self.held.drain(..).rev() {
            remove_owned_lock_file(&path, &tok);
        }
    }
}

pub const ALL_LOCK_DOMAINS: &[LockDomain] = &[
    LockDomain::Cards,
    LockDomain::Evidence,
    LockDomain::Conventions,
    LockDomain::Manuscript,
    LockDomain::LibraryIndex,
];

/// Acquire all five canonical domain locks across processes on a blocking worker thread so async
/// Git workflows (`autocrank sync`, `autocrank cook merge`) serialize against concurrent CLI/Web
/// mutations without touching `thread_local! HELD_DOMAIN_LOCKS`.
pub async fn acquire_all_domain_locks_async(root: &Path) -> Result<CrossProcessDomainLocks> {
    let root_buf = root.to_path_buf();
    tokio::task::spawn_blocking(move || {
        let lock_dir = resolve_domain_lock_dir(&root_buf)?;
        let mut held = Vec::with_capacity(ALL_LOCK_DOMAINS.len());
        for &domain in ALL_LOCK_DOMAINS {
            match acquire_raw_domain_lock_file(&lock_dir, domain) {
                Ok(pair) => held.push(pair),
                Err(e) => {
                    for (p, tok) in held.drain(..).rev() {
                        remove_owned_lock_file(&p, &tok);
                    }
                    return Err(e);
                }
            }
        }
        Ok(CrossProcessDomainLocks { held })
    })
    .await
    .map_err(|e| anyhow!("domain lock worker task failed: {e}"))?
}

/// Acquire an exclusive cross-process domain lock for `root` (reentrant on the same OS thread).
pub fn acquire_domain_lock(root: &Path, domain: LockDomain) -> Result<FileLock> {
    let lock_dir = resolve_domain_lock_dir(root)?;
    let lock_path = lock_dir.join(format!("{}.lock", domain.file_stem()));

    let already_held = HELD_DOMAIN_LOCKS.with(|map| {
        let mut m = map.borrow_mut();
        if let Some(cnt) = m.get_mut(&lock_path) {
            *cnt += 1;
            true
        } else {
            false
        }
    });
    if already_held {
        return Ok(FileLock {
            path: lock_path,
            token: None,
        });
    }

    let (acquired_path, token) = acquire_raw_domain_lock_file(&lock_dir, domain)?;
    HELD_DOMAIN_LOCKS.with(|map| {
        map.borrow_mut().insert(acquired_path.clone(), 1);
    });
    Ok(FileLock {
        path: acquired_path,
        token: Some(token),
    })
}

/// Acquire multiple domain locks in strict canonical order (`Cards < Evidence < Conventions <
/// Manuscript < LibraryIndex`) to prevent cross-process deadlocks.
pub fn acquire_domain_locks(root: &Path, domains: &[LockDomain]) -> Result<Vec<FileLock>> {
    let mut ordered: Vec<LockDomain> = domains.to_vec();
    ordered.sort();
    ordered.dedup();
    let mut guards = Vec::with_capacity(ordered.len());
    for d in ordered {
        guards.push(acquire_domain_lock(root, d)?);
    }
    Ok(guards)
}

enum FsUndo {
    RemoveFile(PathBuf),
    RestoreFile { path: PathBuf, bytes: Vec<u8> },
    RenameBack { from: PathBuf, to: PathBuf },
    RemoveEmptyDir(PathBuf),
}

fn strip_cur_dirs(path: &Path) -> PathBuf {
    path.components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect()
}

fn verify_path_no_symlinks_under(root_canon: &Path, root_raw: &Path, target: &Path) -> Result<()> {
    let target_norm = strip_cur_dirs(target);
    let root_raw_norm = strip_cur_dirs(root_raw);
    let rel = if let Ok(r) = target_norm.strip_prefix(root_canon) {
        r.to_path_buf()
    } else if !root_raw_norm.as_os_str().is_empty()
        && let Ok(r) = target_norm.strip_prefix(&root_raw_norm)
    {
        r.to_path_buf()
    } else if root_raw_norm.as_os_str().is_empty() && !target_norm.is_absolute() {
        target_norm.clone()
    } else if !target_norm.is_absolute()
        && let Ok(cwd) = std::env::current_dir()
        && let Some(r) = strip_cur_dirs(&cwd.join(&target_norm))
            .strip_prefix(root_canon)
            .ok()
            .or_else(|| {
                cwd.canonicalize()
                    .ok()
                    .and_then(|c| {
                        strip_cur_dirs(&c.join(&target_norm))
                            .strip_prefix(root_canon)
                            .ok()
                            .map(Path::to_path_buf)
                    })
                    .as_deref()
                    .map(|_| Path::new(""))
            })
    {
        if !r.as_os_str().is_empty() || strip_cur_dirs(&cwd.join(&target_norm)) == root_canon {
            r.to_path_buf()
        } else {
            let cwd_c = cwd.canonicalize().unwrap_or(cwd);
            strip_cur_dirs(&cwd_c.join(&target_norm))
                .strip_prefix(root_canon)
                .map(Path::to_path_buf)
                .map_err(|_| {
                    anyhow!(
                        "refusing transaction operation outside workspace root {}: {}",
                        root_canon.display(),
                        target.display()
                    )
                })?
        }
    } else {
        bail!(
            "refusing transaction operation outside workspace root {}: {}",
            root_canon.display(),
            target.display()
        );
    };
    let mut cur = root_canon.to_path_buf();
    for comp in rel.components() {
        let Component::Normal(seg) = comp else {
            bail!(
                "refusing non-normal path component in transaction path {}",
                target.display()
            );
        };
        cur.push(seg);
        match fs::symlink_metadata(&cur) {
            Ok(md) => {
                if md.file_type().is_symlink() {
                    bail!(
                        "refusing symlinked path during FsTransaction: {}",
                        cur.display()
                    );
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
            Err(e) => return Err(e).with_context(|| format!("stat {}", cur.display())),
        }
    }
    Ok(())
}

/// Composable same-filesystem rollback transaction for multi-file refactors (`card move`,
/// `thread extract`, `thread merge`, `source rename`, `crystallize apply`).
/// Any error or early return before `commit()` automatically rolls back all recorded mutations
/// in reverse LIFO order via `Drop`. If any rollback step fails, staging files are preserved on
/// disk and a recovery warning is emitted to stderr.
pub struct FsTransaction {
    root: PathBuf,
    root_raw: PathBuf,
    staging_dir: Option<PathBuf>,
    stage_seq: usize,
    undos: Vec<FsUndo>,
    post_commit_empty_dirs: Vec<PathBuf>,
    committed: bool,
}

impl FsTransaction {
    pub fn new(root: &Path) -> Self {
        let root_c = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        Self {
            root: root_c,
            root_raw: root.to_path_buf(),
            staging_dir: None,
            stage_seq: 0,
            undos: Vec::new(),
            post_commit_empty_dirs: Vec::new(),
            committed: false,
        }
    }

    fn ensure_staging_dir(&mut self) -> Result<PathBuf> {
        if let Some(ref dir) = self.staging_dir {
            return Ok(dir.clone());
        }
        let mut rand_buf = [0u8; 6];
        let suffix = if getrandom::fill(&mut rand_buf).is_ok() {
            hex::encode(rand_buf)
        } else {
            format!("{}", chrono::Utc::now().timestamp_nanos_opt().unwrap_or(0))
        };
        let dir = self
            .root
            .join(format!(".autocrank-tx-{}-{suffix}", std::process::id()));
        fs::create_dir(&dir)
            .with_context(|| format!("create transaction staging dir {}", dir.display()))?;
        self.staging_dir = Some(dir.clone());
        Ok(dir)
    }

    pub fn create_dir_all(&mut self, dir: &Path) -> Result<()> {
        verify_path_no_symlinks_under(&self.root, &self.root_raw, dir)?;
        if let Ok(md) = fs::symlink_metadata(dir) {
            if md.file_type().is_symlink() || !md.is_dir() {
                bail!("refusing symlink or non-directory path {}", dir.display());
            }
            return Ok(());
        }
        let mut missing = Vec::new();
        let mut cur = dir.to_path_buf();
        while fs::symlink_metadata(&cur).is_err() {
            missing.push(cur.clone());
            let Some(parent) = cur.parent() else {
                break;
            };
            cur = parent.to_path_buf();
        }
        if let Ok(md) = fs::symlink_metadata(&cur)
            && (md.file_type().is_symlink() || !md.is_dir())
        {
            bail!(
                "refusing symlink or non-directory ancestor {}",
                cur.display()
            );
        }
        for d in missing.into_iter().rev() {
            match fs::create_dir(&d) {
                Ok(()) => self.undos.push(FsUndo::RemoveEmptyDir(d)),
                Err(e)
                    if e.kind() == std::io::ErrorKind::AlreadyExists
                        && fs::symlink_metadata(&d)
                            .is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir()) => {}
                Err(e) => {
                    return Err(e).with_context(|| format!("create directory {}", d.display()));
                }
            }
        }
        Ok(())
    }

    pub fn write_new(&mut self, path: &Path, bytes: &[u8]) -> Result<()> {
        verify_path_no_symlinks_under(&self.root, &self.root_raw, path)?;
        if let Some(parent) = path.parent() {
            self.create_dir_all(parent)?;
        }
        write_new_file_exclusive(path, bytes)?;
        self.undos.push(FsUndo::RemoveFile(path.to_path_buf()));
        Ok(())
    }

    pub fn overwrite(&mut self, path: &Path, bytes: &[u8]) -> Result<()> {
        verify_path_no_symlinks_under(&self.root, &self.root_raw, path)?;
        match fs::symlink_metadata(path) {
            Ok(md) => {
                if md.file_type().is_symlink() || !md.is_file() {
                    bail!(
                        "refusing to overwrite symlink or non-regular file {}",
                        path.display()
                    );
                }
                let old = read_regular_file_bounded(path, MAX_WORKSPACE_TEXT_FILE_BYTES)
                    .with_context(|| format!("read {}", path.display()))?;
                atomic_write_bytes(path, bytes)?;
                self.undos.push(FsUndo::RestoreFile {
                    path: path.to_path_buf(),
                    bytes: old,
                });
                Ok(())
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.write_new(path, bytes),
            Err(e) => Err(e).with_context(|| format!("stat {}", path.display())),
        }
    }

    pub fn rename(&mut self, from: &Path, to: &Path) -> Result<()> {
        verify_path_no_symlinks_under(&self.root, &self.root_raw, from)?;
        verify_path_no_symlinks_under(&self.root, &self.root_raw, to)?;
        if fs::symlink_metadata(to).is_ok() {
            bail!(
                "refusing transaction rename: destination {} already exists",
                to.display()
            );
        }
        if let Some(parent) = to.parent() {
            self.create_dir_all(parent)?;
        }
        fs::rename(from, to)
            .with_context(|| format!("rename {} -> {}", from.display(), to.display()))?;
        self.undos.push(FsUndo::RenameBack {
            from: to.to_path_buf(),
            to: from.to_path_buf(),
        });
        Ok(())
    }

    pub fn remove_file(&mut self, path: &Path) -> Result<()> {
        verify_path_no_symlinks_under(&self.root, &self.root_raw, path)?;
        let stage = self.ensure_staging_dir()?;
        let slot = stage.join(format!("f-{}", self.stage_seq));
        self.stage_seq += 1;
        fs::rename(path, &slot).with_context(|| format!("stage removal of {}", path.display()))?;
        self.undos.push(FsUndo::RenameBack {
            from: slot,
            to: path.to_path_buf(),
        });
        Ok(())
    }

    pub fn remove_dir_staged(&mut self, dir: &Path) -> Result<()> {
        verify_path_no_symlinks_under(&self.root, &self.root_raw, dir)?;
        let stage = self.ensure_staging_dir()?;
        let slot = stage.join(format!("d-{}", self.stage_seq));
        self.stage_seq += 1;
        fs::rename(dir, &slot)
            .with_context(|| format!("stage directory removal of {}", dir.display()))?;
        self.undos.push(FsUndo::RenameBack {
            from: slot,
            to: dir.to_path_buf(),
        });
        Ok(())
    }

    pub fn defer_remove_empty_dir(&mut self, dir: PathBuf) {
        self.post_commit_empty_dirs.push(dir);
    }

    pub fn commit(mut self) {
        self.committed = true;
        if let Some(ref stage) = self.staging_dir {
            let _ = fs::remove_dir_all(stage);
        }
        for dir in self.post_commit_empty_dirs.drain(..) {
            let _ = fs::remove_dir(&dir);
        }
    }
}

impl Drop for FsTransaction {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        let mut rollback_errors: Vec<String> = Vec::new();
        for undo in self.undos.drain(..).rev() {
            match undo {
                FsUndo::RemoveFile(p) => {
                    if let Err(e) = verify_path_no_symlinks_under(&self.root, &self.root_raw, &p) {
                        rollback_errors.push(format!("remove {}: {e}", p.display()));
                    } else if let Err(e) = fs::remove_file(&p)
                        && e.kind() != std::io::ErrorKind::NotFound
                    {
                        rollback_errors.push(format!("remove {}: {e}", p.display()));
                    }
                }
                FsUndo::RestoreFile { path, bytes } => {
                    if let Err(e) = verify_path_no_symlinks_under(&self.root, &self.root_raw, &path)
                        .and_then(|()| atomic_write_bytes(&path, &bytes))
                    {
                        rollback_errors.push(format!("restore {}: {e}", path.display()));
                    }
                }
                FsUndo::RenameBack { from, to } => {
                    if let Err(e) = verify_path_no_symlinks_under(&self.root, &self.root_raw, &to)
                        .and_then(|()| fs::rename(&from, &to).map_err(anyhow::Error::from))
                    {
                        rollback_errors.push(format!(
                            "restore {} -> {}: {e}",
                            from.display(),
                            to.display()
                        ));
                    }
                }
                FsUndo::RemoveEmptyDir(d) => {
                    if let Err(e) = fs::remove_dir(&d)
                        && e.kind() != std::io::ErrorKind::NotFound
                    {
                        rollback_errors.push(format!("remove dir {}: {e}", d.display()));
                    }
                }
            }
        }
        if let Some(ref stage) = self.staging_dir {
            if rollback_errors.is_empty() {
                // Non-recursive removal: never destroy staged backups if anything remained behind.
                if let Err(e) = fs::remove_dir(stage)
                    && e.kind() != std::io::ErrorKind::NotFound
                {
                    eprintln!(
                        "[autocrank] WARNING: FsTransaction staging dir {} was not empty after rollback ({e}); preserved for manual recovery",
                        stage.display()
                    );
                }
            } else {
                eprintln!(
                    "[autocrank] WARNING: FsTransaction rollback failed ({} error(s)); preserving staging backup at {}:\n  - {}",
                    rollback_errors.len(),
                    stage.display(),
                    rollback_errors.join("\n  - ")
                );
            }
        } else if !rollback_errors.is_empty() {
            eprintln!(
                "[autocrank] WARNING: FsTransaction rollback encountered {} error(s):\n  - {}",
                rollback_errors.len(),
                rollback_errors.join("\n  - ")
            );
        }
    }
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

        // Additional offline-policy bypass vectors: WebSocket wss://, sendBeacon, Worker,
        // CSS url(...), multi-line ES import/export, and www.w3.org on <script src>.
        for (label, payload) in [
            (
                "wss websocket",
                r#"<script>new WebSocket("wss://evil.example/ws")</script>"#,
            ),
            (
                "sendBeacon",
                r#"<script>navigator.sendBeacon("https://evil.example/log", "x")</script>"#,
            ),
            (
                "worker",
                r#"<script>new Worker("https://evil.example/w.js")</script>"#,
            ),
            (
                "css quoted url",
                r#"<style>body{background:url('https://evil.example/bg.png')}</style>"#,
            ),
            (
                "multiline es import",
                "<script type=\"module\">\nimport {\n  foo\n} from \"https://evil.example/m.js\";\n</script>",
            ),
            (
                "w3c script src",
                r#"<script src="https://www.w3.org/evil.js"></script>"#,
            ),
            (
                "css image-set",
                r#"<style>div{background:image-set("https://evil.example/a.png" 1x)}</style>"#,
            ),
        ] {
            assert!(
                find_blocked_external_resource(payload).is_some(),
                "must detect external resource for `{label}`"
            );
        }

        // JS `new URL("https://...")` parses a URL without fetching and must not trigger CDN block.
        assert_eq!(
            find_blocked_external_resource(
                r#"<script>const u = new URL("https://arxiv.org/abs/2401.00001");</script>"#
            ),
            None
        );

        // JS comments inside `<script>` must not false-positive, and HTML5 unquoted quotes must
        // not swallow following tags; expanded HTML media/meta tags and JS location nav are caught.
        assert_eq!(
            find_blocked_external_resource(
                "<script>\n// fetch(\"https://cdn.example/commented.js\")\n/* window.location = \"https://evil.example\" */\nconst s = \"x\".replace(\"https://arxiv.org/\", \"\");\nif (location.href === \"https://example.com\") {}\n</script>\n<!-- <img src=\"https://cdn.example/comment.png\"> -->\n<img alt='src=\"https://example.com\"' src=\"data:image/png;base64,AA==\">"
            ),
            None
        );
        for (label, payload) in [
            (
                "unquoted attr quote desync",
                r#"<div a=x"b><script src="https://evil.example/desync.js"></script>"#,
            ),
            ("img src", r#"<img src="https://evil.example/a.png">"#),
            (
                "img srcset",
                r#"<img srcset="local.png 1x, https://evil.example/hi.png 2x">"#,
            ),
            (
                "iframe src",
                r#"<iframe src="https://evil.example/f"></iframe>"#,
            ),
            (
                "svg image xlink",
                r#"<svg><image xlink:href="https://evil.example/i.png"/></svg>"#,
            ),
            (
                "video poster",
                r#"<video poster="https://evil.example/p.jpg"></video>"#,
            ),
            (
                "object data",
                r#"<object data="https://evil.example/o.swf"></object>"#,
            ),
            ("embed src", r#"<embed src="https://evil.example/e.pdf">"#),
            (
                "meta refresh",
                r#"<meta http-equiv="refresh" content="0; url=https://evil.example/r">"#,
            ),
            (
                "location assign",
                r#"<script>window.location.assign("https://evil.example/go")</script>"#,
            ),
            (
                "location replace",
                r#"<script>location.replace("https://evil.example/rep")</script>"#,
            ),
            (
                "location href set",
                r#"<script>document.location.href = "https://evil.example/h"</script>"#,
            ),
            (
                "location bare set",
                r#"<script>window.location = 'https://evil.example/b'</script>"#,
            ),
            (
                "html5 leading-equals attr quote desync",
                r#"<div ="><meta http-equiv="refresh" content="0;url=https://evil.example">"#,
            ),
            (
                "html5 bang-closed comment",
                r#"<!-- --!><meta http-equiv="refresh" content="0;url=https://evil.example">"#,
            ),
            (
                "js regex class slash-star",
                r#"<script>const r = /[/*]/; location.href = "https://evil.example";</script>"#,
            ),
            (
                "js regex escaped double-slash",
                r#"<script>var r = /\/\//; location = "https://evil.example";</script>"#,
            ),
        ] {
            assert!(
                find_blocked_external_resource(payload).is_some(),
                "must detect external resource for `{label}`"
            );
        }
        // Line numbers remain exact after multi-line JS block comment stripping.
        let hit_after_comment = find_blocked_external_resource(
            "<script>\n/*\nline3\nline4\n*/\nlocation.href = \"https://evil.example/l6\";\n</script>",
        )
        .expect("must detect line 6 location.href");
        assert_eq!(hit_after_comment.0, 6);
    }

    #[test]
    fn find_unsafe_static_svg_rejects_active_constructs_and_allows_static_plot() {
        let safe = r##"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd">
<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 100 100">
  <defs>
    <linearGradient id="g1"><stop offset="0%" stop-color="#224466"/></linearGradient>
    <style>rect { stroke: #111; fill: url(#g1); }</style>
  </defs>
  <rect x="0" y="0" width="50" height="50" style="fill:url(#g1)"/>
  <use xlink:href="#g1"/>
  <text x="10" y="20">x &lt; y</text>
</svg>"##;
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
            (
                "style xml entity url",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><style>rect{fill:u&#x72;l('https://evil.example/x.svg')}</style></svg>"#,
            ),
            (
                "style css hex escape",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><style>@\69 mport "https://evil.example/a.css";</style></svg>"#,
            ),
            (
                "style css comment split",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><style>@import/*x*/"https://evil.example/a.css";</style></svg>"#,
            ),
            (
                "style attr escape",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><rect style="fill:\75 rl('https://evil.example/x.svg')"/></svg>"#,
            ),
            (
                "style attr named entity",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><rect style="fill:url(&quot;https://evil.example/x.svg&quot;)"/></svg>"#,
            ),
            (
                "style cdata external url",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><style><![CDATA[rect{fill:url('https://evil.example/x.svg')}]]></style></svg>"#,
            ),
            (
                "xhtml default xmlns hijack",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><style xmlns="http://www.w3.org/1999/xhtml"></style></svg>"#,
            ),
            (
                "arbitrary xlink prefix href",
                r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:x="http://www.w3.org/1999/xlink"><use x:href="https://evil.example/a.svg#id"/></svg>"#,
            ),
            (
                "feImage element",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><filter id="f"><feImage href="https://evil.example/a.png"/></filter></svg>"#,
            ),
            (
                "anchor element",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><a href="https://evil.example">click</a></svg>"#,
            ),
            (
                "style xml comment split",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><style>@imp<!---->ort "https://evil.example/a.css";</style></svg>"#,
            ),
            (
                "style cdata split",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><style>@imp<![CDATA[ort "https://evil.example/a.css";]]></style></svg>"#,
            ),
            (
                "style image-set",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><style>svg{background-image:image-set("https://evil.example/x.png" 1x)}</style></svg>"#,
            ),
            (
                "presentation attr named entity",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><rect cursor="url(&quot;https://evil.example/c.png&quot;), auto"/></svg>"#,
            ),
            (
                "presentation attr hex escape",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><rect fill="url(\68ttps://evil.example/p.svg#g)"/></svg>"#,
            ),
            (
                "presentation attr css comment",
                r#"<svg xmlns="http://www.w3.org/2000/svg"><rect fill="url(/*x*/https://evil.example/a.svg#g)"/></svg>"#,
            ),
        ] {
            assert!(
                find_unsafe_static_svg(bad).is_some(),
                "expected `{label}` SVG to be rejected"
            );
        }

        // Default Matplotlib/Inkscape `<metadata><rdf:RDF>...</metadata>` exports cleanly after stripping.
        let matplotlib_svg = r##"<?xml version="1.0" encoding="utf-8"?>
<!DOCTYPE svg PUBLIC "-//W3C//DTD SVG 1.1//EN" "http://www.w3.org/Graphics/SVG/1.1/DTD/svg11.dtd">
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100">
  <metadata>
    <rdf:RDF xmlns:dc="http://purl.org/dc/elements/1.1/" xmlns:cc="http://creativecommons.org/ns#" xmlns:rdf="http://www.w3.org/1999/02/22-rdf-syntax-ns#">
      <cc:Work><dc:type rdf:resource="http://purl.org/dc/dcmitype/StillImage"/></cc:Work>
    </rdf:RDF>
  </metadata>
  <rect width="10" height="10" fill="#224466"/>
</svg>"##;
        let stripped = strip_inert_svg_metadata(matplotlib_svg);
        assert_eq!(find_unsafe_static_svg(&stripped), None);
        assert!(!stripped.contains("purl.org"));

        // Unclosed `<metadata>` must remain unstripped so `find_unsafe_static_svg` rejects fail-closed.
        let unclosed_meta =
            r#"<svg xmlns="http://www.w3.org/2000/svg"><metadata><script>alert(1)</script></svg>"#;
        assert!(find_unsafe_static_svg(&strip_inert_svg_metadata(unclosed_meta)).is_some());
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

    #[test]
    fn domain_lock_supports_reentrancy_token_verification_and_git_vs_nogit_placement() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // 1. Non-git workspace uses `<root>/.autocrank/locks/` and supports same-thread re-entrancy.
        let g1 = acquire_domain_lock(root, LockDomain::Evidence).unwrap();
        let lock_path = g1.path().to_path_buf();
        assert!(lock_path.starts_with(root.canonicalize().unwrap().join(".autocrank/locks")));
        let tok = g1.token().unwrap().to_string();
        assert_eq!(fs::read_to_string(&lock_path).unwrap().trim(), tok);
        {
            let g_re = acquire_domain_lock(root, LockDomain::Evidence).unwrap();
            assert!(
                g_re.token().is_none(),
                "re-entrant lock must not unlink OS file"
            );
        }
        assert!(
            lock_path.exists(),
            "dropping re-entrant lock must keep OS lock"
        );

        // Simulated owner takeover: drop must not delete a lock with a different token.
        fs::write(&lock_path, "999999:other-owner").unwrap();
        drop(g1);
        assert!(lock_path.exists());
        fs::remove_file(&lock_path).unwrap();

        // 2. Normal acquire -> drop removes the lock file.
        {
            let _g2 =
                acquire_domain_locks(root, &[LockDomain::LibraryIndex, LockDomain::Cards]).unwrap();
            assert!(lock_path.parent().unwrap().join("cards.lock").exists());
            assert!(
                lock_path
                    .parent()
                    .unwrap()
                    .join("library-index.lock")
                    .exists()
            );
        }
        assert!(!lock_path.parent().unwrap().join("cards.lock").exists());

        // 3. Main Git checkouts (whether `.git` is writable or read-only) and linked worktrees
        //    all deterministically coordinate on `<root>/.autocrank/locks/` without split-brain.
        let git_ws = tempfile::tempdir().unwrap();
        fs::create_dir_all(git_ws.path().join(".git")).unwrap();
        let g_git = acquire_domain_lock(git_ws.path(), LockDomain::Cards).unwrap();
        assert!(
            g_git.path().starts_with(
                git_ws
                    .path()
                    .canonicalize()
                    .unwrap()
                    .join(".autocrank/locks")
            )
        );
        drop(g_git);

        // 4. Linked worktree (`.git` file) also deterministically locks under `<wt>/.autocrank/locks/`.
        let wt_ws = tempfile::tempdir().unwrap();
        fs::write(
            wt_ws.path().join(".git"),
            format!("gitdir: {}\n", git_ws.path().join(".git").display()),
        )
        .unwrap();
        let g_wt = acquire_domain_lock(wt_ws.path(), LockDomain::Cards).unwrap();
        assert!(
            g_wt.path().starts_with(
                wt_ws
                    .path()
                    .canonicalize()
                    .unwrap()
                    .join(".autocrank/locks")
            )
        );
        drop(g_wt);
    }

    #[test]
    fn fs_transaction_rolls_back_on_drop_and_cleans_up_on_commit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let existing = root.join("existing.txt");
        let to_move = root.join("src.txt");
        let to_del = root.join("del.txt");
        let del_dir = root.join("old_dir");
        fs::write(&existing, b"original").unwrap();
        fs::write(&to_move, b"moved-payload").unwrap();
        fs::write(&to_del, b"deleted-payload").unwrap();
        fs::create_dir_all(&del_dir).unwrap();
        fs::write(del_dir.join("nested.txt"), b"nested").unwrap();

        // Uncommitted transaction rolls back EVERY mutation on drop.
        {
            let mut tx = FsTransaction::new(root);
            tx.write_new(&root.join("new_sub/created.txt"), b"fresh")
                .unwrap();
            tx.overwrite(&existing, b"mutated").unwrap();
            tx.rename(&to_move, &root.join("dst_sub/moved.txt"))
                .unwrap();
            tx.remove_file(&to_del).unwrap();
            tx.remove_dir_staged(&del_dir).unwrap();
            assert!(!to_del.exists());
            assert!(!del_dir.exists());
        }
        assert!(!root.join("new_sub/created.txt").exists());
        assert!(!root.join("new_sub").exists());
        assert_eq!(fs::read(&existing).unwrap(), b"original");
        assert_eq!(fs::read(&to_move).unwrap(), b"moved-payload");
        assert!(!root.join("dst_sub/moved.txt").exists());
        assert_eq!(fs::read(&to_del).unwrap(), b"deleted-payload");
        assert_eq!(fs::read(del_dir.join("nested.txt")).unwrap(), b"nested");

        // Committed transaction keeps changes and deletes staging dir.
        {
            let mut tx = FsTransaction::new(root);
            tx.overwrite(&existing, b"committed").unwrap();
            tx.remove_file(&to_del).unwrap();
            tx.commit();
        }
        assert_eq!(fs::read(&existing).unwrap(), b"committed");
        assert!(!to_del.exists());
        let stray_tx = fs::read_dir(root).unwrap().filter_map(|e| e.ok()).any(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with(".autocrank-tx-")
        });
        assert!(!stray_tx, "committed transaction must remove staging dir");
    }

    #[cfg(unix)]
    #[test]
    fn domain_lock_reclaims_dead_pid_rejects_dir_and_preserves_failed_tx_staging() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join(".git/info")).unwrap();
        let lock_dir = root.join(".autocrank/locks");
        fs::create_dir_all(&lock_dir).unwrap();

        // 1. V1 M1 / V2 #33: Dead PID lock in the SAME PID namespace is reclaimed immediately (<1s).
        let lock_path = lock_dir.join("cards.lock");
        let dead_tok = match current_pid_namespace() {
            Some(ns) => format!("99999999:deadbeef:12345:{ns}\n"),
            None => "99999999:deadbeef:12345\n".to_string(),
        };
        fs::write(&lock_path, dead_tok).unwrap();
        let t0 = std::time::Instant::now();
        let guard = acquire_domain_lock(root, LockDomain::Cards).unwrap();
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(2),
            "dead PID lock must be reclaimed immediately, took {:?}",
            t0.elapsed()
        );
        drop(guard);

        // 1b. Cross-PID-namespace fresh lock must NOT be reclaimed as dead.
        #[cfg(target_os = "linux")]
        {
            fs::write(&lock_path, "99999999:deadbeef:12345:pid_[9999999999]\n").unwrap();
            assert!(
                !inspect_lock_file_staleness(&lock_path, 30).unwrap(),
                "fresh lock from another PID namespace must fall back to mtime grace, not reclaim"
            );
            fs::remove_file(&lock_path).unwrap();
        }

        // 2. V8 B8: Directory at lock path fails closed immediately instead of timing out.
        let ev_lock_dir = lock_dir.join("evidence.lock");
        fs::create_dir_all(&ev_lock_dir).unwrap();
        let t1 = std::time::Instant::now();
        let dir_err = acquire_domain_lock(root, LockDomain::Evidence)
            .err()
            .expect("directory at lock path must fail closed");
        assert!(
            dir_err.to_string().contains("non-regular lock entry")
                && t1.elapsed() < std::time::Duration::from_secs(2),
            "unexpected error/elapsed: {dir_err} ({:?})",
            t1.elapsed()
        );
        fs::remove_dir(&ev_lock_dir).unwrap();

        // 3. V1 L1: Creating `.autocrank/locks` appends `.autocrank/` and `.autocrank-tx-*` to `.git/info/exclude`.
        let git_ws = tempfile::tempdir().unwrap();
        fs::create_dir_all(git_ws.path().join(".git/info")).unwrap();
        let _g = acquire_domain_lock(git_ws.path(), LockDomain::Cards).unwrap();
        let exclude = fs::read_to_string(git_ws.path().join(".git/info/exclude")).unwrap();
        assert!(
            exclude.contains(".autocrank/"),
            "missing .autocrank/ in {exclude}"
        );
        assert!(
            exclude.contains(".autocrank-tx-*"),
            "missing .autocrank-tx-* in {exclude}"
        );

        // 4. V1 H3: Failed rollback in FsTransaction::drop preserves staging dir instead of destroying staged cards.
        let tx_ws = tempfile::tempdir().unwrap();
        let tx_root = tx_ws.path();
        let ro_dir = tx_root.join("cards");
        fs::create_dir_all(&ro_dir).unwrap();
        let card = ro_dir.join("c00.md");
        fs::write(&card, b"precious card body").unwrap();
        {
            let mut tx = FsTransaction::new(tx_root);
            tx.remove_file(&card).unwrap();
            // Make parent dir read-only so Drop's rename-back fails!
            fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o555)).unwrap();
        }
        // Restore permissions so tempdir cleanup works.
        fs::set_permissions(&ro_dir, fs::Permissions::from_mode(0o755)).unwrap();
        let stage_dirs: Vec<PathBuf> = fs::read_dir(tx_root)
            .unwrap()
            .filter_map(|e| e.ok().map(|x| x.path()))
            .filter(|p| {
                p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|s| s.starts_with(".autocrank-tx-"))
            })
            .collect();
        assert_eq!(
            stage_dirs.len(),
            1,
            "failed rollback must preserve staging dir instead of destroying staged file"
        );
        assert_eq!(
            fs::read(stage_dirs[0].join("f-0")).unwrap(),
            b"precious card body"
        );
    }

    #[cfg(unix)]
    #[test]
    fn reject_symlink_out_path_catches_trailing_slash_and_intermediate_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("real_out");
        fs::create_dir_all(&target).unwrap();
        let link = dir.path().join("pages");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let with_slash = PathBuf::from(format!("{}/", link.display()));
        assert!(
            reject_symlink_out_path(&with_slash, "out").is_err(),
            "trailing-slash symlink `--out ./pages/` must be rejected"
        );
        let nested = link.join("sub");
        assert!(
            reject_symlink_out_path(&nested, "out").is_err(),
            "intermediate symlink `--out ./pages/sub` must be rejected"
        );
        // Absolute path traversing `..` into a symlink must also be rejected.
        let a_dir = dir.path().join("a");
        fs::create_dir_all(&a_dir).unwrap();
        let via_parent = a_dir.join("../pages/sub");
        assert!(
            reject_symlink_out_path(&via_parent, "out").is_err(),
            "absolute path with `..` entering symlink `{}` must be rejected",
            via_parent.display()
        );
        assert!(reject_symlink_out_path(&target.join("nested"), "out").is_ok());

        // Intra-subtree symlink inside `library/excerpts` must be rejected without dereferencing.
        let ws = tempfile::tempdir().unwrap();
        fs::create_dir_all(ws.path().join("library/excerpts/s1")).unwrap();
        fs::create_dir_all(ws.path().join("library/excerpts/s2")).unwrap();
        fs::write(ws.path().join("library/excerpts/s2/thm1.md"), "real").unwrap();
        std::os::unix::fs::symlink(
            "../s2/thm1.md",
            ws.path().join("library/excerpts/s1/link.md"),
        )
        .unwrap();
        assert!(
            safe_join_anchored(ws.path(), "library/excerpts", "s1/link.md").is_err(),
            "intra-subtree symlink must be rejected by safe_join_anchored"
        );

        // FsTransaction constructed from a symlinked root must still reject symlinked intermediates
        // and paths outside the workspace root.
        let tx_outer = tempfile::tempdir().unwrap();
        let real_ws = tx_outer.path().join("real_ws");
        let outside = tx_outer.path().join("outside");
        fs::create_dir_all(real_ws.join("threads")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("conventions.toml"), "secret").unwrap();
        std::os::unix::fs::symlink(&outside, real_ws.join("threads/t1")).unwrap();
        let sym_ws = tx_outer.path().join("sym_ws");
        std::os::unix::fs::symlink(&real_ws, &sym_ws).unwrap();
        let mut tx = FsTransaction::new(&sym_ws);
        assert!(
            tx.overwrite(&sym_ws.join("threads/t1/conventions.toml"), b"pwned")
                .is_err(),
            "FsTransaction via symlinked root must catch intermediate symlink"
        );
        assert!(
            tx.overwrite(&outside.join("conventions.toml"), b"pwned")
                .is_err(),
            "FsTransaction must fail closed on paths outside workspace root"
        );
        assert_eq!(
            fs::read(outside.join("conventions.toml")).unwrap(),
            b"secret"
        );
    }
}
