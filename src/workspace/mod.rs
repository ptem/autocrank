mod card_doc;
mod card_edit;
mod cone;
mod context;
mod extract;
mod init;
mod refactor;
mod refactor_rewrite;
mod thread_ops;
mod threads;
mod workspace_context;

pub use card_doc::*;
pub use card_edit::*;
pub use cone::*;
pub use context::*;
pub use extract::*;
pub use init::*;
pub use refactor::*;
pub use thread_ops::*;
pub use threads::*;
pub use workspace_context::*;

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

/// Read a workspace-relative file at a validated Git revision (`HEAD` or hex OID) using
/// `--end-of-options` and `./`-prefixed paths so subdirectory workspaces inside monorepos work.
pub(crate) fn git_show_workspace_file(
    ws_root: &Path,
    git_ref: &str,
    rel_path: &str,
) -> Option<Vec<u8>> {
    if !crate::git::is_safe_git_oid_or_head(git_ref) || rel_path.contains('\0') {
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
    _slug: &str,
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
                 Write the proof here (or set `proof_file` in frontmatter for a full LaTeX or Typst proof).\n\n\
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
            let norm = if add {
                normalize_card_ref_for_field(thread, claim, field.as_str(), val)
                    .map_err(anyhow::Error::msg)?
            } else {
                let (dep_t, dep_c) = crate::merkle::parse_card_ref(thread, val);
                if dep_t == thread {
                    dep_c.to_string()
                } else {
                    format!("{dep_t}/{dep_c}")
                }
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

pub(super) fn upsert_convention_file(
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
            let mut cur = match fs::read_to_string(&scratch_path) {
                Ok(s) => s,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
                Err(e) => {
                    return Err(
                        anyhow::Error::new(e).context(format!("read {}", scratch_path.display()))
                    );
                }
            };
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
mod tests;
