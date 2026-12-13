mod card_doc;
mod cone;
mod context;
mod init;

pub use card_doc::*;
pub use cone::*;
pub use context::*;
pub use init::*;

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
    /// Uncanonicalized absolute workspace path as opened when different from `root`
    /// (for example under a symlinked parent such as macOS `/var/folders -> /private/var/folders`),
    /// so audit text redaction strips both spellings.
    pub root_alias: Option<PathBuf>,
    pub config: ProjectConfig,
    /// Optional workspace-wide shared conventions from `<root>/conventions.toml`.
    pub conventions: ConventionsFile,
    pub threads: BTreeMap<String, ThreadData>,
    pub library: LibraryData,
    pub parse_errors: Vec<String>,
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
fn load_optional_toml<T: serde::de::DeserializeOwned + Default>(
    path: &Path,
    rel_label: &str,
    parse_errors: &mut Vec<String>,
) -> T {
    if !path.is_file() {
        return T::default();
    }
    match fs::read_to_string(path).and_then(|s| {
        toml::from_str::<T>(&s).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
    }) {
        Ok(val) => val,
        Err(e) => {
            parse_errors.push(format!("{rel_label}: {e}"));
            T::default()
        }
    }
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

    pub fn load(raw_root: &Path) -> Result<Self> {
        let root = raw_root
            .canonicalize()
            .with_context(|| format!("canonicalize workspace {}", raw_root.display()))?;
        let root_alias = if raw_root.is_absolute() && raw_root != root {
            Some(raw_root.to_path_buf())
        } else {
            None
        };
        let proj_path = root.join("project.toml");
        let proj_str = fs::read_to_string(&proj_path)
            .with_context(|| format!("read {}", proj_path.display()))?;
        let config: ProjectConfig =
            toml::from_str(&proj_str).with_context(|| format!("parse {}", proj_path.display()))?;

        let mut parse_errors = Vec::new();
        let conventions: ConventionsFile = load_optional_toml(
            &root.join("conventions.toml"),
            "conventions.toml",
            &mut parse_errors,
        );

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
            root_alias,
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

        let conventions: ConventionsFile = load_optional_toml(
            &dir.join("conventions.toml"),
            &format!("threads/{slug}/conventions.toml"),
            &mut parse_errors,
        );
        let sources: SourcesFile = load_optional_toml(
            &dir.join("sources.toml"),
            &format!("threads/{slug}/sources.toml"),
            &mut parse_errors,
        );
        let routes: RoutesFile = load_optional_toml(
            &dir.join("routes.toml"),
            &format!("threads/{slug}/routes.toml"),
            &mut parse_errors,
        );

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
fn render_card_template(
    slug: &str,
    title: &str,
    kind: CardKind,
    seed_body: Option<&str>,
    note_prov: Option<&str>,
) -> String {
    let title_toml = toml::Value::String(title.to_string()).to_string();
    let prov_line = note_prov.map(|p| format!("{p}\n")).unwrap_or_default();
    match kind {
        CardKind::Claim => {
            let stmt = seed_body.unwrap_or(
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
            let def_body = seed_body.unwrap_or(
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
            let ex_body = seed_body.unwrap_or(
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
             {prov_line}Working notes, failed parameter checks, or references. Hidden from blind referees.\n"
        ),
    }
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
    let content = render_card_template(slug, title, kind, None, None);
    write_new_file_exclusive(&path, content.as_bytes())?;
    Ok(path)
}

/// Options for creating a `kind = "dead_end"` card.
#[derive(Debug, Clone, Default)]
pub struct DeadEndCardSpec<'a> {
    pub title: &'a str,
    pub approach: &'a str,
    pub obstruction: &'a str,
    pub revisit_when: Option<&'a str>,
    pub deps: Vec<String>,
    pub targets: Vec<String>,
    pub explicit_slug: Option<&'a str>,
    pub notes: Option<&'a str>,
}

/// Create a populated `kind = "dead_end"` card with approach, obstruction, optional `revisit_when`,
/// premise `deps` (branched from), `targets` (claims attacked), and optional unhashed `notes`.
/// Returns `(slug, path)`.
pub fn create_dead_end_card(
    root: &Path,
    thread: &str,
    spec: DeadEndCardSpec<'_>,
) -> Result<(String, PathBuf)> {
    let DeadEndCardSpec {
        title,
        approach,
        obstruction,
        revisit_when,
        deps,
        targets,
        explicit_slug,
        notes,
    } = spec;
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
    let content = serialize_toml_frontmatter(
        &fm,
        &format!(
            "\n## Approach\n\n{app_txt}\n\n## Obstruction\n\n{obs_txt}\n\n## Notes\n\n{notes_txt}"
        ),
    )?;
    let path = cards_dir.join(format!("{slug}.md"));
    write_new_file_exclusive(&path, content.as_bytes())?;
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
        return create_dead_end_card(
            root,
            thread,
            DeadEndCardSpec {
                title: clean_title,
                approach: clean_seed.as_deref().unwrap_or(""),
                obstruction: "",
                revisit_when: None,
                deps: Vec::new(),
                targets: Vec::new(),
                explicit_slug,
                notes: note_prov.as_deref(),
            },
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
    let content = render_card_template(
        &slug,
        clean_title,
        kind,
        clean_seed.as_deref(),
        note_prov.as_deref(),
    );
    write_new_file_exclusive(&path, content.as_bytes())?;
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
    write_new_file_exclusive(&path, content.as_bytes())?;
    Ok((fname, path))
}

/// Typed card frontmatter link field accepted by `update_claim_link`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CardLinkField {
    Deps,
    Targets,
    Sources,
    Conventions,
    LeanFile,
    LeanDecls,
}

impl CardLinkField {
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim() {
            "deps" => Ok(Self::Deps),
            "targets" => Ok(Self::Targets),
            "sources" => Ok(Self::Sources),
            "conventions" => Ok(Self::Conventions),
            "lean_file" => Ok(Self::LeanFile),
            "lean_decls" => Ok(Self::LeanDecls),
            other => bail!("unsupported link field `{other}`"),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Deps => "deps",
            Self::Targets => "targets",
            Self::Sources => "sources",
            Self::Conventions => "conventions",
            Self::LeanFile => "lean_file",
            Self::LeanDecls => "lean_decls",
        }
    }
}

/// Safely add or remove an entry in a card's frontmatter link field (`deps`, `targets`, `sources`,
/// `conventions`, `lean_file`, or `lean_decls`) while preserving the card markdown body verbatim.
/// Supports cross-thread `deps = ["other-thread/card"]`.
pub fn update_claim_link(
    root: &Path,
    thread: &str,
    claim: &str,
    field: CardLinkField,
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
    if field == CardLinkField::LeanFile {
        if add {
            let thread_dir = root.join("threads").join(thread);
            safe_join(&thread_dir, val)?;
            fm.lean_file = Some(val.to_string());
        } else if fm.lean_file.as_deref() == Some(val) || val == "*" {
            fm.lean_file = None;
        }
        let updated = serialize_toml_frontmatter(&fm, &body)?;
        atomic_write_bytes(&path, updated.as_bytes())?;
        return Ok(());
    }
    let (list, norm_val) = match field {
        CardLinkField::Deps | CardLinkField::Targets => {
            if add && field == CardLinkField::Targets && fm.kind != CardKind::DeadEnd {
                bail!("`targets` can only be added on `kind = \"dead_end\"` cards");
            }
            let (dep_t, dep_c) = crate::merkle::parse_card_ref(thread, val);
            if add && dep_t == thread && dep_c == claim {
                bail!("card cannot reference itself in `{}`", field.as_str());
            }
            if add && (!is_valid_slug(dep_t) || !is_valid_slug(dep_c)) {
                bail!("invalid card reference `{val}`");
            }
            let norm = if dep_t == thread {
                dep_c.to_string()
            } else {
                format!("{dep_t}/{dep_c}")
            };
            let target_vec = if field == CardLinkField::Deps {
                &mut fm.deps
            } else {
                &mut fm.targets
            };
            (target_vec, norm)
        }
        CardLinkField::Sources => {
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
        CardLinkField::Conventions => (&mut fm.conventions, val.to_string()),
        CardLinkField::LeanDecls => {
            if add && !crate::lean::is_valid_lean_decl_name(val) {
                bail!("invalid Lean declaration name `{val}`");
            }
            (&mut fm.lean_decls, val.to_string())
        }
        CardLinkField::LeanFile => unreachable!("handled above"),
    };
    if add {
        if matches!(field, CardLinkField::Deps | CardLinkField::Targets) {
            let target_ref = crate::merkle::parse_card_ref(thread, &norm_val);
            if !list
                .iter()
                .any(|x| crate::merkle::parse_card_ref(thread, x) == target_ref)
            {
                list.push(norm_val);
            }
        } else if field == CardLinkField::Sources {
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
    } else if matches!(field, CardLinkField::Deps | CardLinkField::Targets) {
        let target_ref = crate::merkle::parse_card_ref(thread, val);
        list.retain(|x| crate::merkle::parse_card_ref(thread, x) != target_ref);
    } else if field == CardLinkField::Sources {
        let target_ref = crate::library::parse_source_ref(val);
        list.retain(|x| crate::library::parse_source_ref(x) != target_ref);
    } else {
        list.retain(|x| x != val);
    }
    let updated = serialize_toml_frontmatter(&fm, &body)?;
    atomic_write_bytes(&path, updated.as_bytes())?;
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
                        DeadEndCardSpec {
                            title: &r.title,
                            approach: &r.summary,
                            obstruction: &r.obstacle,
                            revisit_when: if r.revisit_when.trim().is_empty() {
                                None
                            } else {
                                Some(r.revisit_when.as_str())
                            },
                            deps: Vec::new(),
                            targets: r.claims.clone(),
                            explicit_slug: Some(&card_slug),
                            notes: None,
                        },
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
            atomic_write_bytes(&scratch_path, cur.as_bytes())?;
            out.scratch_notes_migrated += scratch_entries.len();
        }
        fs::remove_file(&rpath)?;
        out.routes_files_removed += 1;
    }

    Ok(out)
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

/// Options for promoting a library excerpt into an audit `claim` card.
#[derive(Debug, Clone, Copy, Default)]
pub struct FromExcerptOptions<'a> {
    pub explicit_slug: Option<&'a str>,
    pub explicit_title: Option<&'a str>,
    pub lock: bool,
    pub force: bool,
    pub rewire: bool,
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

fn collect_excerpt_prereqs_and_conventions(
    ws: &Workspace,
    td: &ThreadData,
    source_id: &str,
    ex_slug: &str,
    ex_doc: &ExcerptDoc,
    canonical_ae: &str,
    warnings: &mut Vec<String>,
) -> (Vec<String>, Vec<String>) {
    let thread = td.slug.as_str();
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

    let mut conv_set: BTreeSet<String> = BTreeSet::new();
    for v in ws
        .library
        .walk_excerpt_bfs([(source_id.to_string(), ex_slug.to_string())], None)
    {
        if let Some(cur_ex) = ws
            .library
            .excerpts
            .get(&v.source_id)
            .and_then(|m| m.get(&v.excerpt_slug))
        {
            for ck in &cur_ex.frontmatter.conventions {
                conv_set.insert(ck.clone());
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

    (
        sources_set.into_iter().collect(),
        conv_set.into_iter().collect(),
    )
}

fn collect_excerpt_citers(
    ws: &Workspace,
    source_id: &str,
    ex_slug: &str,
) -> (Vec<String>, Vec<String>) {
    let mut direct_set: BTreeSet<crate::merkle::CardKey> = BTreeSet::new();
    let mut trans_set: BTreeSet<crate::merkle::CardKey> = BTreeSet::new();
    for (ot_slug, otd) in &ws.threads {
        for (oc_id, ocdoc) in &otd.claims {
            if ocdoc.frontmatter.lifecycle != Lifecycle::Active
                || ocdoc.frontmatter.kind == CardKind::DeadEnd
            {
                continue;
            }
            let seeds: Vec<(String, String)> = ocdoc
                .frontmatter
                .sources
                .iter()
                .filter_map(|raw| {
                    let (s, e) = crate::library::parse_source_ref(raw);
                    e.map(|ex| (s.to_string(), ex.to_string()))
                })
                .collect();
            let direct = seeds.iter().any(|(s, e)| s == source_id && e == ex_slug);
            if direct {
                direct_set.insert(crate::merkle::CardKey::new(ot_slug, oc_id));
                continue;
            }
            if ws
                .library
                .walk_excerpt_bfs(seeds, None)
                .iter()
                .any(|v| v.source_id == source_id && v.excerpt_slug == ex_slug)
            {
                trans_set.insert(crate::merkle::CardKey::new(ot_slug, oc_id));
            }
        }
    }
    let rev_adj = crate::frontier::build_reverse_adjacency(ws);
    let seed_citers: Vec<crate::merkle::CardKey> =
        direct_set.iter().chain(trans_set.iter()).cloned().collect();
    for dk in crate::frontier::collect_downstream_cards(&rev_adj, seed_citers) {
        if ws.card(&dk.thread, &dk.card).is_some_and(|d| {
            d.frontmatter.lifecycle == Lifecycle::Active && d.frontmatter.kind != CardKind::DeadEnd
        }) && !direct_set.contains(&dk)
        {
            trans_set.insert(dk);
        }
    }
    (
        direct_set.into_iter().map(|k| k.to_string()).collect(),
        trans_set.into_iter().map(|k| k.to_string()).collect(),
    )
}

struct PreparedCiterRewire {
    path: PathBuf,
    citer: String,
    dep_ref: String,
    serialized: String,
}

fn prepare_citer_rewires(
    ws: &Workspace,
    thread: &str,
    slug: &str,
    source_id: &str,
    ex_slug: &str,
    direct_citers: &[String],
) -> Result<Vec<PreparedCiterRewire>> {
    let mut prepared = Vec::new();
    for citer in direct_citers {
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
            slug.to_string()
        } else {
            format!("{thread}/{slug}")
        };
        if !cfm
            .deps
            .iter()
            .any(|x| crate::merkle::parse_card_ref(ct, x) == (thread, slug))
        {
            cfm.deps.push(dep_ref.clone());
        }
        let serialized = serialize_toml_frontmatter(&cfm, &cbody)?;
        prepared.push(PreparedCiterRewire {
            path: citer_path,
            citer: citer.clone(),
            dep_ref,
            serialized,
        });
    }
    Ok(prepared)
}

/// Create a new `claim` card auditing an ingested `library/excerpts/<source>/<slug>.md` theorem.
/// Records `audited_excerpt` (separate from `sources` to avoid circular citations and `suspect`
/// deadlocks), seeds `## Statement` from `ex.verbatim_body`, copies root + transitive context
/// `conventions` (warning on thread-local shadows), links canonicalized prerequisite `context`
/// excerpts (excluding the audited excerpt itself) in `sources`, and when `opts.rewire` is set,
/// rewrites every direct active non-`DeadEnd` citer from `sources` to `deps`.
pub fn create_card_from_excerpt(
    root: &Path,
    thread: &str,
    excerpt_ref: &str,
    opts: FromExcerptOptions<'_>,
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

    if !opts.force {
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
        if opts.lock {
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

    let (sources, conventions) = collect_excerpt_prereqs_and_conventions(
        &ws,
        td,
        source_id,
        ex_slug,
        ex_doc,
        &canonical_ae,
        &mut warnings,
    );
    let (direct_citers, transitive_citers) = collect_excerpt_citers(&ws, source_id, ex_slug);

    let title = opts
        .explicit_title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(ex_doc.frontmatter.title.as_str())
        .to_string();

    let cards_dir = td.dir.join("cards");
    fs::create_dir_all(&cards_dir)?;
    let slug = match opts.explicit_slug.map(str::trim).filter(|s| !s.is_empty()) {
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

    let prepared_rewires = if opts.rewire {
        prepare_citer_rewires(&ws, thread, &slug, source_id, ex_slug, &direct_citers)?
    } else {
        Vec::new()
    };
    let rewired_citers: Vec<String> = prepared_rewires.iter().map(|r| r.citer.clone()).collect();

    if opts.rewire && !prepared_rewires.is_empty() {
        notes_body.push_str("\n\n### Rewired direct citers\n");
        for r in &prepared_rewires {
            notes_body.push_str(&format!(
                "\n- `{}` (swapped `{canonical_ae}` -> `{}`)",
                r.citer, r.dep_ref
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
    let content = serialize_toml_frontmatter(&fm, &body)?;
    write_new_file_exclusive(&card_path, content.as_bytes())?;
    for r in &prepared_rewires {
        atomic_write_bytes(&r.path, r.serialized.as_bytes())
            .with_context(|| format!("write rewired citer {}", r.path.display()))?;
    }

    let mut locked = false;
    if opts.lock {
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
#[cfg(test)]
mod tests {
    use super::card_doc::rewrite_body_for_kind_change;
    use super::init::render_project_flake;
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
            create_card_from_excerpt(root, "missing", "paper#ex-a", FromExcerptOptions::default())
                .is_err()
        );
        // Stub excerpt fails cleanly.
        assert!(
            create_card_from_excerpt(root, "t1", "paper#stub", FromExcerptOptions::default())
                .is_err()
        );

        // Create card from ex-a with --lock.
        let created = create_card_from_excerpt(
            root,
            "t1",
            "paper#ex-a",
            FromExcerptOptions {
                explicit_slug: Some("audit-a"),
                lock: true,
                ..FromExcerptOptions::default()
            },
        )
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
        let link_err = update_claim_link(
            root,
            "t1",
            "audit-a",
            CardLinkField::Sources,
            "paper#ex-a",
            true,
        )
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
            FromExcerptOptions {
                explicit_slug: Some("audit-target"),
                lock: true,
                ..FromExcerptOptions::default()
            },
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
            FromExcerptOptions {
                explicit_slug: Some("audit-target-2"),
                ..FromExcerptOptions::default()
            },
        )
        .unwrap_err()
        .to_string();
        assert!(dup_err.contains("already audited by active card"));

        // With `force = true`, second audit card succeeds.
        let forced = create_card_from_excerpt(
            root,
            "t1",
            "paper#target",
            FromExcerptOptions {
                explicit_slug: Some("audit-target-2"),
                force: true,
                ..FromExcerptOptions::default()
            },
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
            FromExcerptOptions {
                explicit_slug: Some("audit-vanish"),
                ..FromExcerptOptions::default()
            },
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
            crate::library::CreateExcerptOpts {
                locator: Some("p. 10"),
                initial_status: ExcerptStatus::Verified,
                body: Some("Let $K$ be a complete field.\n\n## Notes\n\n[? context doubt: check imperfect residue field]"),
                ..Default::default()
            },
        )
        .unwrap();
        crate::library::create_excerpt_with_meta(
            root,
            "serre",
            "Main Lemma",
            crate::library::CreateExcerptOpts {
                locator: Some("p. 20"),
                initial_status: ExcerptStatus::Verified,
                body: Some(
                    "Then $G_i$ is normal.\n\n## Notes\n\n[? audited doubt: verify indexing shift]",
                ),
                context: &["setup-def".to_string()],
                ..Default::default()
            },
        )
        .unwrap();
        crate::library::create_excerpt_with_meta(
            root,
            "serre",
            "Uncited Prop",
            crate::library::CreateExcerptOpts {
                locator: Some("p. 30"),
                body: Some(
                    "Freshly ingested prop.\n\n## Notes\n\n[? uncited excerpt doubt: check p=2]",
                ),
                ..Default::default()
            },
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
        let out = create_card_from_excerpt(
            root,
            "t1",
            "serre#main-lemma",
            FromExcerptOptions {
                explicit_slug: Some("audit-main"),
                rewire: true,
                ..FromExcerptOptions::default()
            },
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
        assert!(update_claim_link(root, "t1", "c1", CardLinkField::Deps, "c1", true).is_err());
        assert!(CardLinkField::parse("unknown_field").is_err());
        update_claim_link(root, "t1", "c1", CardLinkField::Deps, "t2/u1", true).unwrap();
        update_claim_link(root, "t1", "c1", CardLinkField::Deps, "c2", true).unwrap();
        let ws_linked = Workspace::load(root).unwrap();
        assert_eq!(
            ws_linked.card("t1", "c1").unwrap().frontmatter.deps,
            vec!["t2/u1".to_string(), "c2".to_string()]
        );
        update_claim_link(root, "t1", "c1", CardLinkField::Deps, "t2/u1", false).unwrap();
        update_claim_link(root, "t1", "c1", CardLinkField::Deps, "c2", false).unwrap();
        update_claim_link(
            root,
            "t1",
            "c1",
            CardLinkField::LeanFile,
            "formal/Proof.lean",
            true,
        )
        .unwrap();
        update_claim_link(root, "t1", "c1", CardLinkField::LeanFile, "*", false).unwrap();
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

    #[test]
    fn atomic_write_permissions_exclusive_create_and_cone_dead_end_policy() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // 1. atomic_write_bytes sets 0o644 on new files and preserves custom permissions on overwrite.
        let new_file = root.join("sub/data.txt");
        atomic_write_bytes(&new_file, b"first").unwrap();
        assert_eq!(fs::read_to_string(&new_file).unwrap(), "first");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&new_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o644, "new atomic file must be world-readable 0644");
            fs::set_permissions(&new_file, fs::Permissions::from_mode(0o640)).unwrap();
            atomic_write_bytes(&new_file, b"second").unwrap();
            let preserved = fs::metadata(&new_file).unwrap().permissions().mode() & 0o777;
            assert_eq!(preserved, 0o640, "existing permissions must be preserved");
        }

        // 2. write_new_file_exclusive creates once and fails on collision without overwriting.
        let excl = root.join("cards/new.md");
        write_new_file_exclusive(&excl, b"original").unwrap();
        assert!(write_new_file_exclusive(&excl, b"overwrite").is_err());
        assert_eq!(fs::read_to_string(&excl).unwrap(), "original");

        // 3. collect_card_cone_paths with skip_dead_end_expansion excludes DeadEnd cited sources
        //    and upstream deps while retaining the DeadEnd card and its own checks.
        let ws_root = root.join("ws");
        init_workspace(&ws_root, "cone-ws", "t1", VerificationMode::Hybrid).unwrap();
        create_card(&ws_root, "t1", "live", "Live card", CardKind::Claim).unwrap();
        let (dead_slug, dead_path) = create_dead_end_card(
            &ws_root,
            "t1",
            DeadEndCardSpec {
                title: "Dead branch",
                approach: "Tried shortcut.",
                obstruction: "Fails on n=3.",
                deps: vec!["live".into()],
                targets: vec!["live".into()],
                explicit_slug: Some("dead-branch"),
                ..DeadEndCardSpec::default()
            },
        )
        .unwrap();
        let raw_dead = fs::read_to_string(&dead_path).unwrap();
        let (mut dead_fm, dead_body) = split_frontmatter(&raw_dead).unwrap();
        dead_fm.sources.push("paper#ex1".into());
        atomic_write_bytes(
            &dead_path,
            serialize_toml_frontmatter(&dead_fm, &dead_body)
                .unwrap()
                .as_bytes(),
        )
        .unwrap();

        let ws = Workspace::load(&ws_root).unwrap();
        let cone = collect_card_cone_paths(
            &ws,
            [crate::merkle::CardKey::new("t1", &dead_slug)],
            ConePathOptions {
                include_evidence: true,
                include_transcripts: true,
                skip_dead_end_expansion: true,
                only_existing_deps: true,
                ..ConePathOptions::default()
            },
        );
        assert!(cone.paths.contains("threads/t1/cards/dead-branch.md"));
        assert!(!cone.paths.contains("threads/t1/cards/live.md"));
        assert!(!cone.paths.contains("library/excerpts/paper/ex1.md"));
    }

    #[test]
    fn dead_end_morphing_route_migration_and_targets_guard() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "dead-ws", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "base-lem", "Base Lemma", CardKind::Claim).unwrap();
        create_card(root, "t1", "main-thm", "Main Theorem", CardKind::Claim).unwrap();

        let main_path = root.join("threads/t1/cards/main-thm.md");
        fs::write(
            &main_path,
            "+++\ntitle = \"Main Theorem\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $f(n) > 0$.\n\n## Proof\n\nAttempted induction on $n$ using the naive inequality.\n\n## Notes\n\nOriginal note.\n",
        )
        .unwrap();

        // Refuses without force when proof exists.
        assert!(set_card_kind(root, "t1", "main-thm", CardKind::DeadEnd, false).is_err());
        // Morph CLAIM -> DEAD with force=true archives proof draft under ## Notes and adds ## Obstruction.
        let m1 = set_card_kind(root, "t1", "main-thm", CardKind::DeadEnd, true).unwrap();
        assert!(m1.changed);
        let after_dead = fs::read_to_string(&main_path).unwrap();
        assert!(after_dead.contains("kind = \"dead_end\""));
        assert!(after_dead.contains("## Approach"));
        assert!(after_dead.contains("## Obstruction"));
        assert!(after_dead.contains("### Prior proof draft"));
        assert!(after_dead.contains("Attempted induction on $n$"));
        assert!(after_dead.contains("Original note."));

        // Fill in a concrete obstruction and revive DEAD -> CLAIM.
        let with_obs = after_dead.replace(
            "Record the concrete obstruction or counterexample here.",
            "Counterexample at $n = 2$: $f(2) = -1$.",
        );
        fs::write(&main_path, with_obs).unwrap();
        let m2 = set_card_kind(root, "t1", "main-thm", CardKind::Claim, false).unwrap();
        assert!(m2.changed);
        let after_revive = fs::read_to_string(&main_path).unwrap();
        assert!(after_revive.contains("## Statement"));
        assert!(after_revive.contains("## Proof"));
        assert!(after_revive.contains("### Prior obstruction"));
        assert!(after_revive.contains("Counterexample at $n = 2$"));
        assert!(after_revive.contains("### Prior proof draft"));

        // Adding `targets` on a live Claim card is rejected.
        assert!(
            update_claim_link(
                root,
                "t1",
                "main-thm",
                CardLinkField::Targets,
                "base-lem",
                true,
            )
            .is_err()
        );

        // migrate_routes converts legacy routes.toml -> DEAD cards + scratch.md.
        add_route(
            root,
            "t1",
            Some("old-sieve"),
            RouteEntry {
                title: "Legacy Sieve Dead End".into(),
                status: RouteStatus::DeadEnd,
                summary: "Try Selberg sieve directly.".into(),
                obstacle: "Parity barrier blocks lower bound.".into(),
                revisit_when: "If bilinear estimate improves.".into(),
                claims: vec!["main-thm".into()],
                updated_at: None,
            },
        )
        .unwrap();
        add_route(
            root,
            "t1",
            Some("active-plan"),
            RouteEntry {
                title: "Active Strategy Note".into(),
                status: RouteStatus::Active,
                summary: "Use spectral flattening.".into(),
                obstacle: String::new(),
                revisit_when: String::new(),
                claims: vec![],
                updated_at: None,
            },
        )
        .unwrap();
        let mig = migrate_routes(root).unwrap();
        assert_eq!(mig.routes_files_removed, 1);
        assert_eq!(mig.dead_end_cards_created.len(), 1);
        assert_eq!(mig.scratch_notes_migrated, 1);
        assert!(!root.join("threads/t1/routes.toml").exists());
        let scratch = fs::read_to_string(root.join("threads/t1/notes/scratch.md")).unwrap();
        assert!(scratch.contains("Active Strategy Note"));
    }
}
