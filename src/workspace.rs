use crate::library::{LibraryData, load_library};
use crate::model::*;
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct ThreadData {
    pub slug: String,
    pub ws_root: PathBuf,
    pub dir: PathBuf,
    pub config: ThreadConfig,
    pub conventions: ConventionsFile,
    pub sources: SourcesFile,
    pub routes: RoutesFile,
    pub claims: BTreeMap<String, ClaimDoc>,
    pub evidence: BTreeMap<String, EvidenceFile>,
    pub invalid_evidence: BTreeMap<String, String>,
    pub notes: Vec<NoteDoc>,
    pub parse_errors: Vec<String>,
}

impl ThreadData {
    /// Preferred landing card for workbench/static index pages: first active non-dead-end card,
    /// falling back to any active card, then any card.
    pub fn default_card_id(&self) -> Option<&str> {
        self.claims
            .iter()
            .find(|(_, d)| {
                d.frontmatter.lifecycle == Lifecycle::Active
                    && d.frontmatter.kind != CardKind::DeadEnd
            })
            .or_else(|| {
                self.claims
                    .iter()
                    .find(|(_, d)| d.frontmatter.lifecycle == Lifecycle::Active)
            })
            .or_else(|| self.claims.iter().next())
            .map(|(id, _)| id.as_str())
    }
}

#[derive(Debug, Clone, Copy)]
pub enum ResolvedSource<'a> {
    ThreadLocal(&'a SourceEntry),
    Library(&'a LibrarySource),
}

impl<'a> ResolvedSource<'a> {
    pub fn provenance(self) -> SourceProvenance {
        match self {
            Self::ThreadLocal(s) => s.provenance,
            Self::Library(s) => s.provenance,
        }
    }

    pub fn citation(self) -> &'a str {
        match self {
            Self::ThreadLocal(s) => &s.citation,
            Self::Library(s) => &s.citation,
        }
    }

    pub fn ref_note(self) -> &'a str {
        match self {
            Self::ThreadLocal(s) => &s.ref_note,
            Self::Library(s) => &s.ref_note,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Workspace {
    pub root: PathBuf,
    pub config: ProjectConfig,
    /// Optional workspace-wide shared conventions from `<root>/conventions.toml`.
    pub conventions: ConventionsFile,
    pub threads: BTreeMap<String, ThreadData>,
    pub library: LibraryData,
    pub parse_errors: Vec<String>,
}

/// Atomically write `bytes` to `path` via a unique same-directory `NamedTempFile` and rename.
pub fn atomic_write_bytes(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path.parent().ok_or_else(|| {
        anyhow!(
            "cannot atomically write path without parent: {}",
            path.display()
        )
    })?;
    fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)
        .with_context(|| format!("create temp file in {}", parent.display()))?;
    tmp.write_all(bytes)
        .with_context(|| format!("write temp file for {}", path.display()))?;
    tmp.persist(path)
        .map_err(|e| anyhow!("persist {}: {}", path.display(), e.error))?;
    Ok(())
}

/// Validate that a Git ref passed to `git show` is strictly `"HEAD"` or a 7..=64 char ASCII hex OID,
/// preventing Git option injection (e.g. `--output=...`) from untrusted `.evidence/` JSON fields.
pub(crate) fn is_safe_git_oid_or_head(s: &str) -> bool {
    s == "HEAD" || ((7..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// Read a workspace-relative file at a validated Git revision (`HEAD` or hex OID) using
/// `--end-of-options` and `./`-prefixed paths so subdirectory workspaces inside monorepos work.
pub(crate) fn git_show_workspace_file(
    ws_root: &Path,
    git_ref: &str,
    rel_path: &str,
) -> Option<Vec<u8>> {
    if !is_safe_git_oid_or_head(git_ref) || rel_path.contains('\0') {
        return None;
    }
    let rel_clean = rel_path.trim_start_matches("./");
    let out = Command::new("git")
        .arg("-C")
        .arg(ws_root)
        .args([
            "show",
            "--end-of-options",
            &format!("{git_ref}:./{rel_clean}"),
        ])
        .output()
        .ok()?;
    if out.status.success() {
        Some(out.stdout)
    } else {
        None
    }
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

/// Split an already-normalized (`\n`, BOM-stripped) file with `+++` or `---` frontmatter into
/// `(frontmatter_str, body_str, body_line_offset)` where `body_line_offset` is the exact count of
/// preceding newlines so 1-based line numbers inside `body_str` map to 1-based file line numbers.
/// Returns `Ok(None)` when no valid opening delimiter is present, or `Err` when unterminated.
pub(crate) fn strip_frontmatter_block(norm: &str) -> Result<Option<(&str, &str, usize)>> {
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
        bail!("unterminated frontmatter block (missing closing `{delim}`)");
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

/// Split TOML frontmatter delimited by `+++` (canonical) or `---` from markdown body.
pub fn split_frontmatter(raw: &str) -> Result<(ClaimFrontmatter, String)> {
    let stripped_bom = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let norm = stripped_bom.replace("\r\n", "\n");
    if norm.is_empty() {
        bail!("empty claim file (missing TOML frontmatter)");
    }
    let Some((fm_str, body_str, _)) = strip_frontmatter_block(&norm)? else {
        bail!("missing TOML frontmatter (expected opening `+++` or `---`)");
    };
    let body = body_str.to_string();

    let fm: ClaimFrontmatter = toml::from_str(fm_str).map_err(|e| {
        let msg = e.to_string();
        if msg.contains("reference") {
            anyhow!(
                "invalid TOML frontmatter: `kind = \"reference\"` was removed in favor of unified `SRC` excerpts under `library/excerpts/<source>/<slug>.md` (cite them via `sources = [\"source#slug\"]`, or use `kind = \"definition\"` / `kind = \"claim\"`): {e}"
            )
        } else {
            anyhow!("invalid TOML frontmatter: {e}")
        }
    })?;
    Ok((fm, body))
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct FenceState {
    active: Option<(u8, usize)>,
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

fn primary_heading_keyword(kind: CardKind) -> &'static str {
    match kind {
        CardKind::Claim => "statement",
        CardKind::Definition => "definition",
        CardKind::Example => "example",
        CardKind::DeadEnd => "approach",
    }
}

/// Partition markdown body into `## Statement` (or `## Definition` / `## Example` / `## Approach`),
/// `## Proof` (or `## Obstruction`), and `## Notes` (case-insensitive heading match outside CommonMark
/// code fences). ONLY `## Notes` is excluded from the Merkle hash; any subsequent non-Notes `## `
/// heading (such as `## Appendix` or `## Proof (continued)`) switches back into `Proof` so it is hashed.
/// Once inside `## Proof` / `## Obstruction`, sub-headings such as `## Example` or `## Definition`
/// stay verbatim inside `proof` rather than hijacking `statement_section`.
pub fn split_body_sections_for_kind(body: &str, kind: CardKind) -> (String, String, String) {
    let primary_kw = primary_heading_keyword(kind);
    let mut statement = Vec::new();
    let mut proof = Vec::new();
    let mut notes = Vec::new();

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Sec {
        Pre,
        Statement,
        Proof,
        Notes,
    }
    let mut cur = Sec::Pre;
    let mut fence = FenceState::default();

    for line in body.lines() {
        if !fence.step(line) {
            if match_h2_keyword(line, &["proof", "obstruction"]).is_some() {
                cur = Sec::Proof;
                continue;
            } else if match_h2_keyword(line, &["notes"]).is_some() {
                cur = Sec::Notes;
                continue;
            } else if cur == Sec::Pre
                && match_h2_keyword(line, &["statement", "definition", "example", "approach"])
                    .is_some()
            {
                cur = Sec::Statement;
                continue;
            } else if cur == Sec::Statement && match_h2_keyword(line, &[primary_kw]).is_some() {
                continue;
            } else if cur == Sec::Notes && is_h2_heading(line) {
                // Any non-Notes top-level heading after `## Notes` is treated as mathematical content.
                cur = Sec::Proof;
            }
        }
        match cur {
            Sec::Pre | Sec::Statement => statement.push(line),
            Sec::Proof => proof.push(line),
            Sec::Notes => notes.push(line),
        }
    }

    (
        statement.join("\n").trim().to_string(),
        proof.join("\n").trim().to_string(),
        notes.join("\n").trim().to_string(),
    )
}

/// Kind-agnostic shorthand for `split_body_sections_for_kind(body, CardKind::Claim)`.
pub fn split_body_sections(body: &str) -> (String, String, String) {
    split_body_sections_for_kind(body, CardKind::Claim)
}

/// Warn when a card's primary `## Statement`/`## Definition`/`## Example`/`## Approach` heading
/// carries a trailing qualifier containing math or quantifier cues, because heading suffixes are
/// rendered in UI previews while excluded from `statement_section`, statement locks, and blind
/// referee prompts (preserving backward compatibility with benign labels like `(Theorem 3.1)`).
pub fn statement_heading_qualifier_warning(body: &str) -> Option<(usize, String)> {
    let mut fence = FenceState::default();
    for (idx, line) in body.lines().enumerate() {
        if fence.step(line) {
            continue;
        }
        if match_h2_keyword(line, &["proof", "obstruction", "notes"]).is_some() {
            break;
        }
        if let Some((_, kw, suffix)) =
            match_h2_keyword(line, &["statement", "definition", "example", "approach"])
        {
            let trimmed = suffix.trim();
            if trimmed.is_empty() {
                return None;
            }
            let has_math_symbol = trimmed
                .chars()
                .any(|c| matches!(c, '$' | '=' | '<' | '>' | '\\'));
            let has_quantifier = trimmed
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|w| {
                    matches!(
                        w.to_ascii_lowercase().as_str(),
                        "for"
                            | "if"
                            | "assuming"
                            | "when"
                            | "only"
                            | "where"
                            | "suppose"
                            | "let"
                            | "all"
                            | "every"
                            | "unless"
                            | "provided"
                    )
                });
            if has_math_symbol || has_quantifier {
                return Some((
                    idx + 1,
                    format!(
                        "`## {kw} {trimmed}` puts a mathematical qualifier on the heading line, which is NOT hashed into `statement_section`, statement locks, or blind referee prompts; move hypotheses into the body"
                    ),
                ));
            }
            return None;
        }
    }
    None
}

pub fn parse_claim_file(raw: &str) -> Result<ClaimDoc> {
    let (frontmatter, body) = split_frontmatter(raw)?;
    let (statement_section, proof_section, _notes_section) =
        split_body_sections_for_kind(&body, frontmatter.kind);
    Ok(ClaimDoc {
        raw_text: raw.to_string(),
        frontmatter,
        body,
        statement_section,
        proof_section,
    })
}

pub fn is_valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && !s.starts_with('-')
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

impl Workspace {
    pub fn find_root(start: &Path) -> Result<PathBuf> {
        let mut cur = start.canonicalize().unwrap_or_else(|_| start.to_path_buf());
        loop {
            if cur.join("project.toml").is_file() {
                return Ok(cur);
            }
            if !cur.pop() {
                bail!(
                    "not inside an autocrank workspace (no project.toml found upward from {})",
                    start.display()
                );
            }
        }
    }

    pub fn load(root: &Path) -> Result<Self> {
        let root = root
            .canonicalize()
            .with_context(|| format!("canonicalize workspace {}", root.display()))?;
        let proj_path = root.join("project.toml");
        let proj_str = fs::read_to_string(&proj_path)
            .with_context(|| format!("read {}", proj_path.display()))?;
        let config: ProjectConfig =
            toml::from_str(&proj_str).with_context(|| format!("parse {}", proj_path.display()))?;

        let mut parse_errors = Vec::new();
        let conventions = {
            let p = root.join("conventions.toml");
            if p.is_file() {
                match fs::read_to_string(&p).and_then(|s| {
                    toml::from_str::<ConventionsFile>(&s)
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                }) {
                    Ok(c) => c,
                    Err(e) => {
                        parse_errors.push(format!("conventions.toml: {e}"));
                        ConventionsFile::default()
                    }
                }
            } else {
                ConventionsFile::default()
            }
        };

        let mut threads = BTreeMap::new();
        let threads_dir = root.join("threads");
        if threads_dir.is_dir() {
            let mut entries: Vec<_> = fs::read_dir(&threads_dir)?.filter_map(|e| e.ok()).collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let path = entry.path();
                if !path.is_dir() {
                    continue;
                }
                let slug = entry.file_name().to_string_lossy().to_string();
                if slug.starts_with('.') {
                    continue;
                }
                if !path.join("thread.toml").is_file() {
                    continue;
                }
                let td = Self::load_thread(&root, &slug, &path)?;
                threads.insert(slug, td);
            }
        }

        let library = load_library(&root);

        Ok(Self {
            root,
            config,
            conventions,
            threads,
            library,
            parse_errors,
        })
    }

    fn load_thread(root: &Path, slug: &str, dir: &Path) -> Result<ThreadData> {
        let mut parse_errors = Vec::new();
        let tc_path = dir.join("thread.toml");
        let config: ThreadConfig = toml::from_str(
            &fs::read_to_string(&tc_path).with_context(|| format!("read {}", tc_path.display()))?,
        )
        .with_context(|| format!("parse {}", tc_path.display()))?;

        let conventions = {
            let p = dir.join("conventions.toml");
            if p.is_file() {
                match fs::read_to_string(&p).and_then(|s| {
                    toml::from_str::<ConventionsFile>(&s)
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                }) {
                    Ok(c) => c,
                    Err(e) => {
                        parse_errors.push(format!("threads/{slug}/conventions.toml: {e}"));
                        ConventionsFile::default()
                    }
                }
            } else {
                ConventionsFile::default()
            }
        };

        let sources = {
            let p = dir.join("sources.toml");
            if p.is_file() {
                match fs::read_to_string(&p).and_then(|s| {
                    toml::from_str::<SourcesFile>(&s)
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                }) {
                    Ok(s) => s,
                    Err(e) => {
                        parse_errors.push(format!("threads/{slug}/sources.toml: {e}"));
                        SourcesFile::default()
                    }
                }
            } else {
                SourcesFile::default()
            }
        };

        let routes = {
            let p = dir.join("routes.toml");
            if p.is_file() {
                match fs::read_to_string(&p).and_then(|s| {
                    toml::from_str::<RoutesFile>(&s)
                        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
                }) {
                    Ok(r) => r,
                    Err(e) => {
                        parse_errors.push(format!("threads/{slug}/routes.toml: {e}"));
                        RoutesFile::default()
                    }
                }
            } else {
                RoutesFile::default()
            }
        };

        let mut claims = BTreeMap::new();
        let cards_dir = dir.join("cards");
        if cards_dir.is_dir() {
            let mut entries: Vec<_> = fs::read_dir(&cards_dir)?.filter_map(|e| e.ok()).collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let p = entry.path();
                if !p.is_file() || p.extension().and_then(|e| e.to_str()) != Some("md") {
                    continue;
                }
                let id = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_string();
                let rel = format!("threads/{slug}/cards/{id}.md");
                match fs::read_to_string(&p)
                    .map_err(anyhow::Error::from)
                    .and_then(|raw| parse_claim_file(&raw))
                {
                    Ok(doc) => {
                        claims.insert(id, doc);
                    }
                    Err(e) => {
                        parse_errors.push(format!("{rel}: {e}"));
                    }
                }
            }
        }

        // Load CLI-owned evidence files
        let mut evidence = BTreeMap::new();
        let mut invalid_evidence = BTreeMap::new();
        let ev_dir = root.join(".evidence").join(slug);
        if ev_dir.is_dir() {
            for entry in fs::read_dir(&ev_dir)?.filter_map(|e| e.ok()) {
                let p = entry.path();
                if p.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                let id = p
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_string();
                let raw = match fs::read_to_string(&p) {
                    Ok(raw) => raw,
                    Err(e) => {
                        let msg = e.to_string();
                        parse_errors.push(format!(".evidence/{slug}/{id}.json: {msg}"));
                        invalid_evidence.insert(id, msg);
                        continue;
                    }
                };
                // Legacy whole-manuscript verification receipts lived under
                // `.evidence/<thread>/manuscript-<slug>.json` before moving to
                // `.evidence/_manuscripts/<thread>/<slug>-<hash8>.json`. Skip them only when
                // no real card shares that slug and the file parses as a manuscript receipt.
                if id.starts_with("manuscript-")
                    && !claims.contains_key(&id)
                    && serde_json::from_str::<crate::manuscript::ManuscriptVerifyReceipt>(&raw)
                        .is_ok()
                {
                    continue;
                }
                match serde_json::from_str::<EvidenceFile>(&raw) {
                    Ok(ev) => {
                        evidence.insert(id, ev);
                    }
                    Err(e) => {
                        let msg = e.to_string();
                        parse_errors.push(format!(".evidence/{slug}/{id}.json: {msg}"));
                        invalid_evidence.insert(id, msg);
                    }
                }
            }
        }

        // Load thread scratch / reading notes (explicitly outside the epistemic state machine)
        let mut notes = Vec::new();
        let notes_dir = dir.join("notes");
        if notes_dir.is_dir() {
            let mut entries: Vec<_> = fs::read_dir(&notes_dir)?.filter_map(|e| e.ok()).collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                if !ext.eq_ignore_ascii_case("md")
                    && !ext.eq_ignore_ascii_case("tex")
                    && !ext.eq_ignore_ascii_case("typ")
                {
                    continue;
                }
                let Some(fname) = p.file_name().map(|n| n.to_string_lossy().into_owned()) else {
                    continue;
                };
                let raw_text = fs::read_to_string(&p).unwrap_or_default();
                notes.push(NoteDoc {
                    slug: fname,
                    raw_text,
                    is_tex: ext.eq_ignore_ascii_case("tex"),
                });
            }
        }

        Ok(ThreadData {
            slug: slug.to_string(),
            ws_root: root.to_path_buf(),
            dir: dir.to_path_buf(),
            config,
            conventions,
            sources,
            routes,
            claims,
            evidence,
            invalid_evidence,
            notes,
            parse_errors,
        })
    }

    pub fn evidence_path(&self, thread: &str, claim: &str) -> PathBuf {
        self.root
            .join(".evidence")
            .join(thread)
            .join(format!("{claim}.json"))
    }

    /// Strictly read `.evidence/<thread>/<claim>.json`, failing closed on I/O or JSON parse errors.
    pub fn load_evidence_strict(&self, thread: &str, claim: &str) -> Result<Option<EvidenceFile>> {
        read_evidence_strict(&self.root, thread, claim)
    }

    /// Strict atomic read-modify-write for `.evidence/<thread>/<claim>.json`.
    /// Fails closed if an existing evidence file is unreadable or corrupt, preventing silent wipes.
    pub fn update_evidence_strict<R>(
        &self,
        thread: &str,
        claim: &str,
        f: impl FnOnce(&mut EvidenceFile) -> Result<R>,
    ) -> Result<R> {
        self.update_evidence_strict_if_changed(thread, claim, |ev| Ok((true, f(ev)?)))
    }

    /// Strict atomic read-modify-write that skips writing when the closure reports `changed == false`.
    pub fn update_evidence_strict_if_changed<R>(
        &self,
        thread: &str,
        claim: &str,
        f: impl FnOnce(&mut EvidenceFile) -> Result<(bool, R)>,
    ) -> Result<R> {
        let mut ev = self
            .load_evidence_strict(thread, claim)?
            .unwrap_or_default();
        let (changed, res) = f(&mut ev)?;
        if changed {
            let p = self.evidence_path(thread, claim);
            let data = serde_json::to_string_pretty(&ev)? + "\n";
            atomic_write_bytes(&p, data.as_bytes())?;
        }
        Ok(res)
    }

    #[cfg(test)]
    pub fn load_evidence(&self, thread: &str, claim: &str) -> EvidenceFile {
        let p = self.evidence_path(thread, claim);
        if p.is_file()
            && let Ok(raw) = fs::read_to_string(&p)
            && let Ok(ev) = serde_json::from_str::<EvidenceFile>(&raw)
        {
            return ev;
        }
        EvidenceFile::default()
    }

    #[cfg(test)]
    pub fn save_evidence(&self, thread: &str, claim: &str, ev: &EvidenceFile) -> Result<()> {
        let p = self.evidence_path(thread, claim);
        let data = serde_json::to_string_pretty(ev)? + "\n";
        atomic_write_bytes(&p, data.as_bytes())
    }

    pub fn resolve_runner(&self, thread: &ThreadData, key: &str) -> Option<Vec<String>> {
        thread
            .config
            .runners
            .get(key)
            .or_else(|| self.config.runners.get(key))
            .cloned()
    }

    pub fn resolve_pdf_compiler(&self, thread: &ThreadData) -> Option<Vec<String>> {
        thread
            .config
            .pdf_compiler
            .clone()
            .or_else(|| self.config.pdf_compiler.clone())
    }

    /// Look up any card across threads by `(thread_slug, card_slug)`.
    pub fn card(&self, thread: &str, card: &str) -> Option<&ClaimDoc> {
        self.threads.get(thread).and_then(|td| td.claims.get(card))
    }

    /// Resolve a convention key in `thread`, falling back to workspace-root `conventions.toml`.
    /// Returns `(convention, is_shared)`.
    pub fn resolve_convention(&self, thread: &str, key: &str) -> Option<(&Convention, bool)> {
        if let Some(cv) = self
            .threads
            .get(thread)
            .and_then(|td| td.conventions.symbols.get(key))
        {
            return Some((cv, false));
        }
        self.conventions.symbols.get(key).map(|cv| (cv, true))
    }

    /// Resolve a source ID (`sid`) in `thread` with thread-local `sources.toml` shadowing
    /// workspace-wide `library/index.toml` (matching `resolve_convention` and `merkle.rs`).
    pub fn resolve_source(&self, thread: &str, sid: &str) -> Option<ResolvedSource<'_>> {
        if let Some(src) = self
            .threads
            .get(thread)
            .and_then(|td| td.sources.sources.get(sid))
        {
            return Some(ResolvedSource::ThreadLocal(src));
        }
        self.library
            .index
            .sources
            .get(sid)
            .map(ResolvedSource::Library)
    }

    /// Return merged effective conventions for `thread` (workspace shared + thread-local overrides),
    /// mapping `key -> (&Convention, is_shared, shadows_shared)`.
    pub fn effective_conventions(
        &self,
        thread: &str,
    ) -> BTreeMap<String, (&Convention, bool, bool)> {
        let mut out = BTreeMap::new();
        for (k, cv) in &self.conventions.symbols {
            out.insert(k.clone(), (cv, true, false));
        }
        if let Some(td) = self.threads.get(thread) {
            for (k, cv) in &td.conventions.symbols {
                let shadows = self.conventions.symbols.contains_key(k);
                out.insert(k.clone(), (cv, false, shadows));
            }
        }
        out
    }

    /// Return all active `dead_end` cards across the workspace whose `targets` list explicitly
    /// targets `(thread, card_id)`.
    pub fn dead_ends_targeting(&self, thread: &str, card_id: &str) -> Vec<(&str, &str, &ClaimDoc)> {
        let mut out = Vec::new();
        for (tslug, td) in &self.threads {
            for (cid, doc) in &td.claims {
                if doc.frontmatter.kind != CardKind::DeadEnd
                    || doc.frontmatter.lifecycle != Lifecycle::Active
                {
                    continue;
                }
                let hits = doc
                    .frontmatter
                    .targets
                    .iter()
                    .any(|raw| crate::merkle::parse_card_ref(tslug, raw) == (thread, card_id));
                if hits {
                    out.push((tslug.as_str(), cid.as_str(), doc));
                }
            }
        }
        out
    }

    /// Return active `dead_end` cards relevant to proving `(thread, card_id)`:
    /// all `dead_end` cards explicitly targeting `(thread, card_id)` plus any thread-wide
    /// `dead_end` cards in `thread` whose `targets` list is empty.
    pub fn dead_ends_for_prompt(
        &self,
        thread: &str,
        card_id: &str,
    ) -> Vec<(&str, &str, &ClaimDoc)> {
        let mut out = Vec::new();
        for (tslug, td) in &self.threads {
            for (cid, doc) in &td.claims {
                if doc.frontmatter.kind != CardKind::DeadEnd
                    || doc.frontmatter.lifecycle != Lifecycle::Active
                {
                    continue;
                }
                if tslug == thread && cid == card_id {
                    continue;
                }
                let explicit = doc
                    .frontmatter
                    .targets
                    .iter()
                    .any(|raw| crate::merkle::parse_card_ref(tslug, raw) == (thread, card_id));
                let thread_wide = tslug == thread && doc.frontmatter.targets.is_empty();
                if explicit || thread_wide {
                    out.push((tslug.as_str(), cid.as_str(), doc));
                }
            }
        }
        out
    }

    /// Return active `dead_end` cards that branched out from `(thread, card_id)` via `deps`
    /// (excluding cards already listed under `targets` for `(thread, card_id)`).
    pub fn dead_ends_branching_from(
        &self,
        thread: &str,
        card_id: &str,
    ) -> Vec<(&str, &str, &ClaimDoc)> {
        let mut out = Vec::new();
        for (tslug, td) in &self.threads {
            for (cid, doc) in &td.claims {
                if doc.frontmatter.kind != CardKind::DeadEnd
                    || doc.frontmatter.lifecycle != Lifecycle::Active
                {
                    continue;
                }
                let from_dep = doc
                    .frontmatter
                    .deps
                    .iter()
                    .any(|raw| crate::merkle::parse_card_ref(tslug, raw) == (thread, card_id));
                let also_target = doc
                    .frontmatter
                    .targets
                    .iter()
                    .any(|raw| crate::merkle::parse_card_ref(tslug, raw) == (thread, card_id));
                if from_dep && !also_target {
                    out.push((tslug.as_str(), cid.as_str(), doc));
                }
            }
        }
        out
    }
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

/// Pure helper for choosing default `(dev_driver, referee_driver)` from detected CLIs and API keys.
/// Always prefers subscription CLIs over metered API keys (falling back to API keys only if no CLI
/// is installed), and prefers a cross-family CLI for the referee when multiple CLIs exist.
pub fn detect_default_drivers_from(
    installed_clis: &[(&str, &str)],
    configured_apis: &[(&str, &str)],
) -> (String, String) {
    let (dev, dev_family) = installed_clis
        .first()
        .copied()
        .unwrap_or(("claude-code", "anthropic"));

    let referee = installed_clis
        .iter()
        .find(|(_, fam)| *fam != dev_family)
        .or_else(|| installed_clis.first())
        .map(|(drv, _)| (*drv).to_string())
        .or_else(|| {
            configured_apis
                .iter()
                .find(|(_, fam)| *fam != dev_family)
                .or_else(|| configured_apis.first())
                .map(|(drv, _)| (*drv).to_string())
        })
        .unwrap_or_else(|| "claude-code".to_string());

    (dev.to_string(), referee)
}

/// Choose sensible default `(dev_driver, referee_driver)` based on installed subscription CLIs
/// and API keys, preferring subscription CLIs over metered APIs and cross-family CLIs when available.
pub fn detect_default_drivers() -> (String, String) {
    let cli_candidates = [
        ("claude", "claude-code", "anthropic"),
        ("codex", "codex-cli", "openai"),
        ("agy", "agy-cli", "google"),
        ("gemini", "gemini-cli", "google"),
    ];
    let installed_clis: Vec<(&str, &str)> = cli_candidates
        .iter()
        .filter(|(bin, _, _)| find_executable(bin).is_some())
        .map(|(_, drv, fam)| (*drv, *fam))
        .collect();

    let api_candidates = [
        ("ANTHROPIC_API_KEY", "anthropic-api", "anthropic"),
        ("OPENAI_API_KEY", "openai-api", "openai"),
        ("GEMINI_API_KEY", "gemini-api", "google"),
    ];
    let configured_apis: Vec<(&str, &str)> = api_candidates
        .iter()
        .filter(|(env_k, _, _)| std::env::var(env_k).is_ok_and(|v| !v.trim().is_empty()))
        .map(|(_, drv, fam)| (*drv, *fam))
        .collect();

    detect_default_drivers_from(&installed_clis, &configured_apis)
}

pub const VALID_NIX_TOOLS: &[&str] = &[
    "python", "sympy", "numpy", "scipy", "mpmath", "pari", "sage", "lean4", "elan", "typst", "tex",
];

#[derive(Debug, Clone)]
pub struct InitOptions {
    pub name: String,
    pub thread_slug: String,
    pub mode: VerificationMode,
    pub theme: Option<String>,
    pub tools: Vec<String>,
    pub with_nix: bool,
    pub init_git: bool,
}

#[derive(Debug, Clone, Default)]
pub struct InitReport {
    pub nix_scaffolded: bool,
    pub git_initialized: bool,
    pub tools: Vec<String>,
}

fn default_nix_tools(mode: VerificationMode) -> Vec<String> {
    match mode {
        VerificationMode::Informal => vec!["python".into()],
        VerificationMode::Hybrid => vec!["python".into(), "lean4".into()],
        VerificationMode::Formal => vec!["lean4".into()],
    }
}

fn has_git_ancestor(dir: &Path) -> bool {
    let mut cur = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    loop {
        if cur.join(".git").exists() {
            return true;
        }
        if !cur.pop() {
            return false;
        }
    }
}

fn render_project_flake(name: &str, tools: &[String]) -> String {
    let tools_nix = tools
        .iter()
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(" ");
    let safe_desc = name
        .replace(['\r', '\n'], " ")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace("${", "\\${");
    format!(
        r#"{{
  description = "autocrank math research workspace ({safe_desc})";

  inputs = {{
    autocrank.url = "github:ptem/autocrank";
    nixpkgs.follows = "autocrank/nixpkgs";
  }};

  outputs = {{ self, nixpkgs, autocrank }}:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems f;
    in
    {{
      devShells = forAllSystems (system: {{
        default = autocrank.lib.mkResearchShell {{
          inherit system;
          pkgs = nixpkgs.legacyPackages.${{system}};
          # Available keys: "python" "sympy" "numpy" "scipy" "mpmath" "pari" "sage" "lean4" "elan" "typst" "tex"
          tools = [ {tools_nix} ];
          extraPackages = pkgs: [ ];
        }};
      }});
    }};
}}
"#
    )
}

fn render_workspace_readme(name: &str, with_nix: bool) -> String {
    let nix_block = if with_nix {
        r#"### With Nix (Linux / NixOS / macOS)

```bash
direnv allow          # or: nix develop
autocrank source fetch
autocrank check
autocrank serve
```

### Without Nix (macOS / Linux / WSL)
"#
    } else {
        "### Local setup\n"
    };
    format!(
        r#"# {name}

Mathematics research workspace managed by [autocrank](https://ptem.github.io/autocrank/).

## Quick start (collaborators)

{nix_block}
```bash
# Install prebuilt binary (or from source: cargo install --git https://github.com/ptem/autocrank --locked)
curl -fsSL https://raw.githubusercontent.com/ptem/autocrank/main/install.sh | sh
autocrank doctor         # optional OS-specific install hints for PDF/math tools
autocrank source fetch
autocrank check
autocrank serve
```

Open `http://127.0.0.1:8765` (click **Board** for the full dependency DAG at `/graph`), and run `autocrank next` to see which unblocked cards are ready for work.

## Using with coding agents

Open this repository directly in your agent (keep `autocrank serve` open beside it for live sync):

- **Claude Code:** run `claude` in this folder (`/autocrank-orient`, `/autocrank-ingest`, `/autocrank-decompile`, `/autocrank-referee`; hooks in `.claude/settings.json` run automatically).
- **OpenAI Codex:** run `codex` (or open this folder in the Codex app); reads `AGENTS.md` and `.agents/skills/` automatically.
- **Antigravity:** open this folder directly; reads `AGENTS.md`, `.agents/skills/`, and `.agents/hooks.json`.

## Rules

- Do not edit `.evidence/` by hand — receipts and statement locks are written by `autocrank`.
- Sync progress with `autocrank sync` (or the **Sync** tab at `/sync` in the workbench) instead of raw `git push`/`pull`.
- Put personal scratch notes in your own file under `threads/<thread>/notes/<name>.md` to avoid scratchpad conflicts.
- Full workflow and team docs: [ptem.github.io/autocrank](https://ptem.github.io/autocrank/sharing.html)
"#
    )
}

/// Initialize a clean `autocrank` math research repository with default library options
/// (no implicit `flake.nix` or `git init` — deterministic for tests and programmatic callers).
#[cfg(test)]
pub fn init_workspace(
    root: &Path,
    name: &str,
    thread_slug: &str,
    mode: VerificationMode,
) -> Result<()> {
    init_workspace_with_options(
        root,
        &InitOptions {
            name: name.to_string(),
            thread_slug: thread_slug.to_string(),
            mode,
            theme: None,
            tools: Vec::new(),
            with_nix: false,
            init_git: false,
        },
    )?;
    Ok(())
}

/// Initialize an `autocrank` math research repository with full CLI ergonomics
/// (optional `flake.nix` + `.envrc`, theme, smart Lean runner, and `git init`).
pub fn init_workspace_with_options(root: &Path, opts: &InitOptions) -> Result<InitReport> {
    if !is_valid_slug(&opts.thread_slug) {
        bail!(
            "invalid thread slug `{}` (use lowercase letters, digits, `-`, `_`)",
            opts.thread_slug
        );
    }
    let clean_theme = match opts.theme.as_deref().map(|s| s.trim().to_ascii_lowercase()) {
        None => None,
        Some(ref t) if t.is_empty() || t == "default" => None,
        Some(ref t) if t == "balmer" => Some("balmer".to_string()),
        Some(other) => bail!("unknown theme `{other}` (expected `default` or `balmer`)"),
    };

    let resolved_tools: Vec<String> = if opts.tools.is_empty() {
        default_nix_tools(opts.mode)
    } else {
        let mut out = Vec::new();
        for raw in &opts.tools {
            let t = raw.trim().to_ascii_lowercase();
            if t.is_empty() {
                continue;
            }
            if !VALID_NIX_TOOLS.contains(&t.as_str()) {
                bail!(
                    "unknown tool `{t}` (valid keys: {})",
                    VALID_NIX_TOOLS.join(", ")
                );
            }
            if !out.contains(&t) {
                out.push(t);
            }
        }
        if out.is_empty() {
            default_nix_tools(opts.mode)
        } else {
            out
        }
    };

    fs::create_dir_all(root)?;
    let proj_path = root.join("project.toml");
    if proj_path.exists() {
        bail!("workspace already initialized at {}", proj_path.display());
    }

    let (dev_drv, ref_drv) = detect_default_drivers();
    let mut runners = default_runners();
    if !(root.join("lakefile.lean").exists() || root.join("lakefile.toml").exists()) {
        runners.insert("lean".into(), vec!["lean".into()]);
    }
    let proj = ProjectConfig {
        name: opts.name.clone(),
        description: format!("autocrank mathematics research workspace for {}", opts.name),
        runners,
        default_dev_driver: Some(dev_drv),
        default_referee_driver: Some(ref_drv),
        theme: clean_theme,
        ..ProjectConfig::default()
    };
    fs::write(&proj_path, toml::to_string_pretty(&proj)?)?;
    fs::create_dir_all(root.join(".evidence"))?;

    let gitignore = root.join(".gitignore");
    if !gitignore.exists() {
        fs::write(
            &gitignore,
            ".direnv/\n.autocrank/\n.autocrank-worktrees/\n.ledger/\nlibrary/blobs/\nlibrary/cache/\n.env\n.env.*\ndrivers.toml\nresult\nresult-*\nsite/\n.DS_Store\nThumbs.db\n.venv/\n*.pyc\n__pycache__/\n.lake/\n*.aux\n*.log\n*.out\n*.fls\n*.fdb_latexmk\n*.synctex.gz\n*.toc\n*.bbl\n*.blg\n*.tmp\n",
        )?;
    }
    fs::create_dir_all(root.join("library").join("excerpts"))?;

    let mut report = InitReport {
        tools: resolved_tools.clone(),
        ..InitReport::default()
    };

    if opts.with_nix {
        let flake_path = root.join("flake.nix");
        if !flake_path.exists() {
            fs::write(
                &flake_path,
                render_project_flake(&opts.name, &resolved_tools),
            )?;
            report.nix_scaffolded = true;
        }
        let envrc_path = root.join(".envrc");
        if !envrc_path.exists() {
            fs::write(&envrc_path, "use flake\n")?;
        }
    }

    let readme_path = root.join("README.md");
    if !readme_path.exists() {
        fs::write(
            &readme_path,
            render_workspace_readme(&opts.name, opts.with_nix),
        )?;
    }

    // Scaffold repo-native instructions, Claude Code + Codex + Antigravity skills, and fast hooks.
    crate::harness::write_harness_files(root, &opts.name, false)?;

    create_thread(
        root,
        &opts.thread_slug,
        &format!("{} research thread", opts.thread_slug),
        "State the main research question for this thread here.",
        opts.mode,
    )?;

    if opts.init_git && !has_git_ancestor(root) && find_executable("git").is_some() {
        let ok = std::process::Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(root)
            .output()
            .is_ok_and(|o| o.status.success());
        if ok {
            report.git_initialized = true;
            if root.join("flake.nix").is_file() {
                let _ = std::process::Command::new("git")
                    .args(["add", "flake.nix"])
                    .current_dir(root)
                    .output();
            }
        }
    }

    Ok(report)
}

pub fn create_thread(
    root: &Path,
    slug: &str,
    title: &str,
    question: &str,
    mode: VerificationMode,
) -> Result<()> {
    if !is_valid_slug(slug) || slug == "_excerpts" || slug == "_manuscripts" {
        bail!("invalid thread slug `{slug}`");
    }
    let tdir = root.join("threads").join(slug);
    if tdir.exists() {
        bail!("thread `{slug}` already exists");
    }
    fs::create_dir_all(tdir.join("cards"))?;
    fs::create_dir_all(tdir.join("checks"))?;
    fs::create_dir_all(tdir.join("notes"))?;
    if matches!(mode, VerificationMode::Hybrid | VerificationMode::Formal) {
        fs::create_dir_all(tdir.join("formal"))?;
    }

    let tools = match mode {
        VerificationMode::Informal => vec!["python".into()],
        VerificationMode::Hybrid => vec!["python".into(), "lean4".into()],
        VerificationMode::Formal => vec!["lean4".into()],
    };
    let tc = ThreadConfig {
        title: title.to_string(),
        question: question.to_string(),
        mode,
        tools,
        runners: BTreeMap::new(),
        pdf_compiler: None,
    };
    fs::write(tdir.join("thread.toml"), toml::to_string_pretty(&tc)?)?;

    fs::write(
        tdir.join("conventions.toml"),
        "# Thread-scoped notation and conventions. Duplicate symbol keys fail parsing.\n\
         # Use single-quoted TOML literal strings ('...') for raw LaTeX backslashes.\n\
         # Example:\n\
         # [symbols.q_param]\n\
         # symbol = '$q$'\n\
         # definition = 'Fix your exact normalization here.'\n\
         # katex_macro = ['\\cO', '\\mathcal{O}']\n\n\
         [symbols]\n",
    )?;

    fs::write(
        tdir.join("sources.toml"),
        "# Load-bearing external papers/preprints with explicit provenance.\n\
         # provenance: local_pdf | opened_tex | abstract_only | unrefereed_preprint | recalled_unverified\n\n\
         [sources]\n",
    )?;

    fs::write(
        tdir.join("notes").join("scratch.md"),
        format!(
            "# Scratch & ideas ({slug})\n\n\
             Free-form mathematical notes, hunches, and literature summaries.\n\
             This file sits outside the epistemic state machine; promote solid ideas to `cards/`.\n"
        ),
    )?;
    Ok(())
}

pub fn create_card(
    root: &Path,
    thread: &str,
    slug: &str,
    title: &str,
    kind: CardKind,
) -> Result<PathBuf> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    if !is_valid_slug(slug) {
        bail!("invalid card slug `{slug}`");
    }
    let path = root
        .join("threads")
        .join(thread)
        .join("cards")
        .join(format!("{slug}.md"));
    if path.exists() {
        bail!("card `{thread}/{slug}` already exists");
    }
    let title_toml = toml::Value::String(title.to_string()).to_string();
    let content = match kind {
        CardKind::Claim => format!(
            "+++\n\
             title = {title_toml}\n\
             lifecycle = \"active\"\n\
             deps = []\n\
             conventions = []\n\
             sources = []\n\
             checks = []\n\
             +++\n\n\
             ## Statement\n\n\
             State the precise claim, objects, maps, and reduction to the known classical case.\n\n\
             ## Proof\n\n\
             Write the proof here (or set `proof_file = \"notes/{slug}.tex\"` in frontmatter for a full LaTeX proof).\n\n\
             ## Notes\n\n\
             Working notes, cheapest falsification idea, and most likely failure mode.\n\
             Edits under `## Notes` do not invalidate the Merkle hash.\n"
        ),
        CardKind::Definition => format!(
            "+++\n\
             title = {title_toml}\n\
             kind = \"definition\"\n\
             lifecycle = \"active\"\n\
             deps = []\n\
             conventions = []\n\
             sources = []\n\
             checks = []\n\
             +++\n\n\
             ## Definition\n\n\
             Give the precise setup, objects, assumptions, and constructions here.\n\
             Downstream cards referencing this card in `deps` hash this section into their Merkle hash.\n\n\
             ## Notes\n\n\
             Motivation, source notation comparisons, and edge cases.\n\
             Edits under `## Notes` do not invalidate the Merkle hash.\n"
        ),
        CardKind::Example => format!(
            "+++\n\
             title = {title_toml}\n\
             kind = \"example\"\n\
             lifecycle = \"active\"\n\
             deps = []\n\
             conventions = []\n\
             sources = []\n\
             checks = []\n\
             +++\n\n\
             ## Example\n\n\
             Describe the worked example, toy model, or computational experiment here.\n\
             Bind scripts under `[[checks]]` to reproduce explicit cases or numerical tables.\n\n\
             ## Notes\n\n\
             Observations, parameter regimes, and follow-up experiments.\n\
             Edits under `## Notes` do not invalidate the Merkle hash.\n"
        ),
        CardKind::DeadEnd => format!(
            "+++\n\
             title = {title_toml}\n\
             kind = \"dead_end\"\n\
             lifecycle = \"active\"\n\
             deps = []\n\
             targets = []\n\
             conventions = []\n\
             sources = []\n\
             checks = []\n\
             +++\n\n\
             ## Approach\n\n\
             Describe the strategy, reduction, or conjecture branch attempted here.\n\n\
             ## Obstruction\n\n\
             Record the concrete obstruction, gap, or counterexample explaining why this path failed.\n\n\
             ## Notes\n\n\
             Working notes, failed parameter checks, or references. Hidden from blind referees.\n"
        ),
    };
    fs::write(&path, content)?;
    Ok(path)
}

/// Create a populated `kind = "dead_end"` card with approach, obstruction, optional `revisit_when`,
/// premise `deps` (branched from), and `targets` (claims attacked). Returns `(slug, path)`.
#[expect(
    clippy::too_many_arguments,
    reason = "public card creation helper; refactor into options struct later"
)]
pub fn create_dead_end_card(
    root: &Path,
    thread: &str,
    title: &str,
    approach: &str,
    obstruction: &str,
    revisit_when: Option<&str>,
    deps: Vec<String>,
    targets: Vec<String>,
    explicit_slug: Option<&str>,
) -> Result<(String, PathBuf)> {
    create_dead_end_card_with_notes(
        root,
        thread,
        title,
        approach,
        obstruction,
        revisit_when,
        deps,
        targets,
        explicit_slug,
        None,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "public card creation helper; refactor into options struct later"
)]
pub fn create_dead_end_card_with_notes(
    root: &Path,
    thread: &str,
    title: &str,
    approach: &str,
    obstruction: &str,
    revisit_when: Option<&str>,
    deps: Vec<String>,
    targets: Vec<String>,
    explicit_slug: Option<&str>,
    notes: Option<&str>,
) -> Result<(String, PathBuf)> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    let tdir = root.join("threads").join(thread);
    if !tdir.join("thread.toml").is_file() {
        bail!("unknown thread `{thread}`");
    }
    let cards_dir = tdir.join("cards");
    fs::create_dir_all(&cards_dir)?;
    let slug = match explicit_slug {
        Some(s) if !s.trim().is_empty() => {
            let trimmed = s.trim();
            if !is_valid_slug(trimmed) {
                bail!("invalid card slug `{trimmed}`");
            }
            if cards_dir.join(format!("{trimmed}.md")).exists() {
                bail!("card `{thread}/{trimmed}` already exists");
            }
            trimmed.to_string()
        }
        _ => unique_slug_in(&cards_dir, &slugify(title), ".md"),
    };

    let clean_refs = |vals: Vec<String>| -> Result<Vec<String>> {
        let mut out = Vec::new();
        for raw in vals {
            let v = raw.trim();
            if v.is_empty() {
                continue;
            }
            let (rt, rc) = crate::merkle::parse_card_ref(thread, v);
            if !is_valid_slug(rt) || !is_valid_slug(rc) {
                bail!("invalid card reference `{v}`");
            }
            if rt == thread && rc == slug {
                continue;
            }
            let norm = if rt == thread {
                rc.to_string()
            } else {
                format!("{rt}/{rc}")
            };
            if !out.contains(&norm) {
                out.push(norm);
            }
        }
        Ok(out)
    };

    let fm = ClaimFrontmatter {
        title: title.trim().to_string(),
        kind: CardKind::DeadEnd,
        lifecycle: Lifecycle::Active,
        priority: crate::model::CardPriority::Normal,
        superseded_by: None,
        deps: clean_refs(deps)?,
        targets: clean_refs(targets)?,
        revisit_when: revisit_when
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from),
        conventions: Vec::new(),
        sources: Vec::new(),
        audited_excerpt: None,
        proof_file: None,
        pdf_file: None,
        lean_file: None,
        lean_decls: Vec::new(),
        checks: Vec::new(),
    };
    let app_norm = approach.replace("\r\n", "\n");
    let app_txt = if app_norm.trim().is_empty() {
        "Describe the strategy or branch attempted here.".to_string()
    } else {
        demote_h2_outside_fences(app_norm.trim())
    };
    let obs_norm = obstruction.replace("\r\n", "\n");
    let obs_txt = if obs_norm.trim().is_empty() {
        "Record the concrete obstruction or counterexample here.".to_string()
    } else {
        demote_h2_outside_fences(obs_norm.trim())
    };
    let notes_txt = notes
        .map(|s| s.replace("\r\n", "\n"))
        .map(|s| demote_h2_outside_fences(s.trim()))
        .filter(|s| !s.trim().is_empty())
        .map(|s| format!("{s}\n"))
        .unwrap_or_default();
    let content = format!(
        "+++\n{}+++\n\n## Approach\n\n{app_txt}\n\n## Obstruction\n\n{obs_txt}\n\n## Notes\n\n{notes_txt}",
        toml::to_string_pretty(&fm)?
    );
    let path = cards_dir.join(format!("{slug}.md"));
    fs::write(&path, content)?;
    Ok((slug, path))
}

/// Validate a flat single-segment note filename inside `threads/<thread>/notes/` so provenance
/// references written into `## Notes` cannot inject paths, backticks, or Markdown headings.
fn sanitize_flat_note_name(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 160
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains('`')
        || trimmed.bytes().any(|b| b <= 0x1f || b == 0x7f)
    {
        bail!("invalid source note filename `{trimmed}`");
    }
    Ok(trimmed.to_string())
}

/// Create a card from just a title, auto-deriving a unique slug. Returns `(slug, path)`.
pub fn create_card_from_title(
    root: &Path,
    thread: &str,
    title: &str,
    kind: CardKind,
    explicit_slug: Option<&str>,
) -> Result<(String, PathBuf)> {
    create_card_with_seed(root, thread, title, kind, explicit_slug, None, None)
}

/// Create a card with optional scratch-note `seed_body` (demoting `## ` headings and closing
/// any unclosed code fence) and optional flat `source_note` provenance recorded under `## Notes`.
pub fn create_card_with_seed(
    root: &Path,
    thread: &str,
    title: &str,
    kind: CardKind,
    explicit_slug: Option<&str>,
    seed_body: Option<&str>,
    source_note: Option<&str>,
) -> Result<(String, PathBuf)> {
    const MAX_SEED_BYTES: usize = 64 * 1024;
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    let clean_title = title.trim();
    if clean_title.is_empty() {
        bail!("card title cannot be empty");
    }
    let tdir = root.join("threads").join(thread);
    if !tdir.join("thread.toml").is_file() {
        bail!("unknown thread `{thread}`");
    }
    let clean_seed = match seed_body {
        Some(raw) => {
            if raw.len() > MAX_SEED_BYTES {
                bail!("seed body exceeds 64 KB limit");
            }
            let norm = raw.replace("\r\n", "\n");
            let t = norm.trim();
            if t.is_empty() {
                None
            } else {
                Some(demote_h2_outside_fences(t))
            }
        }
        None => None,
    };
    let note_prov = match source_note.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sn) => {
            let safe = sanitize_flat_note_name(sn)?;
            Some(format!("Promoted from `notes/{safe}`."))
        }
        None => None,
    };

    if kind == CardKind::DeadEnd {
        return create_dead_end_card_with_notes(
            root,
            thread,
            clean_title,
            clean_seed.as_deref().unwrap_or(""),
            "",
            None,
            Vec::new(),
            Vec::new(),
            explicit_slug,
            note_prov.as_deref(),
        );
    }

    let cards_dir = tdir.join("cards");
    fs::create_dir_all(&cards_dir)?;
    let slug = match explicit_slug {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => unique_slug_in(&cards_dir, &slugify(clean_title), ".md"),
    };
    if clean_seed.is_none() && note_prov.is_none() {
        let path = create_card(root, thread, &slug, clean_title, kind)?;
        return Ok((slug, path));
    }
    if !is_valid_slug(&slug) {
        bail!("invalid card slug `{slug}`");
    }
    let path = cards_dir.join(format!("{slug}.md"));
    if path.exists() {
        bail!("card `{thread}/{slug}` already exists");
    }
    let prov_line = note_prov.map(|p| format!("{p}\n")).unwrap_or_default();
    let title_toml = toml::Value::String(clean_title.to_string()).to_string();
    let content = match kind {
        CardKind::Claim => {
            let stmt = clean_seed.as_deref().unwrap_or(
                "State the precise claim, objects, maps, and reduction to the known classical case.",
            );
            format!(
                "+++\n\
                 title = {title_toml}\n\
                 lifecycle = \"active\"\n\
                 deps = []\n\
                 conventions = []\n\
                 sources = []\n\
                 checks = []\n\
                 +++\n\n\
                 ## Statement\n\n\
                 {stmt}\n\n\
                 ## Proof\n\n\
                 Write the proof here (or set `proof_file = \"notes/{slug}.tex\"` in frontmatter for a full LaTeX proof).\n\n\
                 ## Notes\n\n\
                 {prov_line}Working notes, cheapest falsification idea, and most likely failure mode.\n\
                 Edits under `## Notes` do not invalidate the Merkle hash.\n"
            )
        }
        CardKind::Definition => {
            let def_body = clean_seed.as_deref().unwrap_or(
                "Give the precise setup, objects, assumptions, and constructions here.\n\
                 Downstream cards referencing this card in `deps` hash this section into their Merkle hash.",
            );
            format!(
                "+++\n\
                 title = {title_toml}\n\
                 kind = \"definition\"\n\
                 lifecycle = \"active\"\n\
                 deps = []\n\
                 conventions = []\n\
                 sources = []\n\
                 checks = []\n\
                 +++\n\n\
                 ## Definition\n\n\
                 {def_body}\n\n\
                 ## Notes\n\n\
                 {prov_line}Motivation, source notation comparisons, and edge cases.\n\
                 Edits under `## Notes` do not invalidate the Merkle hash.\n"
            )
        }
        CardKind::Example => {
            let ex_body = clean_seed.as_deref().unwrap_or(
                "Describe the worked example, toy model, or computational experiment here.\n\
                 Bind scripts under `[[checks]]` to reproduce explicit cases or numerical tables.",
            );
            format!(
                "+++\n\
                 title = {title_toml}\n\
                 kind = \"example\"\n\
                 lifecycle = \"active\"\n\
                 deps = []\n\
                 conventions = []\n\
                 sources = []\n\
                 checks = []\n\
                 +++\n\n\
                 ## Example\n\n\
                 {ex_body}\n\n\
                 ## Notes\n\n\
                 {prov_line}Observations, parameter regimes, and follow-up experiments.\n\
                 Edits under `## Notes` do not invalidate the Merkle hash.\n"
            )
        }
        CardKind::DeadEnd => unreachable!(),
    };
    fs::write(&path, content)?;
    Ok((slug, path))
}

/// Create a new Markdown, LaTeX, or Typst note in `threads/<thread>/notes/` from a name.
pub fn create_note(root: &Path, thread: &str, name: &str) -> Result<(String, PathBuf)> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    let notes_dir = root.join("threads").join(thread).join("notes");
    fs::create_dir_all(&notes_dir)?;
    let trimmed = name.trim();
    let trimmed_path = Path::new(trimmed);
    let (base, ext) = if trimmed_path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("tex"))
    {
        (&trimmed[..trimmed.len() - 4], ".tex")
    } else if trimmed_path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("typ"))
    {
        (&trimmed[..trimmed.len() - 4], ".typ")
    } else if trimmed_path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("md"))
    {
        (&trimmed[..trimmed.len() - 3], ".md")
    } else {
        (trimmed, ".md")
    };
    let slug = unique_slug_in(&notes_dir, &slugify(base), ext);
    let fname = format!("{slug}{ext}");
    let path = notes_dir.join(&fname);
    let content = match ext {
        ".tex" => format!(
            "\\documentclass[11pt]{{article}}\n\
             \\usepackage{{amsmath,amssymb,amsthm}}\n\
             \\title{{{trimmed}}}\n\
             \\begin{{document}}\n\
             \\maketitle\n\n\
             \\end{{document}}\n"
        ),
        ".typ" => format!("= {trimmed}\n\n"),
        _ => format!("# {trimmed}\n\n"),
    };
    fs::write(&path, content)?;
    Ok((fname, path))
}

/// Safely add or remove an entry in a card's frontmatter array (`deps`, `sources`, or `conventions`)
/// while preserving the card markdown body verbatim. Supports cross-thread `deps = ["other-thread/card"]`.
pub fn update_claim_link(
    root: &Path,
    thread: &str,
    claim: &str,
    field: &str,
    value: &str,
    add: bool,
) -> Result<()> {
    if !is_valid_slug(thread) || !is_valid_slug(claim) {
        bail!("invalid thread or card slug");
    }
    let val = value.trim();
    if val.is_empty() {
        bail!("link value cannot be empty");
    }
    let path = root
        .join("threads")
        .join(thread)
        .join("cards")
        .join(format!("{claim}.md"));
    let raw = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let (mut fm, body) = split_frontmatter(&raw)?;
    if field == "lean_file" {
        if add {
            let thread_dir = root.join("threads").join(thread);
            safe_join(&thread_dir, val)?;
            fm.lean_file = Some(val.to_string());
        } else if fm.lean_file.as_deref() == Some(val) || val == "*" {
            fm.lean_file = None;
        }
        let updated = format!("+++\n{}+++\n{}", toml::to_string_pretty(&fm)?, body);
        fs::write(&path, updated)?;
        return Ok(());
    }
    let (list, norm_val) = match field {
        "deps" | "targets" => {
            if add && field == "targets" && fm.kind != CardKind::DeadEnd {
                bail!("`targets` can only be added on `kind = \"dead_end\"` cards");
            }
            let (dep_t, dep_c) = crate::merkle::parse_card_ref(thread, val);
            if add && dep_t == thread && dep_c == claim {
                bail!("card cannot reference itself in `{field}`");
            }
            if add && (!is_valid_slug(dep_t) || !is_valid_slug(dep_c)) {
                bail!("invalid card reference `{val}`");
            }
            let norm = if dep_t == thread {
                dep_c.to_string()
            } else {
                format!("{dep_t}/{dep_c}")
            };
            let target_vec = if field == "deps" {
                &mut fm.deps
            } else {
                &mut fm.targets
            };
            (target_vec, norm)
        }
        "sources" => {
            if add
                && let Some(ref ae) = fm.audited_excerpt
                && crate::library::parse_source_ref(ae) == crate::library::parse_source_ref(val)
            {
                bail!(
                    "cannot link `{val}` in `sources`: this card already audits it via `audited_excerpt` (citing it as a premise would be circular)"
                );
            }
            (&mut fm.sources, val.to_string())
        }
        "conventions" => (&mut fm.conventions, val.to_string()),
        "lean_decls" => {
            if add && !crate::lean::is_valid_lean_decl_name(val) {
                bail!("invalid Lean declaration name `{val}`");
            }
            (&mut fm.lean_decls, val.to_string())
        }
        _ => bail!("unsupported link field `{field}`"),
    };
    if add {
        if field == "deps" || field == "targets" {
            let target_ref = crate::merkle::parse_card_ref(thread, &norm_val);
            if !list
                .iter()
                .any(|x| crate::merkle::parse_card_ref(thread, x) == target_ref)
            {
                list.push(norm_val);
            }
        } else if field == "sources" {
            let target_ref = crate::library::parse_source_ref(&norm_val);
            if !list
                .iter()
                .any(|x| crate::library::parse_source_ref(x) == target_ref)
            {
                list.push(norm_val);
            }
        } else if !list.iter().any(|x| x == &norm_val) {
            list.push(norm_val);
        }
    } else if field == "deps" || field == "targets" {
        let target_ref = crate::merkle::parse_card_ref(thread, val);
        list.retain(|x| crate::merkle::parse_card_ref(thread, x) != target_ref);
    } else if field == "sources" {
        let target_ref = crate::library::parse_source_ref(val);
        list.retain(|x| crate::library::parse_source_ref(x) != target_ref);
    } else {
        list.retain(|x| x != val);
    }
    let updated = format!("+++\n{}+++\n{}", toml::to_string_pretty(&fm)?, body);
    fs::write(&path, updated)?;
    Ok(())
}

fn load_routes_file(path: &Path) -> Result<RoutesFile> {
    if !path.is_file() {
        return Ok(RoutesFile::default());
    }
    let raw = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    toml::from_str::<RoutesFile>(&raw).with_context(|| format!("parse {}", path.display()))
}

fn save_routes_file(path: &Path, rf: &RoutesFile) -> Result<()> {
    let body = format!(
        "# Thread route board & dead-end log (outside the claim Merkle hash).\n\
         # status: active | parked | dead_end | succeeded\n\n{}",
        toml::to_string_pretty(rf)?
    );
    atomic_write_bytes(path, body.as_bytes())
}

/// Add a new route or dead-end entry to `threads/<thread>/routes.toml`. Returns the assigned slug.
pub fn add_route(
    root: &Path,
    thread: &str,
    explicit_slug: Option<&str>,
    mut entry: RouteEntry,
) -> Result<String> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    let tdir = root.join("threads").join(thread);
    if !tdir.join("thread.toml").is_file() {
        bail!("unknown thread `{thread}`");
    }
    let rpath = tdir.join("routes.toml");
    let mut rf = load_routes_file(&rpath)?;

    let slug = match explicit_slug {
        Some(s) if !s.trim().is_empty() => {
            let trimmed = s.trim();
            if !is_valid_slug(trimmed) {
                bail!("invalid route slug `{trimmed}`");
            }
            if rf.routes.contains_key(trimmed) {
                bail!("route `{thread}/{trimmed}` already exists (use `route set` to update)");
            }
            trimmed.to_string()
        }
        _ => {
            let base = slugify(&entry.title);
            if !rf.routes.contains_key(&base) {
                base
            } else {
                let mut picked = format!("{base}-new");
                for n in 2..1000 {
                    let cand = format!("{base}-{n}");
                    if !rf.routes.contains_key(&cand) {
                        picked = cand;
                        break;
                    }
                }
                picked
            }
        }
    };

    entry.updated_at = Some(chrono::Utc::now());
    rf.routes.insert(slug.clone(), entry);
    save_routes_file(&rpath, &rf)?;
    Ok(slug)
}

/// Update status and optional fields on an existing route in `threads/<thread>/routes.toml`.
pub fn update_route(
    root: &Path,
    thread: &str,
    route_id: &str,
    status: RouteStatus,
    summary: Option<&str>,
    obstacle: Option<&str>,
    revisit_when: Option<&str>,
) -> Result<()> {
    if !is_valid_slug(thread) || !is_valid_slug(route_id) {
        bail!("invalid thread or route slug");
    }
    let rpath = root.join("threads").join(thread).join("routes.toml");
    let mut rf = load_routes_file(&rpath)?;
    let entry = rf
        .routes
        .get_mut(route_id)
        .ok_or_else(|| anyhow!("unknown route `{thread}/{route_id}`"))?;
    entry.status = status;
    if let Some(s) = summary {
        entry.summary = s.trim().to_string();
    }
    if let Some(o) = obstacle {
        entry.obstacle = o.trim().to_string();
    }
    if let Some(r) = revisit_when {
        entry.revisit_when = r.trim().to_string();
    }
    entry.updated_at = Some(chrono::Utc::now());
    save_routes_file(&rpath, &rf)?;
    Ok(())
}

fn upsert_convention_file(
    cpath: &Path,
    key: &str,
    symbol: &str,
    definition: &str,
    katex_macro: Option<(String, String)>,
    source_notation: Option<String>,
) -> Result<()> {
    let mut cf: ConventionsFile = if cpath.is_file() {
        toml::from_str(&fs::read_to_string(cpath)?)
            .with_context(|| format!("parse {}", cpath.display()))?
    } else {
        ConventionsFile::default()
    };
    let clean_macro = match katex_macro {
        Some((k, v)) => {
            let kt = k.trim();
            let vt = v.trim();
            if kt.is_empty() || vt.is_empty() {
                bail!("invalid KaTeX macro: both macro name and expansion must be non-empty");
            }
            Some((kt.to_string(), vt.to_string()))
        }
        None => None,
    };
    let clean_source = source_notation
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    cf.symbols.insert(
        key.to_string(),
        Convention {
            symbol: symbol.trim().to_string(),
            definition: definition.trim().to_string(),
            katex_macro: clean_macro,
            source_notation: clean_source,
        },
    );
    let body = toml::to_string_pretty(&cf)?;
    atomic_write_bytes(cpath, body.as_bytes())?;
    Ok(())
}

/// Add or update a symbol entry in `threads/<thread>/conventions.toml`.
pub fn add_convention(
    root: &Path,
    thread: &str,
    key: &str,
    symbol: &str,
    definition: &str,
    katex_macro: Option<(String, String)>,
    source_notation: Option<String>,
) -> Result<()> {
    if !is_valid_slug(thread) || !is_valid_slug(key) {
        bail!("invalid thread slug `{thread}` or convention key `{key}`");
    }
    let tdir = root.join("threads").join(thread);
    if !tdir.join("thread.toml").is_file() {
        bail!("unknown thread `{thread}`");
    }
    upsert_convention_file(
        &tdir.join("conventions.toml"),
        key,
        symbol,
        definition,
        katex_macro,
        source_notation,
    )
}

/// Add or update a workspace-wide shared symbol entry in `<root>/conventions.toml`.
pub fn add_shared_convention(
    root: &Path,
    key: &str,
    symbol: &str,
    definition: &str,
    katex_macro: Option<(String, String)>,
    source_notation: Option<String>,
) -> Result<()> {
    if !is_valid_slug(key) {
        bail!("invalid convention key `{key}`");
    }
    upsert_convention_file(
        &root.join("conventions.toml"),
        key,
        symbol,
        definition,
        katex_macro,
        source_notation,
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RemoveConventionOutcome {
    pub reverted_override: bool,
}

fn check_convention_unused(ws: &Workspace, scope_thread: Option<&str>, key: &str) -> Result<bool> {
    let is_shared = scope_thread.is_none();
    let reverted_override = !is_shared && ws.conventions.symbols.contains_key(key);
    if reverted_override {
        return Ok(true);
    }
    let mut card_refs = 0usize;
    if is_shared {
        for otd in ws.threads.values() {
            if otd.conventions.symbols.contains_key(key) {
                continue;
            }
            for oc in otd.claims.values() {
                if oc.frontmatter.conventions.iter().any(|k| k == key) {
                    card_refs += 1;
                }
            }
        }
    } else if let Some(thread) = scope_thread
        && let Some(td) = ws.threads.get(thread)
    {
        for oc in td.claims.values() {
            if oc.frontmatter.conventions.iter().any(|k| k == key) {
                card_refs += 1;
            }
        }
    }
    let mut excerpt_refs = 0usize;
    if is_shared {
        for ex_map in ws.library.excerpts.values() {
            for ex_doc in ex_map.values() {
                if ex_doc.frontmatter.conventions.iter().any(|k| k == key) {
                    excerpt_refs += 1;
                }
            }
        }
    }
    if card_refs > 0 || excerpt_refs > 0 {
        bail!(
            "Cannot delete convention `{key}`: still referenced by {card_refs} card(s) and {excerpt_refs} excerpt(s)"
        );
    }
    Ok(false)
}

fn remove_from_convention_file(cpath: &Path, key: &str) -> Result<()> {
    if !cpath.is_file() {
        bail!("convention `{key}` not found in {}", cpath.display());
    }
    let mut cf: ConventionsFile = toml::from_str(&fs::read_to_string(cpath)?)
        .with_context(|| format!("parse {}", cpath.display()))?;
    if cf.symbols.remove(key).is_none() {
        bail!("convention `{key}` not found in {}", cpath.display());
    }
    let body = toml::to_string_pretty(&cf)?;
    atomic_write_bytes(cpath, body.as_bytes())?;
    Ok(())
}

/// Remove a symbol entry from `threads/<thread>/conventions.toml`, blocking removal if cards
/// still reference it unless a workspace-root shared definition takes over.
pub fn remove_convention(root: &Path, thread: &str, key: &str) -> Result<RemoveConventionOutcome> {
    if !is_valid_slug(thread) || !is_valid_slug(key) {
        bail!("invalid thread slug `{thread}` or convention key `{key}`");
    }
    let tdir = root.join("threads").join(thread);
    if !tdir.join("thread.toml").is_file() {
        bail!("unknown thread `{thread}`");
    }
    let ws = Workspace::load(root)?;
    let reverted_override = check_convention_unused(&ws, Some(thread), key)?;
    remove_from_convention_file(&tdir.join("conventions.toml"), key)?;
    Ok(RemoveConventionOutcome { reverted_override })
}

/// Remove a symbol entry from `<root>/conventions.toml`, blocking removal while any non-overriding
/// card or library excerpt references it.
pub fn remove_shared_convention(root: &Path, key: &str) -> Result<RemoveConventionOutcome> {
    if !is_valid_slug(key) {
        bail!("invalid convention key `{key}`");
    }
    let ws = Workspace::load(root)?;
    let reverted_override = check_convention_unused(&ws, None, key)?;
    remove_from_convention_file(&root.join("conventions.toml"), key)?;
    Ok(RemoveConventionOutcome { reverted_override })
}

/// Promote a thread-local convention into `<root>/conventions.toml` and remove the thread copy.
pub fn promote_convention(root: &Path, thread: &str, key: &str) -> Result<()> {
    if !is_valid_slug(thread) || !is_valid_slug(key) {
        bail!("invalid thread slug `{thread}` or convention key `{key}`");
    }
    let tpath = root.join("threads").join(thread).join("conventions.toml");
    if !tpath.is_file() {
        bail!("thread convention `{key}` not found in `{thread}`");
    }
    let mut tcf: ConventionsFile = toml::from_str(&fs::read_to_string(&tpath)?)
        .with_context(|| format!("parse {}", tpath.display()))?;
    let cv = tcf
        .symbols
        .remove(key)
        .ok_or_else(|| anyhow!("thread convention `{key}` not found in `{thread}`"))?;
    upsert_convention_file(
        &root.join("conventions.toml"),
        key,
        &cv.symbol,
        &cv.definition,
        cv.katex_macro,
        cv.source_notation,
    )?;
    atomic_write_bytes(&tpath, toml::to_string_pretty(&tcf)?.as_bytes())?;
    Ok(())
}

/// Normalize a path relative to `base_dir` into a `/`-separated path relative to `ws_root`,
/// stripping `.` segments and rejecting escapes outside `ws_root`.
pub(crate) fn repo_rel_for_abs_path(ws_root: &Path, abs: &Path) -> Option<String> {
    let canon_root = ws_root
        .canonicalize()
        .unwrap_or_else(|_| ws_root.to_path_buf());
    let stripped = abs
        .strip_prefix(&canon_root)
        .or_else(|_| abs.strip_prefix(ws_root))
        .ok()?;
    let mut parts = Vec::new();
    for comp in stripped.components() {
        match comp {
            Component::Normal(s) => parts.push(s.to_string_lossy().to_string()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

pub fn normalize_repo_rel_path(ws_root: &Path, base_dir: &Path, rel: &str) -> Option<String> {
    let joined = safe_join(base_dir, rel).ok()?;
    repo_rel_for_abs_path(ws_root, &joined)
}

fn git_rev_parse_head(root: &Path) -> Option<String> {
    crate::git::resolve_git_dirs(root)?;
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["rev-parse", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if sha.is_empty() { None } else { Some(sha) }
}

fn git_path_in_head(root: &Path, rel_path: &str) -> bool {
    Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["cat-file", "-e", &format!("HEAD:{rel_path}")])
        .output()
        .is_ok_and(|o| o.status.success())
}

/// Returns `Some(HEAD_sha)` when `rel_path` is tracked in `HEAD` and has zero staged, unstaged,
/// or untracked changes relative to `HEAD`.
pub fn git_head_if_file_clean(root: &Path, rel_path: &str) -> Option<String> {
    let head = git_rev_parse_head(root)?;
    if !git_path_in_head(root, rel_path) {
        return None;
    }
    let status = Command::new("git")
        .arg("-C")
        .arg(root)
        .args([
            "status",
            "--porcelain=v1",
            "--untracked-files=all",
            "--",
            rel_path,
        ])
        .output()
        .ok()?;
    if status.status.success() && status.stdout.is_empty() {
        Some(head)
    } else {
        None
    }
}

/// Resolve the local or global Git `user.name` for optional contributor attribution on human
/// sign-offs and excerpt verification receipts. Returns `None` cleanly if Git is unavailable or
/// `user.name` is unset/empty (never blocks sign-off).
pub fn resolve_git_user_name(root: &Path) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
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

/// Returns `Some(HEAD_sha)` when `threads/<thread>/cards/<card_id>.md` is tracked in `HEAD`
/// and every math-relevant path in its transitive dependency/excerpt/check cone (excluding
/// `.evidence/` and `routes.toml`) has zero uncommitted or untracked changes.
pub fn git_head_if_card_cone_clean(ws: &Workspace, thread: &str, card_id: &str) -> Option<String> {
    let head = git_rev_parse_head(&ws.root)?;
    let card_rel = format!("threads/{thread}/cards/{card_id}.md");
    if !git_path_in_head(&ws.root, &card_rel) {
        return None;
    }

    let mut paths: BTreeSet<String> = BTreeSet::new();
    for global in [
        "project.toml",
        "conventions.toml",
        "library/index.toml",
        "lakefile.toml",
        "lakefile.lean",
        "lean-toolchain",
    ] {
        paths.insert(global.to_string());
    }

    let mut visited_cards: BTreeSet<(String, String)> = BTreeSet::new();
    let mut visited_excerpts: BTreeSet<(String, String)> = BTreeSet::new();
    let mut queue: Vec<(String, String)> = vec![(thread.to_string(), card_id.to_string())];

    while let Some((t, c)) = queue.pop() {
        if !visited_cards.insert((t.clone(), c.clone())) {
            continue;
        }
        paths.insert(format!("threads/{t}/thread.toml"));
        paths.insert(format!("threads/{t}/conventions.toml"));
        paths.insert(format!("threads/{t}/sources.toml"));
        paths.insert(format!("threads/{t}/lakefile.toml"));
        paths.insert(format!("threads/{t}/lakefile.lean"));
        paths.insert(format!("threads/{t}/lean-toolchain"));
        paths.insert(format!("threads/{t}/cards/{c}.md"));
        paths.insert(format!("threads/{t}/checks"));
        paths.insert(format!("threads/{t}/formal"));

        let Some(td) = ws.threads.get(&t) else {
            continue;
        };
        let Some(doc) = td.claims.get(&c) else {
            continue;
        };
        if let Some(ref pf) = doc.frontmatter.proof_file {
            let pf_phys = crate::proof_file::proof_file_path_str(Some(&td.dir), pf);
            if let Some(rel) = normalize_repo_rel_path(&ws.root, &td.dir, pf_phys) {
                paths.insert(rel);
            }
            if let Ok(resolved) = crate::proof_file::resolve_proof_file(&td.dir, pf) {
                for inc in &resolved.included_paths {
                    if let Some(rel) = repo_rel_for_abs_path(&ws.root, inc) {
                        paths.insert(rel);
                    }
                }
            }
        }
        if let Some(ref lf) = doc.frontmatter.lean_file {
            if let Some(rel) = normalize_repo_rel_path(&ws.root, &td.dir, lf) {
                paths.insert(rel);
            }
            if let Ok(abs) = safe_join(&td.dir, lf) {
                let cl = crate::lean::resolve_local_lean_imports(&ws.root, &td.dir, &abs, None);
                for imp_rel in cl.imports.keys() {
                    paths.insert(imp_rel.clone());
                }
            }
        }
        for spec in &doc.frontmatter.checks {
            if let Some(rel) = normalize_repo_rel_path(&ws.root, &td.dir, &spec.path) {
                paths.insert(rel);
            }
            if spec.kind == CheckKind::FormalProof
                && let Ok(abs) = safe_join(&td.dir, &spec.path)
            {
                let cl = crate::lean::resolve_local_lean_imports(
                    &ws.root,
                    &td.dir,
                    &abs,
                    spec.module.as_deref(),
                );
                for imp_rel in cl.imports.keys() {
                    paths.insert(imp_rel.clone());
                }
            }
        }
        let ex_seeds: Vec<(String, String)> = doc
            .frontmatter
            .sources
            .iter()
            .filter_map(|raw_src| {
                let (src_id, ex_opt) = crate::library::parse_source_ref(raw_src);
                ex_opt.map(|ex_slug| (src_id.to_string(), ex_slug.to_string()))
            })
            .collect();
        for v in ws.library.walk_excerpt_bfs(ex_seeds, None) {
            if visited_excerpts.insert((v.source_id.clone(), v.excerpt_slug.clone())) {
                paths.insert(format!(
                    "library/excerpts/{}/{}.md",
                    v.source_id, v.excerpt_slug
                ));
            }
        }
        for raw_dep in &doc.frontmatter.deps {
            let (dt, dc) = crate::merkle::parse_card_ref(&t, raw_dep);
            queue.push((dt.to_string(), dc.to_string()));
        }
    }

    let mut cmd = Command::new("git");
    cmd.arg("-C")
        .arg(&ws.root)
        .args(["status", "--porcelain=v1", "--untracked-files=all", "--"]);
    for p in &paths {
        cmd.arg(p);
    }
    let status = cmd.output().ok()?;
    if status.status.success() && status.stdout.is_empty() {
        Some(head)
    } else {
        None
    }
}

/// Outcome returned by `record_human_signoff`.
#[derive(Debug, Clone)]
pub struct HumanSignoffOutcome {
    pub short_hash: String,
    pub signed_by: Option<String>,
    pub waived_gap: bool,
}

/// Structured error returned by `record_human_signoff` so CLI and Web enforce identical
/// sign-off invariants while mapping cleanly to exit errors vs HTTP status codes.
#[derive(Debug)]
pub enum HumanSignoffError {
    NotFound(String),
    Validation(String),
    Conflict(String),
    Internal(anyhow::Error),
}

impl std::fmt::Display for HumanSignoffError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(m) | Self::Validation(m) | Self::Conflict(m) => f.write_str(m),
            Self::Internal(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for HumanSignoffError {}

/// Record human sign-off on `thread/claim`'s current Merkle hash, enforcing uniform override-note,
/// non-waivable `FAIL`, `GAP` waiver, `ABSTAIN`, modified-check, and `Formal`-mode invariants
/// across both `autocrank verify` and web `verify_claim_handler`.
pub fn record_human_signoff(
    ws: &Workspace,
    thread: &str,
    claim: &str,
    note: &str,
    waive_gap: bool,
) -> std::result::Result<HumanSignoffOutcome, HumanSignoffError> {
    let td = ws
        .threads
        .get(thread)
        .ok_or_else(|| HumanSignoffError::NotFound(format!("unknown thread `{thread}`")))?;
    let doc = td
        .claims
        .get(claim)
        .ok_or_else(|| HumanSignoffError::NotFound(format!("unknown claim `{thread}/{claim}`")))?;
    if doc.frontmatter.kind != CardKind::Claim {
        return Err(HumanSignoffError::Validation(format!(
            "card `{thread}/{claim}` has `kind = \"{}\"` — only `claim` cards can be human-verified",
            doc.frontmatter.kind.label()
        )));
    }
    let ws_eval = crate::merkle::evaluate_workspace(ws);
    let st = ws_eval
        .card(thread, claim)
        .ok_or_else(|| HumanSignoffError::NotFound(format!("unknown claim `{thread}/{claim}`")))?;
    let ev_existing = ws
        .load_evidence_strict(thread, claim)
        .map_err(|e| HumanSignoffError::Conflict(e.to_string()))?
        .unwrap_or_default();
    let cur_ref = ev_existing
        .referee
        .as_ref()
        .filter(|r| st.matches_receipt_hash(&r.claim_hash));

    // `FAIL` is never waivable or signable on the current revision.
    if cur_ref.is_some_and(|r| r.verdict == RefereeVerdict::Fail) {
        return Err(HumanSignoffError::Validation(
            "cannot sign off on a FAIL referee verdict; fix the error first".into(),
        ));
    }

    let trimmed_note = note.trim();
    let waived_referee_gap_hash = if waive_gap {
        match cur_ref {
            Some(r) if r.verdict == RefereeVerdict::Abstain => {
                return Err(HumanSignoffError::Validation(
                    "cannot waive an ABSTAIN verdict with `--waive-gap`; sign off directly with a written note explaining your human verification".into(),
                ));
            }
            Some(r) if r.verdict == RefereeVerdict::Gap => {
                if trimmed_note.is_empty() {
                    return Err(HumanSignoffError::Validation(
                        "a written reason is required to waive an open referee gap".into(),
                    ));
                }
                Some(r.finding_hash())
            }
            _ => {
                return Err(HumanSignoffError::Validation(format!(
                    "no open referee GAP on current revision `{}` to waive",
                    st.short_hash
                )));
            }
        }
    } else {
        None
    };

    let mut warnings: Vec<String> = Vec::new();
    let mut push_warn = |msg: String| {
        if !warnings.contains(&msg) {
            warnings.push(msg);
        }
    };
    for te in &st.taint_entries {
        if waive_gap && te.kind == TaintKind::OpenRefereeGap {
            continue;
        }
        push_warn(te.message.clone());
    }
    if waive_gap {
        push_warn("waived referee gap".into());
    }
    if !st.referee_current {
        push_warn("no current referee pass".into());
    } else if cur_ref.is_some_and(|r| r.verdict == RefereeVerdict::Gap) && !waive_gap {
        push_warn("open referee gap on current hash".into());
    } else if cur_ref.is_some_and(|r| r.verdict == RefereeVerdict::Abstain) {
        push_warn("referee abstained on current hash".into());
    }
    if st.has_failed_check {
        push_warn("failed check present".into());
    }
    if st.check_modified_since_referee {
        push_warn("check script modified since last referee pass".into());
    }
    if td.config.mode == VerificationMode::Formal && !st.has_passed_formal {
        push_warn("formal thread missing passing formal_proof check".into());
    }
    if !warnings.is_empty() && trimmed_note.is_empty() {
        return Err(HumanSignoffError::Validation(format!(
            "override reason required ({})",
            warnings.join(", ")
        )));
    }

    let signed_by = resolve_git_user_name(&ws.root);
    ws.update_evidence_strict(thread, claim, |ev| {
        ev.human_signoff = Some(HumanSignoff {
            claim_hash: st.merkle_hash.clone(),
            note: trimmed_note.to_string(),
            signed_at: chrono::Utc::now(),
            signed_by: signed_by.clone(),
            had_override_warnings: warnings,
            waived_referee_gap_hash,
        });
        Ok(())
    })
    .map_err(HumanSignoffError::Internal)?;

    Ok(HumanSignoffOutcome {
        short_hash: st.short_hash.clone(),
        signed_by,
        waived_gap: waive_gap,
    })
}

/// Lock or unlock a card's canonical statement hash inside CLI-owned `.evidence/<thread>/<card>.json`.
/// Returns `Ok(Some(statement_hash))` when locked, or `Ok(None)` when unlocked.
pub fn lock_card_statement(
    ws: &Workspace,
    thread: &str,
    card_id: &str,
    unlock: bool,
) -> Result<Option<String>> {
    let td = ws
        .threads
        .get(thread)
        .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
    let doc = td
        .claims
        .get(card_id)
        .ok_or_else(|| anyhow!("unknown card `{thread}/{card_id}`"))?;
    let cur_sh =
        crate::merkle::compute_card_statement_hash(doc.frontmatter.kind, &doc.statement_section);
    let card_rel = format!("threads/{thread}/cards/{card_id}.md");
    ws.update_evidence_strict_if_changed(thread, card_id, |ev| {
        if unlock {
            let Some(old_sh) = ev.locked_statement_hash.take() else {
                return Ok((false, None));
            };
            let git_sha = git_head_if_file_clean(&ws.root, &card_rel);
            ev.append_statement_history(StatementHistoryEntry {
                from_statement_hash: Some(old_sh),
                to_statement_hash: cur_sh,
                recorded_at: Utc::now(),
                action: StatementAction::Unlock,
                reason: None,
                fidelity: None,
                git_sha,
            });
            Ok((true, None))
        } else {
            if ev.locked_statement_hash.as_deref() == Some(cur_sh.as_str()) {
                return Ok((false, Some(cur_sh)));
            }
            let old_sh = ev.locked_statement_hash.replace(cur_sh.clone());
            let action = if old_sh.is_some() {
                StatementAction::Relock
            } else {
                StatementAction::Lock
            };
            let git_sha = git_head_if_file_clean(&ws.root, &card_rel);
            ev.append_statement_history(StatementHistoryEntry {
                from_statement_hash: old_sh,
                to_statement_hash: cur_sh.clone(),
                recorded_at: Utc::now(),
                action,
                reason: None,
                fidelity: None,
                git_sha,
            });
            Ok((true, Some(cur_sh)))
        }
    })
}

/// Strictly read and parse `.evidence/<thread>/<card_id>.json` if it exists on disk, failing
/// closed on I/O or JSON parse errors (unlike `Workspace::load_evidence`).
pub fn read_evidence_strict(
    root: &Path,
    thread: &str,
    card_id: &str,
) -> Result<Option<EvidenceFile>> {
    let p = root
        .join(".evidence")
        .join(thread)
        .join(format!("{card_id}.json"));
    if !p.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&p).with_context(|| format!("read {}", p.display()))?;
    let ev: EvidenceFile = serde_json::from_str(&raw).with_context(|| {
        format!(
            "parse {} (refusing to bypass evidence checks on corrupt receipt)",
            p.display()
        )
    })?;
    Ok(Some(ev))
}

/// True when `proof_section` is empty or contains only the untouched starter template placeholder
/// written by `create_card(..., CardKind::Claim)`.
pub fn is_starter_proof_placeholder(proof_section: &str) -> bool {
    let non_empty: Vec<&str> = proof_section
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if non_empty.is_empty() {
        return true;
    }
    non_empty.len() == 1
        && non_empty[0]
            .to_ascii_lowercase()
            .starts_with("write the proof here")
}

/// True when a card carries either a non-placeholder inline `## Proof` or a declared `proof_file`.
pub fn has_substantive_proof(doc: &ClaimDoc) -> bool {
    doc.frontmatter
        .proof_file
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || !is_starter_proof_placeholder(&doc.proof_section)
}

fn canonical_primary_heading(kind: CardKind) -> &'static str {
    match kind {
        CardKind::Claim => "Statement",
        CardKind::Definition => "Definition",
        CardKind::Example => "Example",
        CardKind::DeadEnd => "Approach",
    }
}

fn is_starter_obstruction_placeholder(obs: &str) -> bool {
    let t = obs.trim().to_ascii_lowercase();
    t.is_empty() || t.starts_with("record the concrete obstruction")
}

fn rewrite_body_for_kind_change(
    body: &str,
    old_kind: CardKind,
    new_kind: CardKind,
    strip_starter_proof: bool,
) -> String {
    let target_kw = canonical_primary_heading(new_kind);
    let mut fence = FenceState::default();
    let mut replaced_primary = false;
    let mut has_proof_heading = false;
    let mut has_obstruction_heading = false;
    let mut skipping_starter_proof = false;
    let mut capturing_obstruction = false;
    let mut captured_obstruction: Vec<String> = Vec::new();
    let mut capturing_proof = false;
    let mut captured_proof: Vec<String> = Vec::new();
    let mut lines_out: Vec<String> = Vec::new();
    let mut first_notes_idx: Option<usize> = None;

    let archive_obstruction = old_kind == CardKind::DeadEnd && new_kind != CardKind::DeadEnd;
    let archive_proof =
        old_kind == CardKind::Claim && new_kind == CardKind::DeadEnd && !strip_starter_proof;

    for raw_line in body.split_inclusive('\n') {
        let (line_no_nl, nl) = match raw_line.strip_suffix('\n') {
            Some(l) => (l, "\n"),
            None => (raw_line, ""),
        };
        let in_fence = fence.step(line_no_nl);

        if skipping_starter_proof {
            if !in_fence && is_h2_heading(line_no_nl) {
                skipping_starter_proof = false;
            } else {
                continue;
            }
        }
        if capturing_obstruction {
            if !in_fence && is_h2_heading(line_no_nl) {
                capturing_obstruction = false;
            } else {
                captured_obstruction.push(raw_line.to_string());
                continue;
            }
        }
        if capturing_proof {
            if !in_fence && is_h2_heading(line_no_nl) {
                capturing_proof = false;
            } else {
                captured_proof.push(raw_line.to_string());
                continue;
            }
        }

        if !in_fence {
            if !replaced_primary
                && let Some((prefix, _kw, suffix)) = match_h2_keyword(
                    line_no_nl,
                    &["statement", "definition", "example", "approach"],
                )
            {
                replaced_primary = true;
                lines_out.push(format!("{prefix}{target_kw}{suffix}{nl}"));
                continue;
            }
            if match_h2_keyword(line_no_nl, &["proof"]).is_some() {
                if strip_starter_proof {
                    skipping_starter_proof = true;
                    continue;
                }
                if archive_proof {
                    capturing_proof = true;
                    continue;
                }
                has_proof_heading = true;
            } else if match_h2_keyword(line_no_nl, &["obstruction"]).is_some() {
                if archive_obstruction {
                    capturing_obstruction = true;
                    continue;
                }
                has_obstruction_heading = true;
            } else if first_notes_idx.is_none()
                && match_h2_keyword(line_no_nl, &["notes"]).is_some()
            {
                first_notes_idx = Some(lines_out.len());
            }
        }

        lines_out.push(raw_line.to_string());
    }

    // Ensure `## Proof` when converting to Claim, or `## Obstruction` when converting to DeadEnd
    let needed_section = if new_kind == CardKind::Claim && !has_proof_heading {
        Some("## Proof\n\nWrite the proof here.\n\n")
    } else if new_kind == CardKind::DeadEnd && !has_obstruction_heading {
        Some("## Obstruction\n\nRecord the concrete obstruction or counterexample here.\n\n")
    } else {
        None
    };

    if let Some(sec_block) = needed_section {
        if let Some(idx) = first_notes_idx {
            let needs_leading_blank = idx > 0
                && !lines_out[idx - 1].trim().is_empty()
                && !lines_out[idx - 1].ends_with("\n\n");
            if needs_leading_blank {
                lines_out.insert(idx, format!("\n{sec_block}"));
            } else {
                lines_out.insert(idx, sec_block.to_string());
            }
        } else {
            let mut joined = lines_out.concat();
            if !joined.is_empty() && !joined.ends_with('\n') {
                joined.push('\n');
            }
            if !joined.is_empty() && !joined.ends_with("\n\n") {
                joined.push('\n');
            }
            joined.push_str(sec_block.trim_end_matches('\n'));
            joined.push('\n');
            lines_out = vec![joined];
        }
    }

    let mut archived_blocks: Vec<(&'static str, String)> = Vec::new();
    let obs_text = captured_obstruction.concat();
    if archive_obstruction && !is_starter_obstruction_placeholder(&obs_text) {
        archived_blocks.push((
            "Prior obstruction",
            demote_h2_outside_fences(obs_text.trim()),
        ));
    }
    let proof_text = captured_proof.concat();
    if archive_proof && !is_starter_proof_placeholder(&proof_text) {
        archived_blocks.push((
            "Prior proof draft",
            demote_h2_outside_fences(proof_text.trim()),
        ));
    }

    let mut out = lines_out.concat();
    if !archived_blocks.is_empty() {
        let mut snippet = String::new();
        for (heading, content) in archived_blocks {
            snippet.push_str(&format!("### {heading}\n\n{content}\n\n"));
        }
        // Place archived notes inside `## Notes` (before any subsequent non-Notes `## ` section).
        let mut f = FenceState::default();
        let mut in_notes = false;
        let mut insert_byte: Option<usize> = None;
        let mut saw_notes = false;
        let mut offset = 0usize;
        for raw_line in out.split_inclusive('\n') {
            let line_no_nl = raw_line.strip_suffix('\n').unwrap_or(raw_line);
            let fenced = f.step(line_no_nl);
            if !fenced {
                if !saw_notes && match_h2_keyword(line_no_nl, &["notes"]).is_some() {
                    saw_notes = true;
                    in_notes = true;
                } else if in_notes && is_h2_heading(line_no_nl) {
                    insert_byte = Some(offset);
                    break;
                }
            }
            offset += raw_line.len();
        }
        if let Some(pos) = insert_byte {
            let prefix_needs_blank = !out[..pos].ends_with("\n\n");
            let ins = if prefix_needs_blank {
                format!("\n{snippet}")
            } else {
                snippet
            };
            out.insert_str(pos, &ins);
        } else {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            if !saw_notes {
                out.push_str("\n## Notes\n\n");
            } else if !out.ends_with("\n\n") {
                out.push('\n');
            }
            out.push_str(snippet.trim_end_matches('\n'));
            out.push('\n');
        }
    }

    out
}

#[derive(Debug, Clone)]
pub struct SetCardKindOutcome {
    pub old_kind: CardKind,
    pub new_kind: CardKind,
    pub changed: bool,
}

/// Safely convert a card between `claim`, `definition`, and `example`.
/// Fails closed if the card's statement is locked (or `.evidence/` is corrupt), guards against
/// unintentional proof loss when converting off `claim` unless `force = true`, and rewrites ONLY
/// the first non-fenced primary section heading (preserving trailing suffixes, proof, and notes).
pub fn set_card_kind(
    root: &Path,
    thread: &str,
    card_id: &str,
    new_kind: CardKind,
    force: bool,
) -> Result<SetCardKindOutcome> {
    if !is_valid_slug(thread) || !is_valid_slug(card_id) {
        bail!("invalid thread or card slug");
    }
    let path = root
        .join("threads")
        .join(thread)
        .join("cards")
        .join(format!("{card_id}.md"));
    if !path.is_file() {
        bail!("unknown card `{thread}/{card_id}`");
    }

    if let Some(ev) = read_evidence_strict(root, thread, card_id)?
        && ev.locked_statement_hash.is_some()
    {
        bail!(
            "card `{thread}/{card_id}` has a locked statement; unlock it with `autocrank lock-statement --unlock {thread} {card_id}` before changing its kind"
        );
    }

    let raw = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let doc = parse_claim_file(&raw)?;
    let old_kind = doc.frontmatter.kind;
    if old_kind == new_kind {
        return Ok(SetCardKindOutcome {
            old_kind,
            new_kind,
            changed: false,
        });
    }

    let strip_starter_proof = if old_kind == CardKind::Claim && new_kind != CardKind::Claim {
        if has_substantive_proof(&doc) {
            if !force {
                let mut reasons = Vec::new();
                if !is_starter_proof_placeholder(&doc.proof_section) {
                    reasons.push("inline `## Proof`");
                }
                if doc
                    .frontmatter
                    .proof_file
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    reasons.push("frontmatter `proof_file`");
                }
                bail!(
                    "refusing to convert claim `{thread}/{card_id}` to `{}` because it has existing proof content ({}); pass `--force` to convert while keeping the proof text intact",
                    new_kind.label(),
                    reasons.join(" and ")
                );
            }
            false
        } else {
            true
        }
    } else {
        false
    };

    let (mut fm, body) = split_frontmatter(&raw)?;
    fm.kind = new_kind;
    if new_kind != CardKind::Claim {
        fm.priority = crate::model::CardPriority::Normal;
    }
    let new_body = rewrite_body_for_kind_change(&body, old_kind, new_kind, strip_starter_proof);
    let updated = format!("+++\n{}+++\n{}", toml::to_string_pretty(&fm)?, new_body);
    fs::write(&path, updated)?;
    Ok(SetCardKindOutcome {
        old_kind,
        new_kind,
        changed: true,
    })
}

#[derive(Debug, Default, Clone)]
pub struct MigrateRoutesOutcome {
    pub dead_end_cards_created: Vec<String>,
    pub scratch_notes_migrated: usize,
    pub routes_files_removed: usize,
}

/// Migrate legacy `threads/<slug>/routes.toml` registries into second-class `kind = "dead_end"`
/// cards (`dead_end`/`parked`) and `notes/scratch.md` strategy notes (`active`/`succeeded`), then
/// remove the migrated `routes.toml` files.
pub fn migrate_routes(root: &Path) -> Result<MigrateRoutesOutcome> {
    let ws = Workspace::load(root)?;
    let mut out = MigrateRoutesOutcome::default();

    for (slug, td) in &ws.threads {
        let rpath = root.join("threads").join(slug).join("routes.toml");
        if !rpath.is_file() {
            continue;
        }
        let mut scratch_entries: Vec<String> = Vec::new();
        for (rid, r) in &td.routes.routes {
            match r.status {
                RouteStatus::DeadEnd | RouteStatus::Parked => {
                    let cards_dir = root.join("threads").join(slug).join("cards");
                    let desired = if rid.starts_with("dead-") {
                        rid.clone()
                    } else {
                        format!("dead-{rid}")
                    };
                    let card_slug = unique_slug_in(&cards_dir, &desired, ".md");
                    let (created_slug, _) = create_dead_end_card(
                        root,
                        slug,
                        &r.title,
                        &r.summary,
                        &r.obstacle,
                        if r.revisit_when.trim().is_empty() {
                            None
                        } else {
                            Some(r.revisit_when.as_str())
                        },
                        Vec::new(),
                        r.claims.clone(),
                        Some(&card_slug),
                    )?;
                    out.dead_end_cards_created
                        .push(format!("{slug}/{created_slug}"));
                }
                RouteStatus::Active | RouteStatus::Succeeded => {
                    let tag = r.status.label();
                    let mut entry = format!("- **{}** (`{tag}`)", r.title.trim());
                    if !r.summary.trim().is_empty() {
                        entry.push_str(&format!(": {}", r.summary.trim()));
                    }
                    if !r.claims.is_empty() {
                        entry.push_str(&format!(" (claims: `{}`)", r.claims.join("`, `")));
                    }
                    scratch_entries.push(entry);
                }
            }
        }
        if !scratch_entries.is_empty() {
            let scratch_path = root
                .join("threads")
                .join(slug)
                .join("notes")
                .join("scratch.md");
            let mut cur = fs::read_to_string(&scratch_path).unwrap_or_default();
            if !cur.is_empty() && !cur.ends_with('\n') {
                cur.push('\n');
            }
            cur.push_str("\n## Migrated strategy notes (from routes.toml)\n\n");
            for line in &scratch_entries {
                cur.push_str(line);
                cur.push('\n');
            }
            fs::write(&scratch_path, cur)?;
            out.scratch_notes_migrated += scratch_entries.len();
        }
        fs::remove_file(&rpath)?;
        out.routes_files_removed += 1;
    }

    Ok(out)
}

pub(crate) fn demote_h2_outside_fences(raw: &str) -> String {
    let mut fence = FenceState::default();
    let mut out = String::with_capacity(raw.len());
    for raw_line in raw.split_inclusive('\n') {
        let (line_no_nl, nl) = match raw_line.strip_suffix('\n') {
            Some(l) => (l, "\n"),
            None => (raw_line, ""),
        };
        if !fence.step(line_no_nl) {
            let lead_ws = line_no_nl.len() - line_no_nl.trim_start().len();
            if lead_ws <= 3 && line_no_nl[lead_ws..].starts_with("## ") {
                out.push_str(&line_no_nl[..lead_ws]);
                out.push_str("### ");
                out.push_str(&line_no_nl[lead_ws + 3..]);
                out.push_str(nl);
                continue;
            }
        }
        out.push_str(raw_line);
    }
    // Close any unclosed fenced code block so appended `## Proof` / `## Notes` headings stay parsed.
    if let Some((fch, flen)) = fence.active {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        for _ in 0..flen {
            out.push(fch as char);
        }
    }
    out
}

#[derive(Debug, Clone)]
pub struct FromExcerptOutcome {
    pub slug: String,
    pub path: PathBuf,
    pub audited_excerpt: String,
    pub conventions: Vec<String>,
    pub sources: Vec<String>,
    pub warnings: Vec<String>,
    pub direct_citers: Vec<String>,
    pub transitive_citers: Vec<String>,
    pub rewired_citers: Vec<String>,
    pub locked: bool,
}

/// Create a new `claim` card auditing an ingested `library/excerpts/<source>/<slug>.md` theorem.
/// Records `audited_excerpt` (separate from `sources` to avoid circular citations and `suspect`
/// deadlocks), seeds `## Statement` from `ex.verbatim_body`, copies root + transitive context
/// `conventions` (warning on thread-local shadows), and links canonicalized prerequisite `context`
/// excerpts (excluding the audited excerpt itself) in `sources`.
#[cfg(test)]
pub fn create_card_from_excerpt(
    root: &Path,
    thread: &str,
    excerpt_ref: &str,
    explicit_slug: Option<&str>,
    explicit_title: Option<&str>,
    lock: bool,
    force: bool,
) -> Result<FromExcerptOutcome> {
    create_card_from_excerpt_with_rewire(
        root,
        thread,
        excerpt_ref,
        explicit_slug,
        explicit_title,
        lock,
        force,
        false,
    )
}

/// Return all active, non-`DeadEnd` cards across the workspace whose `audited_excerpt` points
/// to `<source_id>#<excerpt_slug>`.
pub fn find_active_audit_cards(
    ws: &Workspace,
    source_id: &str,
    excerpt_slug: &str,
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (ot_slug, otd) in &ws.threads {
        for (oc_id, ocdoc) in &otd.claims {
            if !ocdoc.is_active_work_card() {
                continue;
            }
            if ocdoc
                .frontmatter
                .audited_excerpt
                .as_deref()
                .is_some_and(|raw| {
                    let (s, e) = crate::library::parse_source_ref(raw);
                    s == source_id && e == Some(excerpt_slug)
                })
            {
                out.push((ot_slug.clone(), oc_id.clone()));
            }
        }
    }
    out
}

/// Same as `create_card_from_excerpt`, with an opt-in `rewire` flag that rewrites every direct
/// active non-`DeadEnd` citer from `sources = ["<source>#<excerpt>"]` to `deps = ["<card>"]`.
#[expect(
    clippy::too_many_arguments,
    reason = "public excerpt-promotion helper; refactor into options struct later"
)]
#[expect(
    clippy::too_many_lines,
    reason = "legacy monolith; split incrementally"
)]
pub fn create_card_from_excerpt_with_rewire(
    root: &Path,
    thread: &str,
    excerpt_ref: &str,
    explicit_slug: Option<&str>,
    explicit_title: Option<&str>,
    lock: bool,
    force: bool,
    rewire: bool,
) -> Result<FromExcerptOutcome> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    let ws = Workspace::load(root)?;
    let Some(td) = ws.threads.get(thread) else {
        bail!("unknown thread `{thread}`");
    };

    let (source_id, ex_opt) = crate::library::parse_source_ref(excerpt_ref);
    let Some(ex_slug) = ex_opt else {
        bail!("expected `<source>#<excerpt>` reference, got `{excerpt_ref}`");
    };
    let Some(ex_doc) = ws
        .library
        .excerpts
        .get(source_id)
        .and_then(|m| m.get(ex_slug))
    else {
        bail!("unknown library excerpt `{source_id}#{ex_slug}`");
    };

    let verbatim = ex_doc.verbatim_body.trim();
    if verbatim.is_empty()
        || verbatim
            .to_ascii_lowercase()
            .contains("transcribe the exact theorem statement")
    {
        bail!(
            "excerpt `{source_id}#{ex_slug}` is empty or still contains the untranscribed starter stub; transcribe the statement before creating an audit card"
        );
    }

    let canonical_ae = format!("{source_id}#{ex_slug}");

    if !force {
        let existing_audits: Vec<String> = find_active_audit_cards(&ws, source_id, ex_slug)
            .into_iter()
            .map(|(t, c)| format!("{t}/{c}"))
            .collect();
        if !existing_audits.is_empty() {
            bail!(
                "excerpt `{canonical_ae}` is already audited by active card(s): {} (pass `--force` to create an additional audit card)",
                existing_audits.join(", ")
            );
        }
    }

    let mut warnings = Vec::new();
    let eff_status = ws.library.effective_excerpt_status(source_id, ex_slug);
    if !eff_status.is_verified() {
        if lock {
            warnings.push(format!(
                "locking statement seeded from unverified (`{}`) excerpt `{canonical_ae}`; confirm the transcription against the source before relying on the lock",
                eff_status.prompt_tag()
            ));
        } else {
            warnings.push(format!(
                "excerpt `{canonical_ae}` is currently `{}` (not yet human-verified against the source)",
                eff_status.prompt_tag()
            ));
        }
    }
    if ex_doc.frontmatter.suspect {
        warnings.push(format!(
            "excerpt `{canonical_ae}` is flagged `suspect`; inspect its `## Notes` and confirm exact hypotheses before finalizing"
        ));
    }

    // Collect canonicalized direct prerequisite `context` excerpts (excluding the audited excerpt itself)
    let mut sources_set: BTreeSet<String> = BTreeSet::new();
    for raw_ctx in &ex_doc.frontmatter.context {
        let (csid, cex) = crate::library::resolve_excerpt_context_ref(source_id, raw_ctx);
        if csid == source_id && cex == ex_slug {
            continue;
        }
        if ws
            .library
            .excerpts
            .get(csid)
            .and_then(|m| m.get(cex))
            .is_none()
        {
            warnings.push(format!(
                "prerequisite context excerpt `{csid}#{cex}` referenced by `{canonical_ae}` does not exist in `library/excerpts/`"
            ));
        }
        sources_set.insert(format!("{csid}#{cex}"));
    }

    // Collect root + transitive context `conventions` with explicit cycle protection
    let mut conv_set: BTreeSet<String> = BTreeSet::new();
    let mut visited: BTreeSet<(String, String)> = BTreeSet::new();
    let mut queue: std::collections::VecDeque<(String, String)> = std::collections::VecDeque::new();
    visited.insert((source_id.to_string(), ex_slug.to_string()));
    queue.push_back((source_id.to_string(), ex_slug.to_string()));
    while let Some((cur_sid, cur_slug)) = queue.pop_front() {
        let Some(cur_ex) = ws
            .library
            .excerpts
            .get(&cur_sid)
            .and_then(|m| m.get(&cur_slug))
        else {
            continue;
        };
        for ck in &cur_ex.frontmatter.conventions {
            conv_set.insert(ck.clone());
        }
        for raw_ctx in &cur_ex.frontmatter.context {
            let (csid, cex) = crate::library::resolve_excerpt_context_ref(&cur_sid, raw_ctx);
            if visited.insert((csid.to_string(), cex.to_string())) {
                queue.push_back((csid.to_string(), cex.to_string()));
            }
        }
    }

    for ck in &conv_set {
        let in_root = ws.conventions.symbols.contains_key(ck);
        let in_thread = td.conventions.symbols.contains_key(ck);
        if in_root && in_thread {
            warnings.push(format!(
                "convention `{ck}` is shadowed in `threads/{thread}/conventions.toml`; verify notation matches `{canonical_ae}`"
            ));
        } else if !in_root && in_thread {
            warnings.push(format!(
                "convention `{ck}` referenced by `{canonical_ae}` (or its context) is only defined in `threads/{thread}/conventions.toml`; library excerpts require workspace-root `conventions.toml`"
            ));
        } else if !in_root && !in_thread {
            warnings.push(format!(
                "convention `{ck}` referenced by `{canonical_ae}` (or its context) is not defined in `conventions.toml`"
            ));
        }
    }

    // Discover active non-DeadEnd cards citing this excerpt directly or transitively via excerpt `context`
    let mut direct_citers = Vec::new();
    let mut transitive_citers = Vec::new();
    for (ot_slug, otd) in &ws.threads {
        for (oc_id, ocdoc) in &otd.claims {
            if ocdoc.frontmatter.lifecycle != Lifecycle::Active
                || ocdoc.frontmatter.kind == CardKind::DeadEnd
            {
                continue;
            }
            let direct = ocdoc.frontmatter.sources.iter().any(|raw| {
                let (s, e) = crate::library::parse_source_ref(raw);
                s == source_id && e == Some(ex_slug)
            });
            if direct {
                direct_citers.push(format!("{ot_slug}/{oc_id}"));
                continue;
            }
            let mut seen_c: BTreeSet<(String, String)> = BTreeSet::new();
            let mut q_c: std::collections::VecDeque<(String, String)> =
                std::collections::VecDeque::new();
            for raw in &ocdoc.frontmatter.sources {
                let (s, e_opt) = crate::library::parse_source_ref(raw);
                if let Some(e) = e_opt
                    && seen_c.insert((s.to_string(), e.to_string()))
                {
                    q_c.push_back((s.to_string(), e.to_string()));
                }
            }
            let mut found_trans = false;
            while let Some((cs, ce)) = q_c.pop_front() {
                let Some(cex_doc) = ws.library.excerpts.get(&cs).and_then(|m| m.get(&ce)) else {
                    continue;
                };
                for raw_ctx in &cex_doc.frontmatter.context {
                    let (ns, ne) = crate::library::resolve_excerpt_context_ref(&cs, raw_ctx);
                    if ns == source_id && ne == ex_slug {
                        found_trans = true;
                        break;
                    }
                    if seen_c.insert((ns.to_string(), ne.to_string())) {
                        q_c.push_back((ns.to_string(), ne.to_string()));
                    }
                }
                if found_trans {
                    break;
                }
            }
            if found_trans {
                transitive_citers.push(format!("{ot_slug}/{oc_id}"));
            }
        }
    }
    // Also include active downstream cards depending via `deps` on any direct or context-chain citer.
    let direct_set: BTreeSet<String> = direct_citers.into_iter().collect();
    let mut trans_set: BTreeSet<String> = transitive_citers.into_iter().collect();
    let mut rev_deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (ot_slug, otd) in &ws.threads {
        for (oc_id, ocdoc) in &otd.claims {
            if ocdoc.frontmatter.lifecycle != Lifecycle::Active
                || ocdoc.frontmatter.kind == CardKind::DeadEnd
            {
                continue;
            }
            let child_key = format!("{ot_slug}/{oc_id}");
            for raw_dep in &ocdoc.frontmatter.deps {
                let (dt, dc) = crate::merkle::parse_card_ref(ot_slug, raw_dep);
                rev_deps
                    .entry(format!("{dt}/{dc}"))
                    .or_default()
                    .push(child_key.clone());
            }
        }
    }
    let mut q_dep: std::collections::VecDeque<String> =
        direct_set.iter().chain(trans_set.iter()).cloned().collect();
    let mut seen_dep: BTreeSet<String> = q_dep.iter().cloned().collect();
    while let Some(cur) = q_dep.pop_front() {
        if let Some(children) = rev_deps.get(&cur) {
            for ch in children {
                if seen_dep.insert(ch.clone()) {
                    if !direct_set.contains(ch) {
                        trans_set.insert(ch.clone());
                    }
                    q_dep.push_back(ch.clone());
                }
            }
        }
    }
    let direct_citers: Vec<String> = direct_set.into_iter().collect();
    let transitive_citers: Vec<String> = trans_set.into_iter().collect();

    let title = explicit_title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ex_doc.frontmatter.title.as_str())
        .to_string();

    let cards_dir = td.dir.join("cards");
    fs::create_dir_all(&cards_dir)?;
    let slug = match explicit_slug.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            if !is_valid_slug(s) {
                bail!("invalid card slug `{s}`");
            }
            s.to_string()
        }
        None => unique_slug_in(&cards_dir, ex_slug, ".md"),
    };
    let card_path = cards_dir.join(format!("{slug}.md"));
    if card_path.exists() {
        bail!("card `{thread}/{slug}` already exists");
    }

    let conventions: Vec<String> = conv_set.into_iter().collect();
    let sources: Vec<String> = sources_set.into_iter().collect();
    let fm = ClaimFrontmatter {
        title,
        kind: CardKind::Claim,
        lifecycle: Lifecycle::Active,
        priority: crate::model::CardPriority::Normal,
        superseded_by: None,
        deps: Vec::new(),
        targets: Vec::new(),
        revisit_when: None,
        conventions: conventions.clone(),
        sources: sources.clone(),
        audited_excerpt: Some(canonical_ae.clone()),
        proof_file: None,
        pdf_file: None,
        lean_file: None,
        lean_decls: Vec::new(),
        checks: Vec::new(),
    };

    let seeded_stmt = demote_h2_outside_fences(verbatim);
    let pages_note = ex_doc
        .frontmatter
        .display_locator()
        .map(|loc| format!(" ({loc})"))
        .unwrap_or_default();
    let mut notes_body = format!(
        "Auditing ingested excerpt `{canonical_ae}`{pages_note} (`library/excerpts/{source_id}/{ex_slug}.md`)."
    );
    let raw_ex_notes = ex_doc.notes_section.trim();
    if !raw_ex_notes.is_empty() {
        let safe_ex_notes = demote_h2_outside_fences(raw_ex_notes);
        notes_body.push_str(&format!("\n\n### Notes from excerpt\n\n{safe_ex_notes}"));
    }
    // Pre-read, transform, and serialize all rewire targets in memory before touching disk.
    let mut prepared_rewires: Vec<(PathBuf, String, String, String)> = Vec::new();
    if rewire {
        for citer in &direct_citers {
            let Some((ct, cc)) = citer.split_once('/') else {
                continue;
            };
            if ct == thread && cc == slug {
                continue;
            }
            let Some(ctd) = ws.threads.get(ct) else {
                bail!("rewire target thread `{ct}` not found");
            };
            let citer_path = ctd.dir.join("cards").join(format!("{cc}.md"));
            let raw = fs::read_to_string(&citer_path)
                .with_context(|| format!("read rewire citer {}", citer_path.display()))?;
            let (mut cfm, cbody) = split_frontmatter(&raw)
                .with_context(|| format!("parse frontmatter of rewire citer `{citer}`"))?;
            cfm.sources
                .retain(|x| crate::library::parse_source_ref(x) != (source_id, Some(ex_slug)));
            let dep_ref = if ct == thread {
                slug.clone()
            } else {
                format!("{thread}/{slug}")
            };
            if !cfm
                .deps
                .iter()
                .any(|x| crate::merkle::parse_card_ref(ct, x) == (thread, slug.as_str()))
            {
                cfm.deps.push(dep_ref.clone());
            }
            let serialized = format!("+++\n{}+++\n{}", toml::to_string_pretty(&cfm)?, cbody);
            prepared_rewires.push((citer_path, citer.clone(), dep_ref, serialized));
        }
    }
    let rewired_citers: Vec<String> = prepared_rewires
        .iter()
        .map(|(_, citer, _, _)| citer.clone())
        .collect();

    if rewire && !prepared_rewires.is_empty() {
        notes_body.push_str("\n\n### Rewired direct citers\n");
        for (_, citer, dep_ref, _) in &prepared_rewires {
            notes_body.push_str(&format!(
                "\n- `{citer}` (swapped `{canonical_ae}` -> `{dep_ref}`)"
            ));
        }
    } else if !direct_citers.is_empty() {
        notes_body.push_str("\n\n### Direct citers to rewire after audit\n");
        for citer in &direct_citers {
            if let Some((ct, cc)) = citer.split_once('/') {
                let dep_ref = if ct == thread {
                    slug.clone()
                } else {
                    format!("{thread}/{slug}")
                };
                notes_body.push_str(&format!(
                    "\n- `{citer}`: `autocrank link {ct} {cc} --dep {dep_ref} && autocrank link {ct} {cc} --source {canonical_ae} --unlink`"
                ));
            } else {
                notes_body.push_str(&format!("\n- `{citer}`"));
            }
        }
    }
    notes_body.push_str("\n\nEdits under `## Notes` do not invalidate the Merkle hash.\n");
    let body = format!(
        "\n## Statement\n\n{seeded_stmt}\n\n\
         ## Proof\n\n\
         Write the proof here (or set `proof_file = \"notes/{slug}.tex\"` in frontmatter for a full LaTeX proof).\n\n\
         ## Notes\n\n\
         {notes_body}"
    );
    let content = format!("+++\n{}+++\n{}", toml::to_string_pretty(&fm)?, body);
    fs::write(&card_path, content)?;
    for (citer_path, _, _, serialized) in &prepared_rewires {
        fs::write(citer_path, serialized)
            .with_context(|| format!("write rewired citer {}", citer_path.display()))?;
    }

    let mut locked = false;
    if lock {
        let ws2 = Workspace::load(root)?;
        lock_card_statement(&ws2, thread, &slug, false)?;
        locked = true;
    }

    Ok(FromExcerptOutcome {
        slug,
        path: card_path,
        audited_excerpt: canonical_ae,
        conventions,
        sources,
        warnings,
        direct_citers,
        transitive_citers,
        rewired_citers,
        locked,
    })
}

/// Update `lifecycle` on a card without disturbing its Markdown body or notes.
pub fn set_claim_lifecycle(
    root: &Path,
    thread: &str,
    claim_id: &str,
    lifecycle: Lifecycle,
) -> Result<()> {
    if !is_valid_slug(thread) || !is_valid_slug(claim_id) {
        bail!("invalid thread or card slug");
    }
    let path = root
        .join("threads")
        .join(thread)
        .join("cards")
        .join(format!("{claim_id}.md"));
    let raw = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let (mut fm, body) = split_frontmatter(&raw)?;
    fm.lifecycle = lifecycle;
    let updated = format!("+++\n{}+++\n{}", toml::to_string_pretty(&fm)?, body);
    fs::write(&path, updated)?;
    Ok(())
}

/// Update unhashed `priority` (`high` | `normal` | `low`) on a card without altering its Merkle hash.
pub fn set_claim_priority(
    root: &Path,
    thread: &str,
    claim_id: &str,
    priority: crate::model::CardPriority,
) -> Result<()> {
    if !is_valid_slug(thread) || !is_valid_slug(claim_id) {
        bail!("invalid thread or card slug");
    }
    let path = root
        .join("threads")
        .join(thread)
        .join("cards")
        .join(format!("{claim_id}.md"));
    let raw = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let (mut fm, body) = split_frontmatter(&raw)?;
    if fm.kind != CardKind::Claim && priority != crate::model::CardPriority::Normal {
        bail!(
            "frontier priority only applies to `claim` cards (`{thread}/{claim_id}` is `{}`)",
            fm.kind.label()
        );
    }
    fm.priority = priority;
    let updated = format!("+++\n{}+++\n{}", toml::to_string_pretty(&fm)?, body);
    fs::write(&path, updated)?;
    Ok(())
}

/// Resolve a claim reference by exact slug first, or unique case-insensitive substring on slug/title.
pub fn resolve_claim_ref<'a>(td: &'a ThreadData, query: &str) -> Result<&'a str> {
    let q = query.trim();
    if let Some((k, _)) = td.claims.get_key_value(q) {
        return Ok(k.as_str());
    }
    let ql = q.to_ascii_lowercase();
    let matches: Vec<(&str, &str)> = td
        .claims
        .iter()
        .filter(|(id, doc)| {
            id.to_ascii_lowercase().contains(&ql)
                || doc.frontmatter.title.to_ascii_lowercase().contains(&ql)
        })
        .map(|(id, doc)| (id.as_str(), doc.frontmatter.title.as_str()))
        .collect();
    match matches.len() {
        0 => bail!("no claim matching `{q}` in thread `{}`", td.slug),
        1 => Ok(matches[0].0),
        _ => {
            let list = matches
                .iter()
                .map(|(id, t)| format!("`{id}` ({t})"))
                .collect::<Vec<_>>()
                .join(", ");
            bail!(
                "ambiguous claim `{q}` in thread `{}`; matches: {list}",
                td.slug
            )
        }
    }
}

/// Render a compact, token-budgeted orientation dump for an agent chat (thread overview or expanded single card).
#[expect(
    clippy::too_many_lines,
    reason = "legacy monolith; split incrementally"
)]
pub fn render_thread_context(
    ws: &Workspace,
    thread_slug: &str,
    claim_query: Option<&str>,
) -> Result<String> {
    let td = ws
        .threads
        .get(thread_slug)
        .ok_or_else(|| anyhow!("unknown thread `{thread_slug}`"))?;
    let ws_eval = crate::merkle::evaluate_workspace(ws);
    let eval = &ws_eval.threads[thread_slug];

    let mut out = String::new();
    out.push_str(&format!(
        "# Context: `{}` ({}) — {}\nQuestion: {}\n",
        td.slug, td.config.mode, td.config.title, td.config.question
    ));

    if let Some(q) = claim_query {
        let cid = resolve_claim_ref(td, q)?;
        let doc = &td.claims[cid];
        let st = &eval.states[cid];
        let lock_tag = if st.statement_lock_broken {
            " | LOCK BROKEN"
        } else if st.statement_locked {
            " | LOCKED"
        } else {
            ""
        };
        out.push_str(&format!(
            "\n## Target Card: `{}/{}` ({}) — {}\nState: {} | Hash: {} | Lifecycle: {}{lock_tag}\n",
            td.slug,
            cid,
            doc.frontmatter.kind.label(),
            doc.frontmatter.title,
            st.label,
            st.short_hash,
            doc.frontmatter.lifecycle
        ));
        if !st.taints.is_empty() {
            out.push_str(&format!("Blockers/Flags: {}\n", st.taints.join("; ")));
        }
        if st.check_modified_since_referee {
            out.push_str("Warning: bound check script modified since last blind referee pass.\n");
        }
        if let Some(ref pf) = doc.frontmatter.proof_file {
            out.push_str(&format!("Proof file: `{pf}`\n"));
        }
        if let Some(ref ae) = doc.frontmatter.audited_excerpt {
            out.push_str(&format!("Audited excerpt: `{ae}`\n"));
        }
        let stmt_heading = match doc.frontmatter.kind {
            CardKind::Definition => "Definition",
            CardKind::Example => "Example",
            CardKind::DeadEnd => "Approach",
            CardKind::Claim => "Statement",
        };
        let sec_heading = if doc.frontmatter.kind == CardKind::DeadEnd {
            "Obstruction"
        } else {
            "Proof"
        };
        out.push_str(&format!(
            "\n### {stmt_heading}\n{}\n",
            doc.statement_section
        ));
        if !doc.proof_section.trim().is_empty() {
            out.push_str(&format!("\n### {sec_heading}\n{}\n", doc.proof_section));
        }
        let (_, _, notes_sec) = split_body_sections(&doc.body);
        if !notes_sec.is_empty() {
            out.push_str(&format!("\n### Notes (unhashed)\n{notes_sec}\n"));
        }

        if doc.frontmatter.kind == CardKind::Claim
            && let Some(ev) = td.evidence.get(cid)
            && let Some(ref rr) = ev.referee
        {
            let stale_tag = if st.referee_stale { " [STALE]" } else { "" };
            out.push_str(&format!(
                "\n### Latest Referee ({}{} by {})\n{}\n",
                rr.verdict, stale_tag, rr.reviewer, rr.notes
            ));
        }

        let ev_opt = td.evidence.get(cid);
        let mut shown_failing_receipts: Vec<&CheckReceipt> = Vec::new();
        let slice_tail = |raw: &str, max_lines: usize, max_bytes: usize| -> String {
            let trimmed = raw.trim();
            let lines: Vec<&str> = trimmed.lines().collect();
            let tail_lines = if lines.len() > max_lines {
                lines[lines.len() - max_lines..].join("\n")
            } else {
                trimmed.to_string()
            };
            if tail_lines.len() <= max_bytes {
                tail_lines
            } else {
                let mut start = tail_lines.len() - max_bytes;
                while start < tail_lines.len() && !tail_lines.is_char_boundary(start) {
                    start += 1;
                }
                format!("...{}", &tail_lines[start..])
            }
        };

        if !doc.frontmatter.checks.is_empty() {
            out.push_str("\n### Bound Checks\n");
            for spec in &doc.frontmatter.checks {
                let rec_opt = ev_opt.and_then(|e| e.checks.get(&spec.id));
                match rec_opt {
                    None => {
                        out.push_str(&format!(
                            "- `{}` ({}, `{}`) — UNRUN\n",
                            spec.id,
                            spec.kind.label(),
                            spec.path
                        ));
                    }
                    Some(rec) => {
                        let current =
                            crate::merkle::is_check_receipt_current_for_state(td, spec, rec, st);
                        let status = if !current {
                            if rec.passed {
                                "STALE (last run passed)"
                            } else {
                                "STALE (last run FAILED)"
                            }
                        } else if rec.passed {
                            "PASS"
                        } else {
                            "FAIL"
                        };
                        out.push_str(&format!(
                            "- `{}` ({}, `{}`) — {status} (exit {})\n",
                            spec.id,
                            spec.kind.label(),
                            spec.path,
                            rec.exit_code
                        ));
                        if let Some(ref sig) = rec.lean_signature {
                            out.push_str(&format!("  signature: `{sig}`\n"));
                        }
                        if let Some(ref axioms) = rec.lean_axioms {
                            let ax_disp = if axioms.is_empty() {
                                "none".to_string()
                            } else {
                                axioms.join(", ")
                            };
                            out.push_str(&format!("  axioms: {ax_disp}\n"));
                        }
                        if !rec.passed {
                            shown_failing_receipts.push(rec);
                            if !rec.stderr_tail.trim().is_empty() {
                                let t =
                                    slice_tail(&rec.stderr_tail, 15, 800).replace('\n', "\n    ");
                                out.push_str(&format!("  stderr_tail:\n    {t}\n"));
                            }
                            if !rec.stdout_tail.trim().is_empty() {
                                let t =
                                    slice_tail(&rec.stdout_tail, 15, 800).replace('\n', "\n    ");
                                out.push_str(&format!("  stdout_tail:\n    {t}\n"));
                            }
                        }
                    }
                }
            }
        }

        if let Some(ev) = ev_opt {
            let prior_failures: Vec<&CheckFailureEntry> = ev
                .check_failure_history
                .iter()
                .rev()
                .filter(|entry| {
                    !shown_failing_receipts
                        .iter()
                        .any(|r| entry.matches_receipt(r))
                })
                .collect();
            if !prior_failures.is_empty() {
                out.push_str(&format!(
                    "\n#### Prior Check Failures ({})\n",
                    prior_failures.len()
                ));
                for entry in prior_failures.iter().take(5) {
                    let stmt_lbl = match entry.statement_hash.as_deref() {
                        Some(s) if s == st.statement_hash => "current stmt".to_string(),
                        Some(s) => {
                            let short: String = s.chars().take(7).collect();
                            format!("prior stmt {short}")
                        }
                        None => "stmt unknown".to_string(),
                    };
                    let git_lbl = entry
                        .git_sha
                        .as_deref()
                        .map(|g| {
                            let short: String = g.chars().take(7).collect();
                            format!(", git {short}")
                        })
                        .unwrap_or_default();
                    out.push_str(&format!(
                        "- `{}` ({}, exit {}, {}, {}{})\n",
                        entry.check_id,
                        entry.kind.label(),
                        entry.exit_code,
                        entry.ran_at.format("%Y-%m-%d %H:%M UTC"),
                        stmt_lbl,
                        git_lbl
                    ));
                    if let Some(ref axioms) = entry.lean_axioms {
                        let ax_disp = if axioms.is_empty() {
                            "none".to_string()
                        } else {
                            axioms.join(", ")
                        };
                        out.push_str(&format!("  axioms: {ax_disp}\n"));
                    }
                    if let Some(combined) =
                        format_check_output_tails(&entry.stdout_tail, &entry.stderr_tail)
                    {
                        let t = slice_tail(&combined, 10, 500).replace('\n', "\n    ");
                        out.push_str(&format!("  output:\n    {t}\n"));
                    }
                }
                if prior_failures.len() > 5 {
                    out.push_str(&format!(
                        "- ... and {} earlier failure(s) preserved in `.evidence/`\n",
                        prior_failures.len() - 5
                    ));
                }
            }
        }

        if !doc.frontmatter.deps.is_empty() {
            const MAX_TRANSITIVE_CONTEXT_CARDS: usize = 32;
            let mut visited: std::collections::BTreeSet<(String, String)> =
                std::collections::BTreeSet::new();
            visited.insert((thread_slug.to_string(), cid.to_string()));
            let mut queue: std::collections::VecDeque<(String, String, usize)> =
                std::collections::VecDeque::new();
            let mut cone_entries: Vec<(String, String, usize)> = Vec::new();

            for d in &doc.frontmatter.deps {
                let (dt, dc_id) = crate::merkle::parse_card_ref(thread_slug, d);
                let key = (dt.to_string(), dc_id.to_string());
                if visited.insert(key.clone()) {
                    queue.push_back((key.0, key.1, 1));
                }
            }
            while let Some((ct, cc, depth)) = queue.pop_front() {
                cone_entries.push((ct.clone(), cc.clone(), depth));
                if let Some(dc) = ws.card(&ct, &cc) {
                    for raw_dep in &dc.frontmatter.deps {
                        let (dt, dc_id) = crate::merkle::parse_card_ref(&ct, raw_dep);
                        let key = (dt.to_string(), dc_id.to_string());
                        if visited.insert(key.clone()) {
                            queue.push_back((key.0, key.1, depth + 1));
                        }
                    }
                }
            }

            out.push_str("\n### Upstream Cone (transitive)\n");
            let total_cone = cone_entries.len();
            for (dt, dc_id, depth) in cone_entries.into_iter().take(MAX_TRANSITIVE_CONTEXT_CARDS) {
                let label_id = if dt == thread_slug {
                    dc_id.clone()
                } else {
                    format!("{dt}/{dc_id}")
                };
                let depth_tag = if depth == 1 {
                    "direct".to_string()
                } else {
                    format!("depth {depth}")
                };
                let cap = if depth == 1 { 200 } else { 120 };
                if let (Some(dc), Some(dst)) = (ws.card(&dt, &dc_id), ws_eval.card(&dt, &dc_id)) {
                    let st_one = dc.statement_section.replace('\n', " ");
                    out.push_str(&format!(
                        "- `{label_id}` [{}, {depth_tag}, {}]: {} — {}\n",
                        dst.label,
                        dst.short_hash,
                        dc.frontmatter.title,
                        st_one.chars().take(cap).collect::<String>()
                    ));
                } else {
                    out.push_str(&format!("- `{label_id}` [MISSING, {depth_tag}]\n"));
                }
            }
            if total_cone > MAX_TRANSITIVE_CONTEXT_CARDS {
                out.push_str(&format!(
                    "- … +{} more transitive upstream card(s)\n",
                    total_cone - MAX_TRANSITIVE_CONTEXT_CARDS
                ));
            }
        }

        if !doc.frontmatter.sources.is_empty() {
            out.push_str("\n### Cited Sources & Excerpts\n");
            for raw_ref in &doc.frontmatter.sources {
                let (sid, ex_opt) = crate::library::parse_source_ref(raw_ref);
                if let Some(ex) = ex_opt {
                    if let Some(ed) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) {
                        let status_tag = ws.library.effective_excerpt_status(sid, ex).prompt_tag();
                        let suspect_tag = if ed.frontmatter.suspect {
                            " | SUSPECT"
                        } else {
                            ""
                        };
                        out.push_str(&format!(
                            "- `{raw_ref}` [{status_tag}{suspect_tag}] — {}:\n  {}\n",
                            ed.frontmatter.title,
                            ed.verbatim_body.trim().replace('\n', "\n  ")
                        ));
                        if !ed.notes_section.trim().is_empty() {
                            out.push_str(&format!(
                                "  Notes (unhashed): {}\n",
                                ed.notes_section.trim().replace('\n', "\n  ")
                            ));
                        }
                    } else {
                        out.push_str(&format!("- `{raw_ref}` [MISSING EXCERPT]\n"));
                    }
                } else if let Some(resolved) = ws.resolve_source(thread_slug, sid) {
                    out.push_str(&format!(
                        "- `{sid}` [{}]: {}\n",
                        resolved.provenance().label(),
                        resolved.citation()
                    ));
                } else {
                    out.push_str(&format!("- `{raw_ref}` [UNDEFINED]\n"));
                }
            }
        }

        if !doc.frontmatter.conventions.is_empty() {
            out.push_str("\n### Conventions Used\n");
            for k in &doc.frontmatter.conventions {
                if let Some((cv, is_shared)) = ws.resolve_convention(thread_slug, k) {
                    let scope = if is_shared { " [shared]" } else { "" };
                    let src = cv
                        .source_notation
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|s| format!(" [source: {}]", s.trim()))
                        .unwrap_or_default();
                    out.push_str(&format!(
                        "- `{k}` ({}): {}{scope}{src}\n",
                        cv.symbol, cv.definition
                    ));
                } else {
                    out.push_str(&format!("- `{k}` [UNDEFINED]\n"));
                }
            }
        }

        let mut downstream: Vec<String> = Vec::new();
        for (ot_slug, otd) in &ws.threads {
            for (oid, other) in &otd.claims {
                if other
                    .frontmatter
                    .deps
                    .iter()
                    .any(|x| crate::merkle::parse_card_ref(ot_slug, x) == (thread_slug, cid))
                {
                    if ot_slug == thread_slug {
                        downstream.push(oid.clone());
                    } else {
                        downstream.push(format!("{ot_slug}/{oid}"));
                    }
                }
            }
        }
        if !downstream.is_empty() {
            out.push_str(&format!(
                "\n### Used By (staled on edit)\n- {}\n",
                downstream.join(", ")
            ));
        }

        let rel_routes: Vec<_> = td
            .routes
            .routes
            .iter()
            .filter(|(_, r)| r.claims.iter().any(|c| c == cid))
            .collect();
        if !rel_routes.is_empty() {
            out.push_str("\n### Linked Routes & Dead Ends\n");
            for (rid, r) in rel_routes {
                out.push_str(&format!("- `{rid}` [{}] {}", r.status.label(), r.title));
                if !r.obstacle.trim().is_empty() {
                    out.push_str(&format!(" | obstacle: {}", r.obstacle.trim()));
                }
                out.push('\n');
            }
        }

        let mut card_cited_sources: BTreeSet<String> = BTreeSet::new();
        for raw_ref in &doc.frontmatter.sources {
            let (sid, _) = crate::library::parse_source_ref(raw_ref);
            card_cited_sources.insert(sid.to_string());
        }
        if let Some(ae) = doc.frontmatter.audited_excerpt.as_deref() {
            let (sid, _) = crate::library::parse_source_ref(ae);
            card_cited_sources.insert(sid.to_string());
        }
        let mut tr_doubts: Vec<String> = Vec::new();
        let mut seen_tr_doubts: BTreeSet<String> = BTreeSet::new();
        for sid in &card_cited_sources {
            if let Some(src) = ws.library.index.sources.get(sid)
                && let Some(tr_txt) = read_tracked_transcript_for_questions(&ws.root, sid, src)
            {
                for q in extract_open_questions_from_markdown(&tr_txt) {
                    let line = format!("- `transcript:{sid}`: {q}");
                    if seen_tr_doubts.insert(line.clone()) {
                        tr_doubts.push(line);
                    }
                }
            }
        }
        if !tr_doubts.is_empty() {
            out.push_str("\n### Open Transcript Doubts\n");
            for line in tr_doubts.iter().take(20) {
                out.push_str(&format!("{line}\n"));
            }
            if tr_doubts.len() > 20 {
                out.push_str(&format!("- ... (+{} more)\n", tr_doubts.len() - 20));
            }
        }

        return Ok(out);
    }

    // Thread-level compact overview
    let frontier = crate::merkle::compute_next_frontier(ws, &ws_eval, Some(thread_slug));
    if !frontier.is_empty() {
        out.push_str("\n## Next Unblocked Frontier\n");
        for item in frontier.iter().take(5) {
            let unblocks = if item.unblocks_count > 0 {
                format!(" | unblocks {}", item.unblocks_count)
            } else {
                String::new()
            };
            out.push_str(&format!(
                "- `{}` [{}]{unblocks} — {} ({})\n",
                item.card, item.label, item.title, item.suggested_action
            ));
        }
    }

    out.push_str("\n## Active Cards\n");
    let mut open_questions: Vec<String> = Vec::new();
    let mut seen_questions: BTreeSet<String> = BTreeSet::new();
    let mut active_count = 0usize;
    let mut dead_end_cards: Vec<(&String, &ClaimDoc)> = Vec::new();
    let mut cited_excerpts: BTreeSet<(String, String)> = BTreeSet::new();
    let mut thread_cited_sources: BTreeSet<String> = BTreeSet::new();
    for (id, doc) in &td.claims {
        if doc.frontmatter.lifecycle != Lifecycle::Active {
            continue;
        }
        let (_, _, notes_sec) = split_body_sections(&doc.body);
        for q in extract_open_questions_from_markdown(&notes_sec) {
            let line = format!("- `{id}`: {q}");
            if seen_questions.insert(line.clone()) {
                open_questions.push(line);
            }
        }
        if doc.frontmatter.kind == CardKind::DeadEnd {
            dead_end_cards.push((id, doc));
            continue;
        }
        active_count += 1;
        for raw_src in &doc.frontmatter.sources {
            let (sid, ex_opt) = crate::library::parse_source_ref(raw_src);
            thread_cited_sources.insert(sid.to_string());
            if let Some(ex) = ex_opt {
                cited_excerpts.insert((sid.to_string(), ex.to_string()));
            }
        }
        if let Some(ae) = doc.frontmatter.audited_excerpt.as_deref() {
            let (sid, ex_opt) = crate::library::parse_source_ref(ae);
            thread_cited_sources.insert(sid.to_string());
            if let Some(ex) = ex_opt {
                cited_excerpts.insert((sid.to_string(), ex.to_string()));
            }
        }
        let st = &eval.states[id];
        let kind_tag = doc
            .frontmatter
            .kind
            .short_badge()
            .map(|b| format!("[{b}] "))
            .unwrap_or_default();
        let lock_tag = if st.statement_lock_broken {
            " | LOCK BROKEN"
        } else if st.statement_locked {
            " | LOCKED"
        } else {
            ""
        };
        let flags = if st.taints.is_empty() {
            String::new()
        } else {
            format!(" | FLAGS: {}", st.taints.join("; "))
        };
        out.push_str(&format!(
            "- {kind_tag}`{id}` [{} | {}] {}{lock_tag}{flags}\n",
            st.label, st.short_hash, doc.frontmatter.title
        ));
    }
    if active_count == 0 {
        out.push_str("- (none)\n");
    }

    // Expand cited excerpts via cycle-safe BFS over transitive excerpt `context` links.
    let expand_excerpt_contexts = |seeds: &mut BTreeSet<(String, String)>| {
        let mut q: std::collections::VecDeque<(String, String)> = seeds.iter().cloned().collect();
        while let Some((sid, ex)) = q.pop_front() {
            if let Some(ex_doc) = ws.library.excerpts.get(&sid).and_then(|m| m.get(&ex)) {
                for raw_ctx in &ex_doc.frontmatter.context {
                    let (ns, ne) = crate::library::resolve_excerpt_context_ref(&sid, raw_ctx);
                    let pair = (ns.to_string(), ne.to_string());
                    if seeds.insert(pair.clone()) {
                        q.push_back(pair);
                    }
                }
            }
        }
    };
    expand_excerpt_contexts(&mut cited_excerpts);

    for n in &td.notes {
        if n.is_manuscript() {
            continue;
        }
        for q in extract_open_questions_from_markdown(&n.raw_text) {
            let line = format!("- `notes/{}`: {q}", n.slug);
            if seen_questions.insert(line.clone()) {
                open_questions.push(line);
            }
        }
    }
    // 3. Thread-cited excerpts (+ transitive context)
    for (sid, ex) in &cited_excerpts {
        if let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) {
            for q in extract_open_questions_from_markdown(&ex_doc.notes_section) {
                let line = format!("- `{sid}#{ex}`: {q}");
                if seen_questions.insert(line.clone()) {
                    open_questions.push(line);
                }
            }
        }
    }
    // 4. Thread-cited tracked transcripts
    for (sid, src) in &ws.library.index.sources {
        if !thread_cited_sources.contains(sid) {
            continue;
        }
        if let Some(tr_txt) = read_tracked_transcript_for_questions(&ws.root, sid, src) {
            for q in extract_open_questions_from_markdown(&tr_txt) {
                let line = format!("- `transcript:{sid}`: {q}");
                if seen_questions.insert(line.clone()) {
                    open_questions.push(line);
                }
            }
        }
    }
    // Surface open `[? ...]` doubts from freshly ingested excerpts and transcripts not yet cited
    // (or audited) by any active non-DeadEnd card anywhere in the workspace (ordered AFTER thread-local
    // questions so uncited sources cannot starve thread-local doubts past MAX_QUESTIONS).
    let mut workspace_cited_sources: BTreeSet<String> = BTreeSet::new();
    let mut workspace_cited_excerpts: BTreeSet<(String, String)> = BTreeSet::new();
    for otd in ws.threads.values() {
        for ocdoc in otd.claims.values() {
            if ocdoc.frontmatter.lifecycle != Lifecycle::Active
                || ocdoc.frontmatter.kind == CardKind::DeadEnd
            {
                continue;
            }
            for raw_src in &ocdoc.frontmatter.sources {
                let (sid, ex_opt) = crate::library::parse_source_ref(raw_src);
                workspace_cited_sources.insert(sid.to_string());
                if let Some(ex) = ex_opt {
                    workspace_cited_excerpts.insert((sid.to_string(), ex.to_string()));
                }
            }
            if let Some(ae) = ocdoc.frontmatter.audited_excerpt.as_deref() {
                let (sid, ex_opt) = crate::library::parse_source_ref(ae);
                workspace_cited_sources.insert(sid.to_string());
                if let Some(ex) = ex_opt {
                    workspace_cited_excerpts.insert((sid.to_string(), ex.to_string()));
                }
            }
        }
    }
    expand_excerpt_contexts(&mut workspace_cited_excerpts);

    // 5. Uncited workspace excerpts (Stage 1 / Lane 1 0-CLAIM adopted excerpts)
    for (sid, ex_map) in &ws.library.excerpts {
        for (ex, ex_doc) in ex_map {
            let pair = (sid.clone(), ex.clone());
            if cited_excerpts.contains(&pair) || workspace_cited_excerpts.contains(&pair) {
                continue;
            }
            for q in extract_open_questions_from_markdown(&ex_doc.notes_section) {
                let line = format!("- `{sid}#{ex}`: {q}");
                if seen_questions.insert(line.clone()) {
                    open_questions.push(line);
                }
            }
        }
    }
    // 6. Uncited workspace transcripts
    for (sid, src) in &ws.library.index.sources {
        if thread_cited_sources.contains(sid) || workspace_cited_sources.contains(sid) {
            continue;
        }
        if let Some(tr_txt) = read_tracked_transcript_for_questions(&ws.root, sid, src) {
            for q in extract_open_questions_from_markdown(&tr_txt) {
                let line = format!("- `transcript:{sid}`: {q}");
                if seen_questions.insert(line.clone()) {
                    open_questions.push(line);
                }
            }
        }
    }

    if !open_questions.is_empty() {
        out.push_str("\n## Open Questions (from notes & scratch)\n");
        const MAX_QUESTIONS: usize = 40;
        for q in open_questions.iter().take(MAX_QUESTIONS) {
            out.push_str(&format!("{q}\n"));
        }
        if open_questions.len() > MAX_QUESTIONS {
            out.push_str(&format!(
                "- ... (+{} more)\n",
                open_questions.len() - MAX_QUESTIONS
            ));
        }
    }

    if !dead_end_cards.is_empty() || !td.routes.routes.is_empty() {
        out.push_str("\n## Routes & Dead Ends\n");
        for (id, doc) in &dead_end_cards {
            let (approach, obstruction, _) = split_body_sections(&doc.body);
            let summary = first_nonempty_compact_line(&obstruction, 160)
                .or_else(|| first_nonempty_compact_line(&approach, 160));
            out.push_str(&format!("- [DEAD] `{id}` {}", doc.frontmatter.title));
            if !doc.frontmatter.targets.is_empty() {
                out.push_str(&format!(
                    " | targets: {}",
                    doc.frontmatter.targets.join(", ")
                ));
            }
            if let Some(obs) = summary {
                out.push_str(&format!(" | obstruction: {obs}"));
            }
            if let Some(ref rv) = doc.frontmatter.revisit_when
                && !rv.trim().is_empty()
            {
                out.push_str(&format!(" | revisit: {}", rv.trim()));
            }
            out.push('\n');
        }
        for (rid, r) in &td.routes.routes {
            out.push_str(&format!("- `{rid}` [{}] {}", r.status.label(), r.title));
            if !r.obstacle.trim().is_empty() {
                out.push_str(&format!(" | obstacle: {}", r.obstacle.trim()));
            }
            if !r.revisit_when.trim().is_empty() {
                out.push_str(&format!(" | revisit: {}", r.revisit_when.trim()));
            }
            out.push('\n');
        }
    }

    let eff_convs = ws.effective_conventions(thread_slug);
    if !eff_convs.is_empty() {
        out.push_str("\n## Conventions\n");
        for (k, (cv, is_shared, shadows)) in eff_convs {
            let scope = if is_shared {
                " [shared]"
            } else if shadows {
                " [overrides shared]"
            } else {
                ""
            };
            let src = cv
                .source_notation
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!(" [source: {}]", s.trim()))
                .unwrap_or_default();
            out.push_str(&format!(
                "- `{k}` ({}): {}{scope}{src}\n",
                cv.symbol, cv.definition
            ));
        }
    }

    if !td.notes.is_empty() {
        out.push_str("\n## Notes & Scratch\n");
        for n in &td.notes {
            if n.is_manuscript() {
                out.push_str(&format!("- `notes/{}`\n", n.slug));
                continue;
            }
            let all_headings: Vec<&str> = n
                .raw_text
                .lines()
                .map(str::trim)
                .filter(|l| l.starts_with("## ") || l.starts_with("# "))
                .collect();
            if all_headings.is_empty() {
                out.push_str(&format!("- `notes/{}`\n", n.slug));
            } else {
                const MAX_HEADINGS: usize = 20;
                let shown: Vec<&str> = all_headings.iter().copied().take(MAX_HEADINGS).collect();
                let more = if all_headings.len() > MAX_HEADINGS {
                    format!(" / ... (+{} more)", all_headings.len() - MAX_HEADINGS)
                } else {
                    String::new()
                };
                out.push_str(&format!(
                    "- `notes/{}` ({}{more})\n",
                    n.slug,
                    shown.join(" / ")
                ));
            }
        }
    }

    Ok(out)
}

fn first_nonempty_compact_line(text: &str, max_chars: usize) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let mut out = String::new();
    for (idx, ch) in line.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    Some(out)
}

/// Safely read a tracked Markdown transcript under `library/transcripts/` (symlink-contained, <= 5 MB)
/// so open `[? ...]` doubts from handwritten or lecture transcripts surface in `autocrank context`.
fn read_tracked_transcript_for_questions(
    root: &Path,
    sid: &str,
    src: &crate::model::LibrarySource,
) -> Option<String> {
    const MAX_TRANSCRIPT_BYTES: u64 = 5 * 1024 * 1024;
    let lib_dir = root.join("library");
    let tr_dir = lib_dir.join("transcripts");
    if !tr_dir.is_dir() {
        return None;
    }
    let tr_dir_can = tr_dir.canonicalize().ok()?;
    let default_rel = format!("transcripts/{sid}.md");
    let rel = src.transcript.as_deref().unwrap_or(&default_rel);
    let p = safe_join(&lib_dir, rel).ok()?;
    if !p.is_file() {
        return None;
    }
    let p_can = p.canonicalize().ok()?;
    if !p_can.starts_with(&tr_dir_can) {
        return None;
    }
    let meta = fs::metadata(&p_can).ok()?;
    if meta.len() > MAX_TRANSCRIPT_BYTES {
        return None;
    }
    fs::read_to_string(&p_can).ok()
}

/// Build a self-contained plain-Markdown excerpt packet for web-chatbot copy/paste:
/// source metadata, exact verbatim statement, transitive prerequisite `context` excerpts,
/// referenced root `conventions` (with `source_notation`), and unhashed `## Notes`.
pub fn build_excerpt_context_prompt(
    ws: &Workspace,
    source_id: &str,
    ex_slug: &str,
) -> Option<String> {
    let ex_doc = ws.library.excerpts.get(source_id)?.get(ex_slug)?;
    let src = ws.library.index.sources.get(source_id);
    let mut out = String::new();
    out.push_str(&format!(
        "# Excerpt: {} (`{source_id}#{ex_slug}`)\n",
        ex_doc.frontmatter.title
    ));
    if let Some(s) = src {
        out.push_str(&format!(
            "Source: {} [{} · {}]\n",
            s.citation,
            s.effective_kind().label(),
            s.provenance.label()
        ));
        if let Some(loc) = ex_doc.frontmatter.display_locator() {
            out.push_str(&format!("Locator: {loc}\n"));
        }
        if let Some(u) = crate::library::excerpt_canonical_url(s, &ex_doc.frontmatter) {
            out.push_str(&format!("Link: {u}\n"));
        }
        if let Some(ref ident) = s.identifier
            && !ident.trim().is_empty()
        {
            out.push_str(&format!("Identifier: {}\n", ident.trim()));
        }
    } else if let Some(loc) = ex_doc.frontmatter.display_locator() {
        out.push_str(&format!("Locator: {loc}\n"));
    }
    let ver_lbl = match ws.library.effective_excerpt_status(source_id, ex_slug) {
        crate::library::EffectiveExcerptStatus::Verified => "verified",
        crate::library::EffectiveExcerptStatus::UnreadableReceipt => "invalid verification receipt",
        crate::library::EffectiveExcerptStatus::ModifiedAfterVerify => {
            "modified after verification"
        }
        crate::library::EffectiveExcerptStatus::MissingReceipt => "missing verification receipt",
        crate::library::EffectiveExcerptStatus::OcrUnverified => "ocr_unverified",
        crate::library::EffectiveExcerptStatus::Draft => "draft",
        crate::library::EffectiveExcerptStatus::Missing => "missing",
    };
    let susp = if ex_doc.frontmatter.suspect {
        " · SUSPECT"
    } else {
        ""
    };
    out.push_str(&format!("Status: {ver_lbl}{susp}\n"));

    out.push_str("\n## Statement\n\n");
    out.push_str(ex_doc.verbatim_body.trim());
    out.push('\n');

    // Collect transitive prerequisite context excerpts + shared conventions (cycle-safe)
    let mut visited: BTreeSet<(String, String)> = BTreeSet::new();
    let mut queue: std::collections::VecDeque<(String, String)> = std::collections::VecDeque::new();
    let mut prereqs: Vec<(String, String)> = Vec::new();
    let mut conv_keys: BTreeSet<String> = ex_doc.frontmatter.conventions.iter().cloned().collect();
    visited.insert((source_id.to_string(), ex_slug.to_string()));
    for raw_ctx in &ex_doc.frontmatter.context {
        let (csid, cex) = crate::library::resolve_excerpt_context_ref(source_id, raw_ctx);
        let key = (csid.to_string(), cex.to_string());
        if visited.insert(key.clone()) {
            queue.push_back(key);
        }
    }
    while let Some((csid, cex)) = queue.pop_front() {
        prereqs.push((csid.clone(), cex.clone()));
        if let Some(cdoc) = ws.library.excerpts.get(&csid).and_then(|m| m.get(&cex)) {
            for ck in &cdoc.frontmatter.conventions {
                conv_keys.insert(ck.clone());
            }
            for raw_next in &cdoc.frontmatter.context {
                let (nsid, nex) = crate::library::resolve_excerpt_context_ref(&csid, raw_next);
                let nkey = (nsid.to_string(), nex.to_string());
                if visited.insert(nkey.clone()) {
                    queue.push_back(nkey);
                }
            }
        }
    }

    if !prereqs.is_empty() {
        out.push_str("\n## Prerequisite Context Excerpts\n");
        for (csid, cex) in &prereqs {
            if let Some(cdoc) = ws.library.excerpts.get(csid).and_then(|m| m.get(cex)) {
                let loc = cdoc
                    .frontmatter
                    .display_locator()
                    .map(|l| format!(" ({l})"))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "\n### `{csid}#{cex}` — {}{loc}\n\n{}\n",
                    cdoc.frontmatter.title,
                    cdoc.verbatim_body.trim()
                ));
            } else {
                out.push_str(&format!("\n### `{csid}#{cex}` [MISSING]\n"));
            }
        }
    }

    if !conv_keys.is_empty() {
        out.push_str("\n## Shared Conventions\n");
        for ck in &conv_keys {
            if let Some(cv) = ws.conventions.symbols.get(ck) {
                let src_not = cv
                    .source_notation
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| format!(" [source: {}]", s.trim()))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "- `{ck}` ({}): {}{src_not}\n",
                    cv.symbol, cv.definition
                ));
            } else {
                out.push_str(&format!("- `{ck}` [UNDEFINED IN ROOT conventions.toml]\n"));
            }
        }
    }

    if !ex_doc.notes_section.trim().is_empty() {
        out.push_str("\n## Notes (unhashed)\n\n");
        out.push_str(ex_doc.notes_section.trim());
        out.push('\n');
    }
    Some(out)
}

/// Extract open questions from Markdown prose: line-start `? ...` / `[?] ...` / `[? ...]`
/// and inline `[? ...]` spans outside fenced code blocks, inline code, and `$...$`/`$$...$$` math.
pub fn extract_open_questions_from_markdown(md: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut fence = FenceState::default();
    for raw_line in md.lines() {
        if fence.step(raw_line) {
            continue;
        }

        let stripped = raw_line.trim().trim_start_matches(['-', '*', ' ']);
        if stripped.starts_with("? ")
            || stripped == "?"
            || stripped.starts_with("[?]")
            || stripped.starts_with("[? ")
        {
            out.push(stripped.to_string());
            continue;
        }

        // Scan for inline `[? ...]` outside backticks and `$...$` / `$$...$$` math spans.
        let bytes = raw_line.as_bytes();
        let len = bytes.len();
        let mut i = 0usize;
        let mut math_delim: usize = 0; // 0 = outside math, 1 = `$`, 2 = `$$`
        while i < len {
            let b = bytes[i];
            if b == b'\\' {
                let next_len = raw_line[i + 1..].chars().next().map_or(0, char::len_utf8);
                i += 1 + next_len;
                continue;
            }
            if b == b'`' && math_delim == 0 {
                let run = bytes[i..].iter().take_while(|&&c| c == b'`').count();
                let mut k = i + run;
                let mut closed = None;
                while k < len {
                    if bytes[k] == b'`' {
                        let crun = bytes[k..].iter().take_while(|&&c| c == b'`').count();
                        if crun == run {
                            closed = Some(k + crun);
                            break;
                        }
                        k += crun;
                    } else {
                        k += 1;
                    }
                }
                i = closed.unwrap_or(i + run);
                continue;
            }
            if b == b'$' {
                let is_double = i + 1 < len && bytes[i + 1] == b'$';
                if math_delim == 0 {
                    math_delim = if is_double { 2 } else { 1 };
                    i += math_delim;
                    continue;
                } else if math_delim == 2 && is_double {
                    math_delim = 0;
                    i += 2;
                    continue;
                } else if math_delim == 1 && !is_double {
                    math_delim = 0;
                    i += 1;
                    continue;
                }
                i += 1;
                continue;
            }
            if math_delim == 0
                && b == b'['
                && i + 2 < len
                && bytes[i + 1] == b'?'
                && matches!(bytes[i + 2], b' ' | b']')
            {
                if bytes[i + 2] == b']' {
                    out.push("[?]".to_string());
                    i += 3;
                    continue;
                }
                let mut k = i + 2;
                let mut bracket_depth = 1usize;
                let mut inner_math = 0usize;
                let mut close_idx = None;
                while k < len {
                    let kb = bytes[k];
                    if kb == b'\\' {
                        let next_len = raw_line[k + 1..].chars().next().map_or(0, char::len_utf8);
                        k += 1 + next_len;
                        continue;
                    }
                    if kb == b'`' && inner_math == 0 {
                        let run = bytes[k..].iter().take_while(|&&c| c == b'`').count();
                        let mut ck = k + run;
                        let mut cclosed = None;
                        while ck < len {
                            if bytes[ck] == b'`' {
                                let crun = bytes[ck..].iter().take_while(|&&c| c == b'`').count();
                                if crun == run {
                                    cclosed = Some(ck + crun);
                                    break;
                                }
                                ck += crun;
                            } else {
                                ck += 1;
                            }
                        }
                        k = cclosed.unwrap_or(k + run);
                        continue;
                    }
                    if kb == b'$' {
                        let dbl = k + 1 < len && bytes[k + 1] == b'$';
                        if inner_math == 0 {
                            inner_math = if dbl { 2 } else { 1 };
                            k += inner_math;
                            continue;
                        } else if inner_math == 2 && dbl {
                            inner_math = 0;
                            k += 2;
                            continue;
                        } else if inner_math == 1 && !dbl {
                            inner_math = 0;
                            k += 1;
                            continue;
                        }
                        k += 1;
                        continue;
                    }
                    if inner_math == 0 {
                        if kb == b'[' {
                            bracket_depth += 1;
                        } else if kb == b']' {
                            bracket_depth -= 1;
                            if bracket_depth == 0 {
                                close_idx = Some(k);
                                break;
                            }
                        }
                    }
                    let ch_len = raw_line[k..].chars().next().map_or(1, char::len_utf8);
                    k += ch_len;
                }
                if let Some(end_bracket) = close_idx {
                    let end = end_bracket + 1;
                    let snippet = raw_line[i..end].trim();
                    if snippet.len() >= 3 {
                        out.push(snippet.to_string());
                    }
                    i = end;
                    continue;
                }
            }
            let ch_len = raw_line[i..].chars().next().map_or(1, char::len_utf8);
            i += ch_len;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heading_after_notes_returns_to_hashed_proof_section() {
        let body = "## Statement\n\nS1\n\n## Notes\n\nScratch remark.\n\n## Appendix\n\nImportant lemma.\n";
        let (st, pr, nt) = split_body_sections(body);
        assert_eq!(st, "S1");
        assert_eq!(nt, "Scratch remark.");
        assert!(pr.contains("Important lemma."));
    }

    #[test]
    fn frontmatter_handles_bom_and_trailing_spaces() {
        let raw = "\u{feff}+++  \ntitle = \"BOM test\"\n+++  \n\n## Statement\n\nHi\n";
        let (fm, body) = split_frontmatter(raw).unwrap();
        assert_eq!(fm.title, "BOM test");
        assert!(body.contains("## Statement"));
    }

    #[test]
    fn slugify_generates_clean_unique_slugs() {
        assert_eq!(
            slugify("Upper bound on spectral gap!"),
            "upper-bound-on-spectral-gap"
        );
        assert_eq!(slugify("  $K_3(D)$ = 24?  "), "k-3-d-24");
        let dir = tempfile::tempdir().unwrap();
        init_workspace(dir.path(), "demo", "main", VerificationMode::Hybrid).unwrap();
        assert!(dir.path().join("AGENTS.md").is_file());
        assert!(dir.path().join("CLAUDE.md").is_file());
        let (s1, _) =
            create_card_from_title(dir.path(), "main", "Spectral Gap", CardKind::Claim, None)
                .unwrap();
        let (s2, _) =
            create_card_from_title(dir.path(), "main", "Spectral Gap", CardKind::Claim, None)
                .unwrap();
        assert_eq!(s1, "spectral-gap");
        assert_eq!(s2, "spectral-gap-2");

        // Definition and Example headings parse into statement_section
        let (ds, dp, dn) =
            split_body_sections("## Definition\n\nLet $G$ be a group.\n\n## Notes\n\nUnchecked.\n");
        assert_eq!(ds, "Let $G$ be a group.");
        assert!(dp.is_empty());
        assert_eq!(dn, "Unchecked.");
        let (es, _, _) = split_body_sections("## Example\n\nTake $G = S_3$.\n");
        assert_eq!(es, "Take $G = S_3$.");
    }

    #[test]
    fn one_shot_init_handles_nix_non_nix_theme_tools_and_lean_runner() {
        // 1. Nix project with tools + theme + standalone lean runner + git init
        let d_nix = tempfile::tempdir().unwrap();
        let rep = init_workspace_with_options(
            d_nix.path(),
            &InitOptions {
                name: "shimura-lab".into(),
                thread_slug: "main".into(),
                mode: VerificationMode::Hybrid,
                theme: Some("balmer".into()),
                tools: vec!["python".into(), "lean4".into()],
                with_nix: true,
                init_git: true,
            },
        )
        .unwrap();
        assert!(rep.nix_scaffolded);
        assert!(rep.git_initialized);
        assert!(d_nix.path().join("flake.nix").is_file());
        assert_eq!(
            fs::read_to_string(d_nix.path().join(".envrc")).unwrap(),
            "use flake\n"
        );
        assert!(
            fs::read_to_string(d_nix.path().join(".gitignore"))
                .unwrap()
                .contains(".direnv/")
        );
        let flake = fs::read_to_string(d_nix.path().join("flake.nix")).unwrap();
        assert!(flake.contains("\"python\" \"lean4\""));
        assert!(flake.contains("nixpkgs.follows = \"autocrank/nixpkgs\";"));
        assert!(flake.contains("pkgs = nixpkgs.legacyPackages.${system};"));
        assert!(!flake.contains("nixpkgs.url ="));

        let escaped = render_project_flake("lab ${foo}\n\"bar\"\\baz", &["python".into()]);
        assert!(
            escaped.contains(
                r#"description = "autocrank math research workspace (lab \${foo} \"bar\"\\baz)";"#
            ),
            "unexpected escaped flake description: {escaped}"
        );
        let readme = fs::read_to_string(d_nix.path().join("README.md")).unwrap();
        assert!(readme.contains("# shimura-lab"));
        assert!(readme.contains("install.sh"));
        assert!(readme.contains("autocrank source fetch"));
        assert!(readme.contains("OpenAI Codex"));
        assert!(readme.contains("direnv allow"));
        let ws = Workspace::load(d_nix.path()).unwrap();
        assert_eq!(ws.config.theme.as_deref(), Some("balmer"));
        assert_eq!(ws.config.runners["lean"], vec!["lean".to_string()]);

        // 2. Non-Nix project skips flake.nix and .envrc; respects existing lakefile.toml and README.md
        let d_plain = tempfile::tempdir().unwrap();
        fs::write(d_plain.path().join("lakefile.toml"), "name = \"demo\"\n").unwrap();
        fs::write(d_plain.path().join("README.md"), "# Custom README\n").unwrap();
        let rep2 = init_workspace_with_options(
            d_plain.path(),
            &InitOptions {
                name: "plain-math".into(),
                thread_slug: "main".into(),
                mode: VerificationMode::Formal,
                theme: None,
                tools: vec![],
                with_nix: false,
                init_git: false,
            },
        )
        .unwrap();
        assert!(!rep2.nix_scaffolded);
        assert!(!d_plain.path().join("flake.nix").exists());
        assert!(!d_plain.path().join(".envrc").exists());
        assert_eq!(
            fs::read_to_string(d_plain.path().join("README.md")).unwrap(),
            "# Custom README\n"
        );
        let ws2 = Workspace::load(d_plain.path()).unwrap();
        assert_eq!(ws2.config.theme, None);
        assert_eq!(
            ws2.config.runners["lean"],
            vec!["lake".to_string(), "env".to_string(), "lean".to_string()]
        );

        // 3. Invalid tool or theme fails fast
        let d_bad = tempfile::tempdir().unwrap();
        assert!(
            init_workspace_with_options(
                d_bad.path(),
                &InitOptions {
                    name: "bad".into(),
                    thread_slug: "main".into(),
                    mode: VerificationMode::Hybrid,
                    theme: None,
                    tools: vec!["pyhton".into()],
                    with_nix: true,
                    init_git: false,
                },
            )
            .is_err()
        );
    }

    #[test]
    fn evidence_loader_skips_manuscript_receipts_and_rejects_unknown_fields() {
        let dir = tempfile::tempdir().unwrap();
        init_workspace(dir.path(), "ms-ev", "main", VerificationMode::Hybrid).unwrap();
        let ms_json = r#"{
  "rel_path": "notes/paper.tex",
  "file_hash": "abc123",
  "verdict": "FAIL",
  "reviewer": "blind-ref",
  "must_fix": ["Missing hypothesis"],
  "ignorable": [],
  "summary": "Failed",
  "verified_at": "2026-01-01T00:00:00Z"
}"#;
        // EvidenceFile must refuse ManuscriptVerifyReceipt JSON rather than silently defaulting.
        assert!(serde_json::from_str::<EvidenceFile>(ms_json).is_err());

        let ms_path = dir
            .path()
            .join(".evidence/main/manuscript-notes-paper-tex.json");
        fs::create_dir_all(ms_path.parent().unwrap()).unwrap();
        fs::write(&ms_path, ms_json).unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        assert!(ws.parse_errors.is_empty());
        assert!(ws.threads["main"].parse_errors.is_empty());
        assert!(
            !ws.threads["main"]
                .evidence
                .contains_key("manuscript-notes-paper-tex")
        );

        // Real cards literally slugged `manuscript-*` still load their `.evidence/` receipts and locks.
        create_card(
            dir.path(),
            "main",
            "manuscript-intro",
            "Manuscript Intro Lemma",
            CardKind::Claim,
        )
        .unwrap();
        let ws_lock = Workspace::load(dir.path()).unwrap();
        lock_card_statement(&ws_lock, "main", "manuscript-intro", false).unwrap();
        let ws2 = Workspace::load(dir.path()).unwrap();
        assert!(ws2.parse_errors.is_empty());
        assert!(ws2.threads["main"].parse_errors.is_empty());
        assert!(
            ws2.threads["main"]
                .evidence
                .get("manuscript-intro")
                .and_then(|ev| ev.locked_statement_hash.as_ref())
                .is_some(),
            "card slugged `manuscript-intro` must keep its loaded evidence and statement lock"
        );

        // `_manuscripts` is reserved alongside `_excerpts` for thread creation.
        assert!(
            create_thread(
                dir.path(),
                "_manuscripts",
                "Reserved",
                "",
                VerificationMode::Informal
            )
            .is_err()
        );
    }

    #[test]
    fn default_driver_detection_prefers_subscription_clis_over_metered_apis() {
        // Single CLI + API key: keep CLI for both dev and referee instead of silently picking metered API
        let (dev, ref_d) = detect_default_drivers_from(
            &[("claude-code", "anthropic")],
            &[("openai-api", "openai"), ("anthropic-api", "anthropic")],
        );
        assert_eq!(dev, "claude-code");
        assert_eq!(ref_d, "claude-code");

        // Multiple cross-family CLIs: prefer cross-family CLI for referee
        let (dev2, ref_d2) = detect_default_drivers_from(
            &[("claude-code", "anthropic"), ("codex-cli", "openai")],
            &[("gemini-api", "google")],
        );
        assert_eq!(dev2, "claude-code");
        assert_eq!(ref_d2, "codex-cli");

        // Zero CLIs + configured API: fall back to API
        let (dev3, ref_d3) = detect_default_drivers_from(&[], &[("openai-api", "openai")]);
        assert_eq!(dev3, "claude-code");
        assert_eq!(ref_d3, "openai-api");

        // Nothing installed or configured: subscription-friendly default claude-code
        let (dev4, ref_d4) = detect_default_drivers_from(&[], &[]);
        assert_eq!(dev4, "claude-code");
        assert_eq!(ref_d4, "claude-code");
    }

    #[test]
    fn lock_card_statement_records_history_and_skips_noops() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        let card = root.join("threads/t1/cards/c1.md");
        fs::write(
            &card,
            "+++\ntitle = \"Lock target\"\n+++\n\n## Statement\n\nVersion one statement.\n\n## Proof\n\nProof text.\n",
        )
        .unwrap();

        let ws1 = Workspace::load(root).unwrap();
        // Unlocking an already-unlocked card is a no-op.
        assert_eq!(lock_card_statement(&ws1, "t1", "c1", true).unwrap(), None);
        assert!(ws1.load_evidence("t1", "c1").statement_history.is_empty());

        // Initial lock records Lock (from: None -> S1).
        let s1 = lock_card_statement(&ws1, "t1", "c1", false)
            .unwrap()
            .unwrap();
        // Repeated lock on unchanged statement is a no-op.
        let ws1b = Workspace::load(root).unwrap();
        assert_eq!(
            lock_card_statement(&ws1b, "t1", "c1", false).unwrap(),
            Some(s1.clone())
        );
        let ev1 = ws1b.load_evidence("t1", "c1");
        assert_eq!(ev1.statement_history.len(), 1);
        assert_eq!(ev1.statement_history[0].action, StatementAction::Lock);
        assert_eq!(ev1.statement_history[0].from_statement_hash, None);
        assert_eq!(ev1.statement_history[0].to_statement_hash, s1);

        // Mutate statement -> relock records Relock (Some(S1) -> S2).
        fs::write(
            &card,
            "+++\ntitle = \"Lock target\"\n+++\n\n## Statement\n\nVersion two statement.\n\n## Proof\n\nProof text.\n",
        )
        .unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let s2 = lock_card_statement(&ws2, "t1", "c1", false)
            .unwrap()
            .unwrap();
        assert_ne!(s1, s2);
        let ev2 = ws2.load_evidence("t1", "c1");
        assert_eq!(ev2.statement_history.len(), 2);
        assert_eq!(ev2.statement_history[1].action, StatementAction::Relock);
        assert_eq!(
            ev2.statement_history[1].from_statement_hash.as_deref(),
            Some(s1.as_str())
        );
        assert_eq!(ev2.statement_history[1].to_statement_hash, s2);

        // Mutate again while locked, then unlock -> Unlock records (Some(S2) -> S3).
        fs::write(
            &card,
            "+++\ntitle = \"Lock target\"\n+++\n\n## Statement\n\nVersion three statement.\n\n## Proof\n\nProof text.\n",
        )
        .unwrap();
        let ws3 = Workspace::load(root).unwrap();
        assert_eq!(lock_card_statement(&ws3, "t1", "c1", true).unwrap(), None);
        let ev3 = ws3.load_evidence("t1", "c1");
        assert_eq!(ev3.statement_history.len(), 3);
        assert_eq!(ev3.statement_history[2].action, StatementAction::Unlock);
        assert_eq!(
            ev3.statement_history[2].from_statement_hash.as_deref(),
            Some(s2.as_str())
        );
        assert_ne!(ev3.statement_history[2].to_statement_hash, s2);
    }

    #[test]
    fn split_body_sections_respects_commonmark_fences_and_word_boundaries() {
        let body = "\
## Statement (Theorem 3.1)

Main statement text.

```markdown
## Proof

Fenced proof inside statement must NOT split sections.
```

   ~~~~text
## Notes

Tilde-fenced notes inside statement must NOT split sections.
   ~~~~

## Statements

Not a real statement heading (word boundary rejects plural).

## Proof (Sketch)

Actual proof body with ````inline backtick fence-like text ```` still in proof.

## Notes

Actual notes section.
";
        let (stmt, proof, notes) = split_body_sections(body);
        assert!(stmt.contains("Main statement text."));
        assert!(stmt.contains("Fenced proof inside statement"));
        assert!(stmt.contains("Tilde-fenced notes inside statement"));
        assert!(stmt.contains("## Statements"));
        assert!(proof.contains("Actual proof body"));
        assert!(!proof.contains("Fenced proof inside statement"));
        assert!(notes.contains("Actual notes section."));
        assert!(!notes.contains("Tilde-fenced notes inside statement"));
    }

    #[test]
    fn set_card_kind_safe_rewrite_lock_and_force_rules() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "c1", "Starter Claim", CardKind::Claim).unwrap();

        // 1. Claim with untouched starter proof + trailing heading suffix -> Definition strips starter proof and preserves suffix + fenced ## Proof.
        let p = root.join("threads/t1/cards/c1.md");
        fs::write(
            &p,
            "+++\ntitle = \"Starter Claim\"\nkind = \"claim\"\n+++\n\n## Statement (Theorem 1)\n\nLet $x \\in X$.\n\n```md\n## Proof\nkeep inside fence\n```\n\n## Proof\n\nWrite the proof here (or set `proof_file = \"notes/c1.tex\"` in frontmatter for a full LaTeX proof).\n\n## Notes\n\nKeep note.\n",
        )
        .unwrap();
        let out = set_card_kind(root, "t1", "c1", CardKind::Definition, false).unwrap();
        assert_eq!(out.old_kind, CardKind::Claim);
        assert_eq!(out.new_kind, CardKind::Definition);
        assert!(out.changed);
        let raw_def = fs::read_to_string(&p).unwrap();
        assert!(raw_def.contains("kind = \"definition\""));
        assert!(raw_def.contains("## Definition (Theorem 1)"));
        assert!(raw_def.contains("keep inside fence"));
        assert!(raw_def.contains("## Notes\n\nKeep note."));
        assert!(!raw_def.contains("Write the proof here"));

        // 2. Definition -> Claim rewrites heading preserving suffix and inserts ## Proof before ## Notes.
        let out2 = set_card_kind(root, "t1", "c1", CardKind::Claim, false).unwrap();
        assert!(out2.changed);
        let raw_claim = fs::read_to_string(&p).unwrap();
        assert_eq!(
            parse_claim_file(&raw_claim).unwrap().frontmatter.kind,
            CardKind::Claim
        );
        assert!(!raw_claim.contains("kind = \"definition\""));
        assert!(raw_claim.contains("## Statement (Theorem 1)"));
        let proof_pos = raw_claim.rfind("\n## Proof\n").unwrap();
        let notes_pos = raw_claim.rfind("\n## Notes\n").unwrap();
        assert!(
            proof_pos < notes_pos,
            "inserted ## Proof must precede ## Notes:\n{raw_claim}"
        );

        // 3. Substantive inline proof blocks Claim -> Example without force, succeeds with force and preserves proof.
        fs::write(
            &p,
            "+++\ntitle = \"Starter Claim\"\nkind = \"claim\"\n+++\n\n## Statement\n\n$1 + 1 = 2$.\n\n## Proof\n\nImmediate from successor axiom.\n\n## Notes\n\nKeep.\n",
        )
        .unwrap();
        assert!(
            set_card_kind(root, "t1", "c1", CardKind::Example, false).is_err(),
            "substantive proof must require force"
        );
        let out3 = set_card_kind(root, "t1", "c1", CardKind::Example, true).unwrap();
        assert!(out3.changed);
        let raw_ex = fs::read_to_string(&p).unwrap();
        assert!(raw_ex.contains("kind = \"example\""));
        assert!(raw_ex.contains("## Example"));
        assert!(raw_ex.contains("Immediate from successor axiom."));

        // 4. External proof_file also requires force on downgrade.
        fs::write(
            &p,
            "+++\ntitle = \"External Proof Claim\"\nkind = \"claim\"\nproof_file = \"notes/p.tex\"\n+++\n\n## Statement\n\nClaim statement.\n",
        )
        .unwrap();
        assert!(set_card_kind(root, "t1", "c1", CardKind::Definition, false).is_err());
        let out4 = set_card_kind(root, "t1", "c1", CardKind::Definition, true).unwrap();
        assert!(out4.changed);

        // 5. Locked statement fails closed, and corrupt .evidence JSON also fails closed.
        let ws = Workspace::load(root).unwrap();
        lock_card_statement(&ws, "t1", "c1", false).unwrap();
        assert!(set_card_kind(root, "t1", "c1", CardKind::Claim, true).is_err());

        let ev_path = root.join(".evidence/t1/c1.json");
        fs::write(&ev_path, "{corrupt json").unwrap();
        let err = set_card_kind(root, "t1", "c1", CardKind::Claim, true)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("refusing to bypass evidence checks on corrupt receipt"),
            "corrupt evidence must fail closed, got: {err}"
        );

        // 6. unique_slug_in respects the 64-char slug ceiling even when appending -2.
        let long_base = "a".repeat(64);
        let tmp_dir = tempfile::tempdir().unwrap();
        let s1 = unique_slug_in(tmp_dir.path(), &long_base, ".md");
        assert!(is_valid_slug(&s1));
        fs::write(tmp_dir.path().join(format!("{s1}.md")), "").unwrap();
        let s2 = unique_slug_in(tmp_dir.path(), &long_base, ".md");
        assert!(
            is_valid_slug(&s2),
            "expected valid slug <= 64 chars, got {s2}"
        );
        assert!(s2.ends_with("-2"));
    }

    #[test]
    fn create_card_from_excerpt_context_conventions_cycles_and_lock() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();

        // Add workspace shared conventions + a shadowing thread-local convention.
        add_shared_convention(
            root,
            "g-group",
            "$G$",
            "Finite group",
            None,
            Some("H".to_string()),
        )
        .unwrap();
        add_shared_convention(
            root,
            "k-field",
            "$K$",
            "Algebraically closed field",
            None,
            None,
        )
        .unwrap();
        add_convention(
            root,
            "t1",
            "g-group",
            "$G$",
            "Thread-local override group",
            None,
            None,
        )
        .unwrap();

        // Create a library source + cyclic context excerpts + stub excerpt.
        fs::create_dir_all(root.join("library/excerpts/paper")).unwrap();
        fs::write(
            root.join("library/index.toml"),
            "[sources.paper]\ncitation = \"Paper (2025)\"\nprovenance = \"local_pdf\"\n",
        )
        .unwrap();
        fs::write(
            root.join("library/excerpts/paper/stub.md"),
            "+++\nsource = \"paper\"\ntitle = \"Stub\"\nstatus = \"draft\"\n+++\n\nTranscribe the exact theorem statement and hypotheses here, then verify side-by-side against the PDF page.\n",
        )
        .unwrap();
        // ex_b cites ex_a in context (creating a cycle ex_a -> ex_b -> ex_a) and adds conv k-field + missing conv ghost-conv
        fs::write(
            root.join("library/excerpts/paper/ex-b.md"),
            "+++\nsource = \"paper\"\ntitle = \"Context Lemma B\"\nstatus = \"verified\"\ncontext = [\"paper#ex-a\"]\nconventions = [\"k-field\", \"ghost-conv\"]\n+++\n\nEvery $K$-space has a basis.\n",
        )
        .unwrap();
        fs::write(
            root.join("library/excerpts/paper/ex-a.md"),
            "+++\nsource = \"paper\"\ntitle = \"Main Theorem A\"\nstatus = \"verified\"\nsuspect = true\nsuspect_note = \"Check edge case\"\ncontext = [\"paper#ex-b\", \"paper#ex-a\"]\nconventions = [\"g-group\"]\n+++\n\n## Subheading inside excerpt\n\nFor every $G$, statement A holds.\n\n```md\n## Keep fenced heading\n```\n\n## Notes\n\nExcerpt notes should stay in excerpt.\n",
        )
        .unwrap();
        crate::library::write_excerpt_verify_receipt(
            root,
            "paper",
            "ex-b",
            "Every $K$-space has a basis.\n",
            ExcerptVerifyMethod::HumanVerified,
            None,
        )
        .unwrap();
        crate::library::write_excerpt_verify_receipt(
            root,
            "paper",
            "ex-a",
            "## Subheading inside excerpt\n\nFor every $G$, statement A holds.\n\n```md\n## Keep fenced heading\n```\n",
            ExcerptVerifyMethod::HumanVerified,
            None,
        )
        .unwrap();

        // Unknown thread fails fast.
        assert!(
            create_card_from_excerpt(root, "missing", "paper#ex-a", None, None, false, false)
                .is_err()
        );
        // Stub excerpt fails cleanly.
        assert!(
            create_card_from_excerpt(root, "t1", "paper#stub", None, None, false, false).is_err()
        );

        // Create card from ex-a with --lock.
        let created =
            create_card_from_excerpt(root, "t1", "paper#ex-a", Some("audit-a"), None, true, false)
                .unwrap();
        assert_eq!(created.slug, "audit-a");
        assert_eq!(created.audited_excerpt, "paper#ex-a");
        assert!(created.locked);
        assert_eq!(created.sources, vec!["paper#ex-b".to_string()]);
        assert_eq!(
            created.conventions,
            vec![
                "g-group".to_string(),
                "ghost-conv".to_string(),
                "k-field".to_string()
            ]
        );
        assert!(
            created
                .warnings
                .iter()
                .any(|w| w.contains("g-group") && w.contains("shadowed")),
            "expected shadow warning for g-group, got: {:?}",
            created.warnings
        );
        assert!(
            created.warnings.iter().any(|w| w.contains("ghost-conv")),
            "expected missing convention warning for ghost-conv, got: {:?}",
            created.warnings
        );

        let card_raw = fs::read_to_string(&created.path).unwrap();
        let (_, card_body) = split_frontmatter(&card_raw).unwrap();
        let (card_stmt, card_proof, card_notes) = split_body_sections(&card_body);
        assert!(card_raw.contains("audited_excerpt = \"paper#ex-a\""));
        assert!(card_stmt.contains("### Subheading inside excerpt"));
        assert!(card_stmt.contains("```md\n## Keep fenced heading\n```"));
        assert!(!card_stmt.contains("Excerpt notes should stay in excerpt."));
        assert!(!card_proof.contains("Excerpt notes should stay in excerpt."));
        assert!(card_notes.contains("Excerpt notes should stay in excerpt."));

        // Linking a card's own audited_excerpt in sources is rejected.
        let link_err = update_claim_link(root, "t1", "audit-a", "sources", "paper#ex-a", true)
            .unwrap_err()
            .to_string();
        assert!(link_err.contains("already audits it via `audited_excerpt`"));

        // Merkle evaluation, blind referee prompt, and audit dossier MUST terminate cleanly on cyclic context
        // and MUST NOT pull ex-a back in (no suspect taint on audit-a, no ex-a in [EX:N]!).
        // Define `ghost-conv` now so only an unwanted `suspect` / `ex-a` taint could remain.
        add_shared_convention(root, "ghost-conv", "$\\Gamma$", "Defined now", None, None).unwrap();
        let ws = Workspace::load(root).unwrap();
        let eval = crate::merkle::evaluate_workspace(&ws);
        let st = eval.card("t1", "audit-a").unwrap();
        assert!(st.statement_locked);
        assert!(
            st.taint_entries.is_empty(),
            "audited_excerpt suspect flag must NOT taint audit-a (even under cyclic context), got: {:?}",
            st.taint_entries
        );
        let (prompt, _corpus) =
            crate::referee::compose_referee_packet(&ws, "t1", "audit-a", None).unwrap();
        let sources_block = prompt
            .split("### Cited sources & excerpts")
            .nth(1)
            .expect("expected Cited sources & excerpts block");
        assert!(sources_block.contains("Context Lemma B"));
        assert!(
            !sources_block.contains("paper#ex-a") && !sources_block.contains("Main Theorem A"),
            "cyclic context must not inline audited_excerpt ex-a as a referee source excerpt:\n{sources_block}"
        );
        let report = crate::audit::build_audit_report(
            &ws,
            &eval,
            &crate::drivers::DriversFile::default(),
            Some("t1"),
        )
        .unwrap();
        assert!(
            report.integrity_errors.is_empty(),
            "unexpected integrity errors: {:?}",
            report.integrity_errors
        );
    }

    #[test]
    fn context_shows_transitive_upstream_cone_and_bound_check_tails() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "ctx-demo", "t1", VerificationMode::Hybrid).unwrap();
        create_thread(root, "t2", "Base", "Q", VerificationMode::Hybrid).unwrap();

        fs::write(
            root.join("threads/t2/cards/root-def.md"),
            "+++\ntitle = \"Root Def\"\nkind = \"definition\"\n+++\n\n## Definition\n\nRoot setup object $X$.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/mid-lem.md"),
            "+++\ntitle = \"Middle Lemma\"\ndeps = [\"t2/root-def\"]\n+++\n\n## Statement\n\nMiddle property on $X$.\n\n## Proof\n\nDirect.\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        fs::write(root.join("threads/t1/checks/fail.py"), "assert False\n").unwrap();
        fs::write(
            root.join("threads/t1/cards/top-thm.md"),
            "+++\ntitle = \"Top Theorem\"\ndeps = [\"mid-lem\"]\n\n[[checks]]\nid = \"lean-check\"\nkind = \"formal_proof\"\npath = \"checks/fail.py\"\n+++\n\n## Statement\n\nFinal consequence on $X$.\n\n## Proof\n\nBy middle lemma.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let eval0 = crate::merkle::evaluate_workspace(&ws0);
        let st = eval0.card("t1", "top-thm").unwrap();
        let mut ev = EvidenceFile::default();
        // Multi-KB Lean stdout where the real error sits at the TAIL (must not take head!)
        let long_stdout = format!(
            "{}\nFINAL_LEAN_ERROR: unsolved goals at end of proof",
            "info: elaborating step...\n".repeat(60)
        );
        ev.checks.insert(
            "lean-check".into(),
            CheckReceipt {
                check_id: "lean-check".into(),
                kind: CheckKind::FormalProof,
                claim_hash: st.merkle_hash.clone(),
                file_hash: crate::merkle::sha256_file(&root.join("threads/t1/checks/fail.py"))
                    .unwrap(),
                passed: false,
                exit_code: 1,
                duration_ms: 42,
                ran_at: chrono::Utc::now(),
                stdout_tail: long_stdout,
                stderr_tail: "stderr: check exited with 1".into(),
                lean_axioms: Some(vec!["propext".into()]),
                lean_signature: Some("theorem top : True".into()),
                lean_import_hashes: BTreeMap::new(),
                spec_hash: None,
            },
        );
        ws0.save_evidence("t1", "top-thm", &ev).unwrap();

        let ws = Workspace::load(root).unwrap();
        let ctx = render_thread_context(&ws, "t1", Some("top-thm")).unwrap();
        assert!(
            ctx.contains("### Bound Checks"),
            "missing Bound Checks:\n{ctx}"
        );
        assert!(
            ctx.contains("`lean-check` (formal_proof, `checks/fail.py`)")
                && ctx.contains("FAIL (exit 1)"),
            "unexpected Bound Checks output:\n{ctx}"
        );
        assert!(ctx.contains("FINAL_LEAN_ERROR: unsolved goals at end of proof"));
        assert!(ctx.contains("stderr: check exited with 1"));
        assert!(ctx.contains("signature: `theorem top : True`"));
        assert!(ctx.contains("### Upstream Cone (transitive)"));
        assert!(ctx.contains("- `mid-lem` [Untested, direct,"));
        assert!(ctx.contains("- `t2/root-def` [Definition, depth 2,"));
    }

    #[test]
    fn context_extracts_open_questions_from_scratch_notes_excerpts_and_separates_dead_ends() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "q-ctx", "t1", VerificationMode::Informal).unwrap();
        let pdf = root.join("paper.pdf");
        fs::write(&pdf, b"%PDF-1.4\nbody").unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(crate::library::add_local_pdf(
            root,
            &pdf,
            Some("Paper (2025)"),
            Some("paper"),
            false,
        ))
        .unwrap();
        fs::create_dir_all(root.join("library/excerpts/paper")).unwrap();
        fs::write(
            root.join("library/excerpts/paper/lem1.md"),
            "+++\ntitle = \"Lemma 1\"\nstatus = \"verified\"\n+++\n\nStatement of Lemma 1.\n\n## Notes\n\nCheck [? does Lemma 1 need $p > 2$] in odd characteristic.\n`[? ignore inline code]` and $[? ignore math]$\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/notes/scratch.md"),
            "# Scratch\n\n- ? Does the energy estimate hold at boundary $k = 0$?\nSome note [? verify constant $C$ in section 3].\n```md\n? Do not extract from fenced code\n[? also ignored]\n```\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Active Claim\"\nsources = [\"paper#lem1\"]\n+++\n\n## Statement\n\nMain bound.\n\n## Proof\n\nDirect.\n\n## Notes\n\n[?] Can we drop compactness?\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/dead-try.md"),
            "+++\ntitle = \"Failed Cauchy Attempt\"\nkind = \"dead_end\"\ntargets = [\"c1\"]\nrevisit_when = \"if weight is positive\"\n+++\n\n## Attempt\n\nTried raw Cauchy-Schwarz.\n\n## Obstruction\n\nSign oscillates at $n = 3$.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let ctx = render_thread_context(&ws, "t1", None).unwrap();

        // Active cards section excludes dead-end; dead-end appears under Routes & Dead Ends with obstruction + revisit_when.
        let active_sec = ctx
            .split("## Active Cards")
            .nth(1)
            .unwrap()
            .split("\n## ")
            .next()
            .unwrap();
        assert!(active_sec.contains("`c1`"));
        assert!(!active_sec.contains("`dead-try`"));
        assert!(ctx.contains("## Routes & Dead Ends"));
        assert!(ctx.contains("- [DEAD] `dead-try`"));
        assert!(ctx.contains("targets: c1"));
        assert!(ctx.contains("Sign oscillates at $n = 3$."));
        assert!(ctx.contains("revisit: if weight is positive"));

        // Open questions pull from card notes, scratch.md, and cited excerpt notes, skipping code/math/fences.
        assert!(ctx.contains("notes/scratch"));
        assert!(ctx.contains("energy estimate hold at boundary"));
        assert!(ctx.contains("verify constant $C$ in section 3"));
        assert!(ctx.contains("`paper#lem1`"));
        assert!(ctx.contains("does Lemma 1 need $p > 2$"));
        assert!(ctx.contains("Can we drop compactness?"));
        assert!(!ctx.contains("Do not extract from fenced code"));
        assert!(!ctx.contains("ignore inline code"));
        assert!(!ctx.contains("ignore math"));
    }

    #[test]
    fn from_excerpt_guards_duplicates_reports_citers_and_warns_on_gaps() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "fe-guard", "t1", VerificationMode::Informal).unwrap();
        let pdf = root.join("paper.pdf");
        fs::write(&pdf, b"%PDF-1.4\nbody").unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(crate::library::add_local_pdf(
            root,
            &pdf,
            Some("Paper (2025)"),
            Some("paper"),
            false,
        ))
        .unwrap();
        // Thread-local-only convention (not in root conventions.toml)
        fs::write(
            root.join("threads/t1/conventions.toml"),
            "[symbols.local_only]\nsymbol = '$L$'\ndefinition = 'Thread-local operator'\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("library/excerpts/paper")).unwrap();
        fs::write(
            root.join("library/excerpts/paper/target.md"),
            "+++\ntitle = \"Target Lemma\"\nstatus = \"draft\"\nsuspect = true\ncontext = [\"missing-ctx\"]\nconventions = [\"local_only\"]\n+++\n\nFor all $x$, $L(x) \\ge 0$.\n",
        )
        .unwrap();
        // Direct citer `c_direct` and transitive citer `c_trans -> c_direct`
        fs::write(
            root.join("threads/t1/cards/c-direct.md"),
            "+++\ntitle = \"Direct Citer\"\nsources = [\"paper#target\"]\n+++\n\n## Statement\n\nUses target.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c-trans.md"),
            "+++\ntitle = \"Transitive Citer\"\ndeps = [\"c-direct\"]\n+++\n\n## Statement\n\nUses direct.\n",
        )
        .unwrap();

        let out = create_card_from_excerpt(
            root,
            "t1",
            "paper#target",
            Some("audit-target"),
            None,
            true,
            false,
        )
        .unwrap();
        assert_eq!(out.direct_citers, vec!["t1/c-direct".to_string()]);
        assert_eq!(out.transitive_citers, vec!["t1/c-trans".to_string()]);
        assert!(
            out.warnings
                .iter()
                .any(|w| w.contains("unverified (`draft`)")),
            "expected unverified warning: {:?}",
            out.warnings
        );
        assert!(
            out.warnings.iter().any(|w| w.contains("flagged `suspect`")),
            "expected suspect warning: {:?}",
            out.warnings
        );
        assert!(
            out.warnings.iter().any(|w| w.contains("missing-ctx")),
            "expected dangling context warning: {:?}",
            out.warnings
        );
        assert!(
            out.warnings
                .iter()
                .any(|w| w.contains("local_only") && w.contains("only defined in")),
            "expected thread-local-only convention warning: {:?}",
            out.warnings
        );

        // Second call without `force` is blocked by duplicate guard.
        let dup_err = create_card_from_excerpt(
            root,
            "t1",
            "paper#target",
            Some("audit-target-2"),
            None,
            false,
            false,
        )
        .unwrap_err()
        .to_string();
        assert!(dup_err.contains("already audited by active card"));

        // With `force = true`, second audit card succeeds.
        let forced = create_card_from_excerpt(
            root,
            "t1",
            "paper#target",
            Some("audit-target-2"),
            None,
            false,
            true,
        )
        .unwrap();
        assert_eq!(forced.slug, "audit-target-2");
    }

    #[test]
    fn from_excerpt_carries_demoted_notes_and_citers_and_context_indexes_transcript_doubts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "wf-gaps", "t1", VerificationMode::Informal).unwrap();
        create_thread(root, "t2", "Second Thread", "", VerificationMode::Informal).unwrap();

        // Shared convention with source_notation
        add_shared_convention(
            root,
            "sheaf_f",
            "\\mathcal{F}",
            "Coherent sheaf on X",
            None,
            Some("Serre FAC §2".into()),
        )
        .unwrap();

        // Add two sources with tracked transcripts: one cited in t1, one uncited (Stage 1 triage)
        crate::library::add_reference_source(
            root,
            &crate::library::ManualSourceOpts {
                id: Some("lec01"),
                kind: crate::model::SourceKind::Notes,
                citation: "Course Lecture 01 (2025)",
                doi: None,
                url: None,
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap();
        crate::library::add_reference_source(
            root,
            &crate::library::ManualSourceOpts {
                id: Some("triage02"),
                kind: crate::model::SourceKind::Notes,
                citation: "Unattached Seminar Talk (2025)",
                doi: None,
                url: None,
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap();
        let tr1 = root.join("lec01_raw.md");
        fs::write(
            &tr1,
            "=== PAGE 4 ===\nProof uses [? lec01 p. 4: is glyph \\xi or \\zeta?] on compact base.\n",
        )
        .unwrap();
        crate::library::attach_transcript(root, "lec01", &tr1).unwrap();
        let tr2 = root.join("triage02_raw.md");
        fs::write(
            &tr2,
            "=== SLIDE 2 ===\n- ? Does the bound depend on characteristic $p$?\n",
        )
        .unwrap();
        crate::library::attach_transcript(root, "triage02", &tr2).unwrap();

        // Excerpt with prerequisite context + embedded `##` subheading inside `## Notes`
        fs::create_dir_all(root.join("library/excerpts/lec01")).unwrap();
        fs::write(
            root.join("library/excerpts/lec01/setup.md"),
            "+++\ntitle = \"Standing Setup\"\nlocator = \"Page 1\"\nconventions = [\"sheaf_f\"]\n+++\n\nAssume $X$ is Noetherian.\n",
        )
        .unwrap();
        fs::write(
            root.join("library/excerpts/lec01/vanish.md"),
            "+++\ntitle = \"Vanishing Lemma\"\nlocator = \"Page 4\"\ncontext = [\"setup\"]\n+++\n\nFor affine $X$, $H^1(X, \\mathcal{F}) = 0$.\n\n## Notes\n\nCheck [? lec01 p. 4: verify finiteness assumption].\n\n### Extra Subheading\n\nStill an unhashed note.\n",
        )
        .unwrap();

        // Direct citer in t1
        fs::write(
            root.join("threads/t1/cards/c-uses.md"),
            "+++\ntitle = \"Direct Citer\"\nsources = [\"lec01#vanish\"]\n+++\n\n## Statement\n\nUses vanishing.\n\n## Proof\n\nApply vanishing.\n",
        )
        .unwrap();

        // 1. `create_card_from_excerpt` carries demoted excerpt notes + direct citers strictly inside unhashed `## Notes`
        let out = create_card_from_excerpt(
            root,
            "t1",
            "lec01#vanish",
            Some("audit-vanish"),
            None,
            false,
            false,
        )
        .unwrap();
        let card_raw = fs::read_to_string(&out.path).unwrap();
        let (_, body) = crate::workspace::split_frontmatter(&card_raw).unwrap();
        let (stmt_s, proof_s, notes_s) = split_body_sections(&body);
        assert!(
            !stmt_s.contains("Extra Subheading") && !proof_s.contains("Extra Subheading"),
            "demoted excerpt notes must never leak into hashed Statement/Proof:\nstmt={stmt_s}\nproof={proof_s}"
        );
        assert!(
            notes_s.contains("### Notes from excerpt")
                && notes_s.contains("### Extra Subheading")
                && notes_s.contains("verify finiteness assumption")
                && notes_s.contains("### Direct citers to rewire after audit")
                && notes_s.contains("autocrank link t1 c-uses --dep audit-vanish"),
            "expected carried notes and direct citers inside ## Notes:\n{notes_s}"
        );

        // 2. `autocrank context` surfaces transcript doubts:
        //    - t1 sees cited `lec01` + uncited Stage-1 `triage02`
        //    - t2 (which does NOT cite `lec01`) sees uncited `triage02` but NOT t1-only `lec01`
        //    - card context for `c-uses` surfaces `### Open Transcript Doubts` for `lec01`
        let ws = Workspace::load(root).unwrap();
        let ctx_t1 = render_thread_context(&ws, "t1", None).unwrap();
        assert!(ctx_t1.contains("transcript:lec01") && ctx_t1.contains("is glyph"));
        assert!(ctx_t1.contains("transcript:triage02") && ctx_t1.contains("characteristic"));

        let ctx_t2 = render_thread_context(&ws, "t2", None).unwrap();
        assert!(ctx_t2.contains("transcript:triage02"));
        assert!(
            !ctx_t2.contains("transcript:lec01"),
            "t1-cited transcript should not leak into unrelated thread t2:\n{ctx_t2}"
        );

        let ctx_card = render_thread_context(&ws, "t1", Some("c-uses")).unwrap();
        assert!(ctx_card.contains("### Open Transcript Doubts"));
        assert!(ctx_card.contains("transcript:lec01"));

        // 3. `build_excerpt_context_prompt` builds a complete chatbot snippet
        let prompt = build_excerpt_context_prompt(&ws, "lec01", "vanish").unwrap();
        assert!(prompt.contains("# Excerpt: Vanishing Lemma (`lec01#vanish`)"));
        assert!(prompt.contains("Locator: Page 4"));
        assert!(prompt.contains("## Prerequisite Context Excerpts"));
        assert!(prompt.contains("Standing Setup"));
        assert!(prompt.contains("## Shared Conventions"));
        assert!(prompt.contains("Serre FAC §2"));
        assert!(prompt.contains("## Notes (unhashed)"));
        assert!(prompt.contains("verify finiteness assumption"));
    }

    #[test]
    fn seed_promotion_fence_hardening_dead_end_and_priority_preserve_merkle_invariants() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "seed-prio", "t1", VerificationMode::Informal).unwrap();

        // 1. Unclosed code fence + 4-space indented heading in seed body must NOT swallow `## Proof` or split sections
        let tricky_seed =
            "Let $x > 0$.\n## Injected Section\n    ## Notes\n```python\nprint('unclosed')\n";
        let (slug_claim, p_claim) = create_card_with_seed(
            root,
            "t1",
            "Seeded Claim",
            CardKind::Claim,
            None,
            Some(tricky_seed),
            Some("scratch.md"),
        )
        .unwrap();
        let raw_claim = fs::read_to_string(&p_claim).unwrap();
        let parsed = parse_claim_file(&raw_claim).unwrap();
        let (_, _, notes_claim) = split_body_sections(&parsed.body);
        assert!(
            parsed.statement_section.contains("### Injected Section"),
            "H2 inside seed must be demoted:\n{}",
            parsed.statement_section
        );
        assert!(
            parsed.statement_section.trim_end().ends_with("```"),
            "unclosed code fence must be closed at end of seeded statement:\n{}",
            parsed.statement_section
        );
        assert!(
            parsed.proof_section.contains("Write the proof here"),
            "## Proof section must stay intact after unclosed fence:\n{}",
            parsed.proof_section
        );
        assert!(
            notes_claim.contains("Promoted from `notes/scratch.md`."),
            "provenance note must land in unhashed ## Notes:\n{notes_claim}",
        );

        // 2. Dead-end seed promotion + invalid source_note / oversized seed rejection
        let (slug_dead, p_dead) = create_card_with_seed(
            root,
            "t1",
            "Broken Route",
            CardKind::DeadEnd,
            None,
            Some("Attempted direct Cauchy-Schwarz.\n## Notes\nfake note"),
            Some("scratch.md"),
        )
        .unwrap();
        let raw_dead = fs::read_to_string(&p_dead).unwrap();
        let doc_dead = parse_claim_file(&raw_dead).unwrap();
        let (_, _, notes_dead) = split_body_sections(&doc_dead.body);
        assert_eq!(doc_dead.frontmatter.kind, CardKind::DeadEnd);
        assert!(doc_dead.statement_section.contains("### Notes"));
        assert!(notes_dead.contains("Promoted from `notes/scratch.md`."));
        assert_eq!(slug_dead, "broken-route");

        let err_note = create_card_with_seed(
            root,
            "t1",
            "Bad Note Name",
            CardKind::Claim,
            None,
            Some("Body"),
            Some("../escape.md"),
        )
        .unwrap_err();
        assert!(err_note.to_string().contains("invalid source note"));

        let huge = "a".repeat(70 * 1024);
        let err_big = create_card_with_seed(
            root,
            "t1",
            "Too Big",
            CardKind::Claim,
            None,
            Some(&huge),
            None,
        )
        .unwrap_err();
        assert!(err_big.to_string().contains("64 KB"));

        // 3. `set_claim_priority` is strictly unhashed and omits `priority` when set back to Normal
        let ws0 = Workspace::load(root).unwrap();
        let ev0 = crate::merkle::evaluate_workspace(&ws0);
        let h0 = ev0.card("t1", &slug_claim).unwrap().merkle_hash.clone();
        let s0 = ev0.card("t1", &slug_claim).unwrap().statement_hash.clone();

        set_claim_priority(root, "t1", &slug_claim, CardPriority::High).unwrap();
        let raw_hi = fs::read_to_string(&p_claim).unwrap();
        assert!(raw_hi.contains("priority = \"high\""));
        let ws1 = Workspace::load(root).unwrap();
        let ev1 = crate::merkle::evaluate_workspace(&ws1);
        assert_eq!(ev1.card("t1", &slug_claim).unwrap().merkle_hash, h0);
        assert_eq!(ev1.card("t1", &slug_claim).unwrap().statement_hash, s0);

        set_claim_priority(root, "t1", &slug_claim, CardPriority::Normal).unwrap();
        let raw_norm = fs::read_to_string(&p_claim).unwrap();
        assert!(
            !raw_norm.contains("priority ="),
            "default normal priority should be omitted from frontmatter:\n{raw_norm}"
        );

        // 4. PDF-copied NBSP (\u{00a0}) in titles produces valid TOML for both create_card and create_card_with_seed
        let nbsp_title = "Theorem\u{00a0}18.7";
        let (nbsp_slug, nbsp_path) = create_card_with_seed(
            root,
            "t1",
            nbsp_title,
            CardKind::Claim,
            None,
            Some("Statement."),
            Some("scratch.md"),
        )
        .unwrap();
        let nbsp_doc = parse_claim_file(&fs::read_to_string(&nbsp_path).unwrap()).unwrap();
        assert_eq!(nbsp_doc.frontmatter.title, nbsp_title);
        let (_, nbsp_plain_path) =
            create_card_from_title(root, "t1", "Lemma\u{00a0}2.1", CardKind::Definition, None)
                .unwrap();
        let nbsp_plain_doc =
            parse_claim_file(&fs::read_to_string(&nbsp_plain_path).unwrap()).unwrap();
        assert_eq!(nbsp_plain_doc.frontmatter.title, "Lemma\u{00a0}2.1");

        // 5. Converting a High-priority Claim to Definition clears priority, and non-Claim rejects High priority
        set_claim_priority(root, "t1", &nbsp_slug, CardPriority::High).unwrap();
        set_card_kind(root, "t1", &nbsp_slug, CardKind::Definition, true).unwrap();
        let conv_doc = parse_claim_file(&fs::read_to_string(&nbsp_path).unwrap()).unwrap();
        assert_eq!(conv_doc.frontmatter.kind, CardKind::Definition);
        assert_eq!(conv_doc.frontmatter.priority, CardPriority::Normal);
        assert!(set_claim_priority(root, "t1", &nbsp_slug, CardPriority::High).is_err());
    }

    #[test]
    fn from_excerpt_rewire_and_uncited_excerpt_doubts_preserve_invariants() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "rewire-doubts", "t1", VerificationMode::Informal).unwrap();
        create_thread(
            root,
            "t2",
            "Thread Two",
            "Second",
            VerificationMode::Informal,
        )
        .unwrap();

        crate::library::add_reference_source(
            root,
            &crate::library::ManualSourceOpts {
                id: Some("serre"),
                kind: SourceKind::Book,
                citation: "Serre, Local Fields (1979)",
                doi: None,
                url: None,
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap();
        crate::library::create_excerpt_with_meta(
            root,
            "serre",
            "Setup Def",
            None,
            None,
            Some("p. 10"),
            ExcerptStatus::Verified,
            Some("Let $K$ be a complete field.\n\n## Notes\n\n[? context doubt: check imperfect residue field]"),
            &[],
            &[],
        )
        .unwrap();
        crate::library::create_excerpt_with_meta(
            root,
            "serre",
            "Main Lemma",
            None,
            None,
            Some("p. 20"),
            ExcerptStatus::Verified,
            Some("Then $G_i$ is normal.\n\n## Notes\n\n[? audited doubt: verify indexing shift]"),
            &["setup-def".to_string()],
            &[],
        )
        .unwrap();
        crate::library::create_excerpt_with_meta(
            root,
            "serre",
            "Uncited Prop",
            None,
            None,
            Some("p. 30"),
            ExcerptStatus::Draft,
            Some("Freshly ingested prop.\n\n## Notes\n\n[? uncited excerpt doubt: check p=2]"),
            &[],
            &[],
        )
        .unwrap();

        // Direct citers across t1 (whitespace-padded ref + locked statement), t2 (cross-thread), and an active DeadEnd
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"C1\"\nsources = [\"serre # main-lemma\", \"serre\"]\n+++\n\n## Statement\n\nUses main lemma.\n\n## Proof\n\nBy serre#main-lemma.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t2/cards/c2.md"),
            "+++\ntitle = \"C2\"\nsources = [\"serre#main-lemma\"]\n+++\n\n## Statement\n\nCross-thread citer.\n\n## Proof\n\nBy serre#main-lemma.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/dead-citer.md"),
            "+++\ntitle = \"Dead Citer\"\nkind = \"dead_end\"\nsources = [\"serre#main-lemma\", \"serre#uncited-prop\"]\n+++\n\n## Approach\n\nTried.\n\n## Obstruction\n\nFailed.\n",
        )
        .unwrap();

        // Lock c1's statement before rewiring
        let ws_pre = Workspace::load(root).unwrap();
        lock_card_statement(&ws_pre, "t1", "c1", false).unwrap();

        // Rewire serre#main-lemma into an audit claim in t1
        let out = create_card_from_excerpt_with_rewire(
            root,
            "t1",
            "serre#main-lemma",
            Some("audit-main"),
            None,
            false,
            false,
            true,
        )
        .unwrap();
        assert_eq!(out.rewired_citers, vec!["t1/c1", "t2/c2"]);

        let c1_doc =
            parse_claim_file(&fs::read_to_string(root.join("threads/t1/cards/c1.md")).unwrap())
                .unwrap();
        assert_eq!(c1_doc.frontmatter.deps, vec!["audit-main"]);
        assert_eq!(
            c1_doc.frontmatter.sources,
            vec!["serre"],
            "whitespace-padded excerpt ref removed while bare source stays"
        );
        let c2_doc =
            parse_claim_file(&fs::read_to_string(root.join("threads/t2/cards/c2.md")).unwrap())
                .unwrap();
        assert_eq!(c2_doc.frontmatter.deps, vec!["t1/audit-main"]);
        assert!(c2_doc.frontmatter.sources.is_empty());

        // DeadEnd was NOT rewired
        let dead_doc = parse_claim_file(
            &fs::read_to_string(root.join("threads/t1/cards/dead-citer.md")).unwrap(),
        )
        .unwrap();
        assert!(dead_doc.frontmatter.deps.is_empty());
        assert!(
            dead_doc
                .frontmatter
                .sources
                .contains(&"serre#main-lemma".to_string())
        );

        // Statement lock on c1 stayed intact
        let ws_post = Workspace::load(root).unwrap();
        let eval_post = crate::merkle::evaluate_workspace(&ws_post);
        assert!(!eval_post.threads["t1"].states["c1"].statement_lock_broken);

        // Context doubts:
        // - Uncited `serre#uncited-prop` (only cited by a DeadEnd) surfaces in BOTH t1 and t2!
        // - Rewired `serre#main-lemma` (now `audited_excerpt` on t1/audit-main) + transitive context `serre#setup-def`
        //   surface in t1 and do NOT leak into unrelated t2!
        let ctx_t1 = render_thread_context(&ws_post, "t1", None).unwrap();
        let ctx_t2 = render_thread_context(&ws_post, "t2", None).unwrap();
        assert!(
            ctx_t1.contains("[? uncited excerpt doubt: check p=2]"),
            "t1:\n{ctx_t1}"
        );
        assert!(
            ctx_t2.contains("[? uncited excerpt doubt: check p=2]"),
            "t2:\n{ctx_t2}"
        );
        assert!(
            ctx_t1.contains("[? audited doubt: verify indexing shift]"),
            "t1:\n{ctx_t1}"
        );
        assert!(
            ctx_t1.contains("[? context doubt: check imperfect residue field]"),
            "t1:\n{ctx_t1}"
        );
        assert!(
            !ctx_t2.contains("[? audited doubt: verify indexing shift]"),
            "audited_excerpt in t1 must not leak as uncited into t2:\n{ctx_t2}"
        );
        assert!(
            !ctx_t2.contains("[? context doubt: check imperfect residue field]"),
            "context of t1-audited excerpt must not leak as uncited into t2:\n{ctx_t2}"
        );

        // Thread-local scratch doubts appear before uncited workspace excerpts (never starved past MAX_QUESTIONS)
        fs::write(
            root.join("threads/t1/notes/scratch.md"),
            "# Scratch\n\n[? local scratch question must be first]\n",
        )
        .unwrap();
        let ws_prio = Workspace::load(root).unwrap();
        let ctx_prio = render_thread_context(&ws_prio, "t1", None).unwrap();
        let pos_local = ctx_prio
            .find("[? local scratch question must be first]")
            .unwrap();
        let pos_uncited = ctx_prio
            .find("[? uncited excerpt doubt: check p=2]")
            .unwrap();
        assert!(
            pos_local < pos_uncited,
            "thread-local scratch doubts must precede uncited workspace excerpts"
        );
    }

    #[test]
    fn safe_join_blocks_dangling_and_escaping_symlinks_and_validates_git_oids() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        fs::create_dir_all(ws.join("sub")).unwrap();
        fs::write(ws.join("sub/ok.txt"), "hello").unwrap();

        // Legitimate existing and non-existing paths inside ws succeed.
        assert!(safe_join(&ws, "sub/ok.txt").is_ok());
        assert!(safe_join(&ws, "sub/new_dir/new_file.txt").is_ok());
        assert!(safe_join(&ws, "../escape.txt").is_err());
        assert!(safe_join(&ws, "/etc/passwd").is_err());

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            // 1. Dangling leaf symlink pointing outside ws MUST fail closed.
            let outside_new = outside.path().join("pwned.txt");
            symlink(&outside_new, ws.join("sub/dangling_leaf.txt")).unwrap();
            assert!(
                safe_join(&ws, "sub/dangling_leaf.txt").is_err(),
                "dangling leaf symlink must be rejected"
            );

            // 2. Dangling intermediate directory symlink pointing outside ws MUST fail closed.
            let outside_dir = outside.path().join("nonexistent_dir");
            symlink(&outside_dir, ws.join("dangling_dir")).unwrap();
            assert!(
                safe_join(&ws, "dangling_dir/child.txt").is_err(),
                "dangling intermediate symlink must be rejected"
            );

            // 3. Live symlink escaping ws MUST fail closed (both leaf and intermediate).
            let outside_live = outside.path().join("live_dir");
            fs::create_dir_all(&outside_live).unwrap();
            symlink(&outside_live, ws.join("live_escape")).unwrap();
            assert!(safe_join(&ws, "live_escape/new.txt").is_err());

            // 4. Valid in-workspace symlink stays allowed.
            symlink(ws.join("sub"), ws.join("in_ws_link")).unwrap();
            let resolved = safe_join(&ws, "in_ws_link/ok.txt").unwrap();
            assert!(resolved.ends_with("sub/ok.txt"));
        }

        // Git ref validation blocks option injection while accepting HEAD and 7..=64 hex OIDs.
        assert!(is_safe_git_oid_or_head("HEAD"));
        assert!(is_safe_git_oid_or_head("deadbee"));
        assert!(is_safe_git_oid_or_head(
            "0123456789abcdef0123456789abcdef01234567"
        ));
        assert!(!is_safe_git_oid_or_head("--output=/tmp/pwn"));
        assert!(!is_safe_git_oid_or_head("-p"));
        assert!(!is_safe_git_oid_or_head("HEAD~1"));
        assert!(!is_safe_git_oid_or_head("abc123")); // < 7 chars
        assert!(!is_safe_git_oid_or_head(""));
    }

    #[test]
    fn split_body_sections_for_kind_keeps_proof_subheadings_and_warns_on_math_qualifiers() {
        let body = "\
## Statement (Theorem 3.1)

Every compact subset of a Hausdorff space is closed.

## Proof

Let $K \\subseteq X$ be compact.

## Example

Take $K = [0, 1] \\subseteq \\mathbb{R}$.

## Definition

A cover is finite when it has finitely many sets.

## Notes

Scratch remark.
";
        let (stmt, proof, notes) = split_body_sections_for_kind(body, CardKind::Claim);
        assert_eq!(stmt, "Every compact subset of a Hausdorff space is closed.");
        assert!(proof.contains("## Example"));
        assert!(proof.contains("Take $K = [0, 1]"));
        assert!(proof.contains("## Definition"));
        assert!(proof.contains("A cover is finite"));
        assert_eq!(notes, "Scratch remark.");

        // Benign label produces no qualifier warning.
        assert!(statement_heading_qualifier_warning(body).is_none());

        // Math/quantifier qualifiers on the primary heading emit a targeted warning.
        let qual_math = "## Statement (for $p \\ge 5$)\n\nMain body.\n";
        let (ln, msg) = statement_heading_qualifier_warning(qual_math).unwrap();
        assert_eq!(ln, 1);
        assert!(msg.contains("NOT hashed"));

        let qual_words = "## Statement (assuming GRH and for all odd primes)\n\nMain body.\n";
        assert!(statement_heading_qualifier_warning(qual_words).is_some());

        let qual_plain_label = "## Statement (Main Result, Part II)\n\nMain body.\n";
        assert!(statement_heading_qualifier_warning(qual_plain_label).is_none());
    }

    #[test]
    fn core_workspace_primitives_kind_indent_open_questions_and_dirty_cone() {
        // 1. rewrite_body_for_kind_change respects <= 3 space CommonMark bound on `## `.
        let dead_body = "\
## Approach

Try direct bound.

## Obstruction

Concrete failure:

    ## Not a heading (4 spaces)

Still part of obstruction.

## Notes

    ## Not a heading in notes

End of notes.
";
        let rewritten =
            rewrite_body_for_kind_change(dead_body, CardKind::DeadEnd, CardKind::Claim, false);
        assert!(rewritten.contains("## Statement"));
        assert!(rewritten.contains("### Prior obstruction"));
        assert!(rewritten.contains("Still part of obstruction."));
        assert!(rewritten.contains("    ## Not a heading in notes\n\nEnd of notes."));

        // 2. extract_open_questions_from_markdown handles $$, `` ``, nested [0, 1], `\∈`, and 4-space fences.
        let md = "\
Skip $$[? display math]$$ and ``[? double backticks]`` and $x + [? inline math]$.
Keep [? whether $x \\in [0, 1]$ holds] after \\∈ unicode escape.
Keep [? nested [a, b] interval] too.
    ```
    [? inside 4-space indented line, not a CommonMark fence]
    ```
   ```
   [? inside 3-space real CommonMark fence]
   ```
";
        let qs = extract_open_questions_from_markdown(md);
        assert_eq!(
            qs,
            vec![
                "[? whether $x \\in [0, 1]$ holds]",
                "[? nested [a, b] interval]",
                "[? inside 4-space indented line, not a CommonMark fence]",
            ]
        );

        // 3. find_root, Workspace::load parse_errors, resolve_claim_ref, update_claim_link,
        //    non-ASCII prior check failure context rendering, and dirty-cone git_head_if_card_cone_clean.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "ws-core", "t1", VerificationMode::Hybrid).unwrap();
        create_thread(root, "t2", "T2", "Q2", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "c1", "Alpha Lemma", CardKind::Claim).unwrap();
        create_card(root, "t1", "c2", "Alpha Corollary", CardKind::Claim).unwrap();
        create_card(root, "t2", "u1", "Upstream Card", CardKind::Claim).unwrap();

        // find_root succeeds from nested subdir and fails outside any workspace.
        let nested = root.join("threads/t1/cards");
        assert_eq!(
            Workspace::find_root(&nested).unwrap(),
            root.canonicalize().unwrap()
        );
        let non_ws = tempfile::tempdir().unwrap();
        assert!(Workspace::find_root(non_ws.path()).is_err());

        // update_claim_link: reject self-dep, unsupported field; allow cross-thread add and `*` unlink.
        assert!(update_claim_link(root, "t1", "c1", "deps", "c1", true).is_err());
        assert!(update_claim_link(root, "t1", "c1", "unknown_field", "x", true).is_err());
        update_claim_link(root, "t1", "c1", "deps", "t2/u1", true).unwrap();
        update_claim_link(root, "t1", "c1", "deps", "c2", true).unwrap();
        let ws_linked = Workspace::load(root).unwrap();
        assert_eq!(
            ws_linked.card("t1", "c1").unwrap().frontmatter.deps,
            vec!["t2/u1".to_string(), "c2".to_string()]
        );
        update_claim_link(root, "t1", "c1", "deps", "t2/u1", false).unwrap();
        update_claim_link(root, "t1", "c1", "deps", "c2", false).unwrap();
        update_claim_link(root, "t1", "c1", "lean_file", "formal/Proof.lean", true).unwrap();
        update_claim_link(root, "t1", "c1", "lean_file", "*", false).unwrap();
        let ws_cleared = Workspace::load(root).unwrap();
        assert!(
            ws_cleared
                .card("t1", "c1")
                .unwrap()
                .frontmatter
                .deps
                .is_empty()
        );
        assert!(
            ws_cleared
                .card("t1", "c1")
                .unwrap()
                .frontmatter
                .lean_file
                .is_none()
        );

        // resolve_claim_ref: exact, unique substring, ambiguous substring, and missing.
        let td = &ws_cleared.threads["t1"];
        assert_eq!(resolve_claim_ref(td, "c1").unwrap(), "c1");
        assert_eq!(resolve_claim_ref(td, "Corollary").unwrap(), "c2");
        assert!(resolve_claim_ref(td, "Alpha").is_err());
        assert!(resolve_claim_ref(td, "nonexistent").is_err());

        // Non-ASCII corrupt statement_hash / git_sha in check_failure_history never panics in context.
        let mut ev = EvidenceFile::default();
        ev.check_failure_history.push(CheckFailureEntry {
            check_id: "chk".into(),
            kind: CheckKind::Falsification,
            claim_hash: "old".into(),
            statement_hash: Some("λμνξοπρστ".into()),
            file_hash: "fh".into(),
            exit_code: 1,
            ran_at: Utc::now(),
            stdout_tail: "counterexample x = 0".into(),
            stderr_tail: String::new(),
            lean_axioms: None,
            git_sha: Some("αβγδεζηθ".into()),
        });
        ws_cleared.save_evidence("t1", "c1", &ev).unwrap();
        let ws_ev = Workspace::load(root).unwrap();
        let ctx = render_thread_context(&ws_ev, "t1", Some("c1")).unwrap();
        assert!(ctx.contains("Prior Check Failures (1)"));
        assert!(ctx.contains("prior stmt λμνξοπρ"));
        assert!(ctx.contains(", git αβγδεζη"));

        // Workspace::load surfaces corrupt card parse_errors without aborting.
        fs::write(root.join("threads/t1/cards/bad.md"), "not frontmatter").unwrap();
        let ws_bad = Workspace::load(root).unwrap();
        assert!(
            ws_bad.threads["t1"]
                .parse_errors
                .iter()
                .any(|e| e.contains("bad.md"))
        );
        fs::remove_file(root.join("threads/t1/cards/bad.md")).unwrap();

        // git_head_if_card_cone_clean returns Some(head) when clean and None when card is dirty.
        let git = |args: &[&str]| {
            let st = Command::new("git")
                .current_dir(root)
                .args(args)
                .env("GIT_AUTHOR_NAME", "Test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "Test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .status()
                .unwrap();
            assert!(st.success(), "git {args:?} failed");
        };
        git(&["init", "-q"]);
        git(&["add", "-A"]);
        git(&["commit", "-q", "-m", "seed"]);
        let ws_git = Workspace::load(root).unwrap();
        assert!(git_head_if_card_cone_clean(&ws_git, "t1", "c1").is_some());
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            format!(
                "{}\nDirty line.\n",
                fs::read_to_string(root.join("threads/t1/cards/c1.md")).unwrap()
            ),
        )
        .unwrap();
        assert!(git_head_if_card_cone_clean(&ws_git, "t1", "c1").is_none());
    }
}
