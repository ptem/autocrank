mod card_doc;
mod card_edit;
mod extract;
mod git_paths;
mod init;

pub(crate) use crate::fsutil::{
    FenceState, FsTransaction, MAX_WORKSPACE_TEXT_FILE_BYTES, is_h2_heading, match_h2_keyword,
    read_regular_file_bounded, serialize_toml_frontmatter, verify_anchored_dir_chain,
    write_new_file_exclusive,
};
pub use crate::fsutil::{
    atomic_write_bytes, find_executable, is_valid_slug, safe_join, slugify, unique_slug_in,
};
pub(crate) use crate::git::main_worktree_workspace_root;
pub use card_doc::*;
pub use card_edit::*;
pub use extract::*;
pub use git_paths::*;
pub use init::*;

use crate::library::{LibraryData, load_library};
use crate::model::*;
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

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
    /// Pure flat-file spool declarations (`spools.toml`) and CLI-owned pins (`.evidence/_spools/`).
    pub spools: SpoolWorkspaceState,
    pub parse_errors: Vec<String>,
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
    let out = crate::git::git_readonly_cmd(ws_root)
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

fn load_optional_toml<T: serde::de::DeserializeOwned + Default>(
    path: &Path,
    rel_label: &str,
    parse_errors: &mut Vec<String>,
) -> T {
    match fs::symlink_metadata(path) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                parse_errors.push(format!("{rel_label}: refusing symlink or non-regular file"));
                return T::default();
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return T::default(),
        Err(e) => {
            parse_errors.push(format!("{rel_label}: {e}"));
            return T::default();
        }
    }
    match crate::fsutil::read_regular_file_bounded(
        path,
        crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
    )
    .and_then(|bytes| String::from_utf8(bytes).map_err(|e| anyhow!("invalid UTF-8: {e}")))
    .and_then(|s| toml::from_str::<T>(&s).map_err(|e| anyhow!("{e}")))
    {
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
        let proj_bytes = crate::fsutil::read_regular_file_bounded(
            &proj_path,
            crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
        )
        .with_context(|| format!("read {}", proj_path.display()))?;
        let proj_str = String::from_utf8(proj_bytes)
            .with_context(|| format!("decode UTF-8 {}", proj_path.display()))?;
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
        match fs::symlink_metadata(&threads_dir) {
            Ok(md) if md.file_type().is_symlink() => {
                parse_errors.push("threads: refusing symlinked threads directory".to_string());
            }
            Ok(md) if md.is_dir() => {
                let mut entries: Vec<_> =
                    fs::read_dir(&threads_dir)?.filter_map(|e| e.ok()).collect();
                entries.sort_by_key(|e| e.file_name());
                for entry in entries {
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    let path = entry.path();
                    let slug = entry.file_name().to_string_lossy().to_string();
                    if slug.starts_with('.') {
                        continue;
                    }
                    if ft.is_symlink() {
                        parse_errors.push(format!(
                            "threads/{slug}: refusing symlinked thread directory"
                        ));
                        continue;
                    }
                    if !ft.is_dir() {
                        continue;
                    }
                    let tc_path = path.join("thread.toml");
                    match fs::symlink_metadata(&tc_path) {
                        Ok(m) if m.file_type().is_symlink() => {
                            parse_errors.push(format!(
                                "threads/{slug}/thread.toml: refusing symlinked thread.toml"
                            ));
                            continue;
                        }
                        Ok(m) if m.is_file() => {}
                        _ => continue,
                    }
                    let td = Self::load_thread(&root, &slug, &path)?;
                    threads.insert(slug, td);
                }
            }
            _ => {}
        }

        let library = load_library(&root);
        let spools = crate::spool::load_spools_workspace_state(&root);
        if let Some(ref err) = spools.config_error {
            parse_errors.push(format!("spools.toml: {err}"));
        }

        Ok(Self {
            root,
            root_alias,
            config,
            conventions,
            threads,
            library,
            spools,
            parse_errors,
        })
    }

    fn load_thread(root: &Path, slug: &str, dir: &Path) -> Result<ThreadData> {
        let mut parse_errors = Vec::new();
        let tc_path = dir.join("thread.toml");
        let tc_bytes = crate::fsutil::read_regular_file_bounded(
            &tc_path,
            crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
        )
        .with_context(|| format!("read {}", tc_path.display()))?;
        let tc_str = String::from_utf8(tc_bytes)
            .with_context(|| format!("decode UTF-8 {}", tc_path.display()))?;
        let config: ThreadConfig =
            toml::from_str(&tc_str).with_context(|| format!("parse {}", tc_path.display()))?;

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
        match fs::symlink_metadata(&cards_dir) {
            Ok(md) if md.file_type().is_symlink() => {
                parse_errors.push(format!(
                    "threads/{slug}/cards: refusing symlinked cards directory"
                ));
            }
            Ok(md) if md.is_dir() => {
                let mut entries: Vec<_> =
                    fs::read_dir(&cards_dir)?.filter_map(|e| e.ok()).collect();
                entries.sort_by_key(|e| e.file_name());
                for entry in entries {
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    let p = entry.path();
                    if p.extension().and_then(|e| e.to_str()) != Some("md") {
                        continue;
                    }
                    let id = p
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or_default()
                        .to_string();
                    let rel = format!("threads/{slug}/cards/{id}.md");
                    if ft.is_symlink() {
                        parse_errors.push(format!("{rel}: refusing symlinked card file"));
                        continue;
                    }
                    if !p.is_file() {
                        continue;
                    }
                    match crate::fsutil::read_regular_file_bounded(
                        &p,
                        crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
                    )
                    .and_then(|bytes| {
                        String::from_utf8(bytes).map_err(|e| anyhow!("invalid UTF-8: {e}"))
                    })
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
            _ => {}
        }

        // Load CLI-owned evidence files
        let mut evidence = BTreeMap::new();
        let mut invalid_evidence = BTreeMap::new();
        let ev_root = root.join(".evidence");
        let ev_dir = ev_root.join(slug);
        match fs::symlink_metadata(&ev_root) {
            Ok(md) if md.file_type().is_symlink() => {
                parse_errors.push(".evidence: refusing symlinked evidence directory".to_string());
            }
            Ok(md) if md.is_dir() => match fs::symlink_metadata(&ev_dir) {
                Ok(em) if em.file_type().is_symlink() => {
                    parse_errors.push(format!(
                        ".evidence/{slug}: refusing symlinked thread evidence directory"
                    ));
                }
                Ok(em) if em.is_dir() => {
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
                        if entry.file_type().is_ok_and(|ft| ft.is_symlink()) {
                            let msg = "refusing symlinked evidence file".to_string();
                            parse_errors.push(format!(".evidence/{slug}/{id}.json: {msg}"));
                            invalid_evidence.insert(id, msg);
                            continue;
                        }
                        let raw = match crate::fsutil::read_regular_file_bounded(
                            &p,
                            crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
                        )
                        .and_then(|bytes| {
                            String::from_utf8(bytes).map_err(|e| anyhow!("invalid UTF-8: {e}"))
                        }) {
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
                            && serde_json::from_str::<crate::model::ManuscriptVerifyReceipt>(&raw)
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
                _ => {}
            },
            _ => {}
        }

        // Load thread scratch / reading notes (explicitly outside the epistemic state machine)
        let mut notes = Vec::new();
        let notes_dir = dir.join("notes");
        if fs::symlink_metadata(&notes_dir).is_ok_and(|m| !m.file_type().is_symlink() && m.is_dir())
        {
            let mut entries: Vec<_> = fs::read_dir(&notes_dir)?.filter_map(|e| e.ok()).collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                if entry.file_type().is_ok_and(|ft| ft.is_symlink()) {
                    continue;
                }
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
                if crate::conventions::is_generated_macros_sidecar(&fname) {
                    continue;
                }
                let raw_text = crate::fsutil::read_regular_file_bounded(
                    &p,
                    crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
                )
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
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

    #[cfg(test)]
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
        let _lock =
            crate::fsutil::acquire_domain_lock(&self.root, crate::fsutil::LockDomain::Evidence)?;
        let mut ev = self
            .load_evidence_strict(thread, claim)?
            .unwrap_or_default();
        let (changed, res) = f(&mut ev)?;
        if changed {
            let ev_dir = crate::fsutil::verify_anchored_dir_chain(
                &self.root,
                &format!(".evidence/{thread}"),
            )?;
            let p = ev_dir.join(format!("{claim}.json"));
            if fs::symlink_metadata(&p).is_ok_and(|m| m.file_type().is_symlink()) {
                bail!("refusing to write symlinked evidence file {}", p.display());
            }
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
                let hits =
                    doc.frontmatter.targets.iter().any(|raw| {
                        crate::identifiers::parse_card_ref(tslug, raw) == (thread, card_id)
                    });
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
                let explicit =
                    doc.frontmatter.targets.iter().any(|raw| {
                        crate::identifiers::parse_card_ref(tslug, raw) == (thread, card_id)
                    });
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
                let from_dep =
                    doc.frontmatter.deps.iter().any(|raw| {
                        crate::identifiers::parse_card_ref(tslug, raw) == (thread, card_id)
                    });
                let also_target =
                    doc.frontmatter.targets.iter().any(|raw| {
                        crate::identifiers::parse_card_ref(tslug, raw) == (thread, card_id)
                    });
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

#[cfg(test)]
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
    let cards_dir =
        crate::fsutil::verify_anchored_dir_chain(root, &format!("threads/{thread}/cards"))?;
    let path = cards_dir.join(format!("{slug}.md"));
    if fs::symlink_metadata(&path).is_ok() {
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
    let tdir = crate::fsutil::verify_anchored_dir_chain(root, &format!("threads/{thread}"))?;
    if !fs::symlink_metadata(tdir.join("thread.toml"))
        .is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
    {
        bail!("unknown thread `{thread}`");
    }
    let cards_dir =
        crate::fsutil::verify_anchored_dir_chain(root, &format!("threads/{thread}/cards"))?;
    fs::create_dir_all(&cards_dir)?;
    let _cards_lock = crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Cards)?;
    let explicit = explicit_slug.map(str::trim).filter(|s| !s.is_empty());
    let base_slug = slugify(title);
    let mut attempt = 0usize;
    let (slug, path) = loop {
        let cand_slug = match explicit {
            Some(trimmed) => {
                if !is_valid_slug(trimmed) {
                    bail!("invalid card slug `{trimmed}`");
                }
                if fs::symlink_metadata(cards_dir.join(format!("{trimmed}.md"))).is_ok() {
                    bail!("card `{thread}/{trimmed}` already exists");
                }
                trimmed.to_string()
            }
            None => unique_slug_in(&cards_dir, &base_slug, ".md"),
        };

        let clean_refs = |vals: &[String]| -> Result<Vec<String>> {
            let mut out = Vec::new();
            for raw in vals {
                let v = raw.trim();
                if v.is_empty() {
                    continue;
                }
                let (rt, rc) = crate::identifiers::parse_card_ref(thread, v);
                if !is_valid_slug(rt) || !is_valid_slug(rc) {
                    bail!("invalid card reference `{v}`");
                }
                if rt == thread && rc == cand_slug {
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
            deps: clean_refs(&deps)?,
            targets: clean_refs(&targets)?,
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
        let cand_path = cards_dir.join(format!("{cand_slug}.md"));
        match write_new_file_exclusive(&cand_path, content.as_bytes()) {
            Ok(()) => break (cand_slug, cand_path),
            Err(e)
                if explicit.is_none()
                    && attempt < 32
                    && e.chain().any(|c| {
                        c.downcast_ref::<std::io::Error>()
                            .is_some_and(|io| io.kind() == std::io::ErrorKind::AlreadyExists)
                    }) =>
            {
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    };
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
    let tdir = crate::fsutil::verify_anchored_dir_chain(root, &format!("threads/{thread}"))?;
    if !fs::symlink_metadata(tdir.join("thread.toml"))
        .is_ok_and(|m| !m.file_type().is_symlink() && m.is_file())
    {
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

    let cards_dir =
        crate::fsutil::verify_anchored_dir_chain(root, &format!("threads/{thread}/cards"))?;
    fs::create_dir_all(&cards_dir)?;
    let _cards_lock = crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Cards)?;
    let explicit = explicit_slug.map(str::trim).filter(|s| !s.is_empty());
    let base_slug = slugify(clean_title);
    let mut attempt = 0usize;
    loop {
        let slug = match explicit {
            Some(s) => s.to_string(),
            None => unique_slug_in(&cards_dir, &base_slug, ".md"),
        };
        if !is_valid_slug(&slug) {
            bail!("invalid card slug `{slug}`");
        }
        let path = cards_dir.join(format!("{slug}.md"));
        if explicit.is_some() && fs::symlink_metadata(&path).is_ok() {
            bail!("card `{thread}/{slug}` already exists");
        }
        let content = render_card_template(
            &slug,
            clean_title,
            kind,
            clean_seed.as_deref(),
            note_prov.as_deref(),
        );
        match write_new_file_exclusive(&path, content.as_bytes()) {
            Ok(()) => return Ok((slug, path)),
            Err(e)
                if explicit.is_none()
                    && attempt < 32
                    && e.chain().any(|c| {
                        c.downcast_ref::<std::io::Error>()
                            .is_some_and(|io| io.kind() == std::io::ErrorKind::AlreadyExists)
                    }) =>
            {
                attempt += 1;
            }
            Err(e) => return Err(e),
        }
    }
}

/// Create a new Markdown, LaTeX, or Typst note in `threads/<thread>/notes/` from a name.
pub fn create_note(root: &Path, thread: &str, name: &str) -> Result<(String, PathBuf)> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    let thread_dir = crate::fsutil::verify_anchored_dir_chain(root, &format!("threads/{thread}"))?;
    let thread_toml = thread_dir.join("thread.toml");
    if !fs::symlink_metadata(&thread_toml)
        .is_ok_and(|md| !md.file_type().is_symlink() && md.is_file())
    {
        bail!("unknown thread `{thread}`");
    }
    let notes_dir =
        crate::fsutil::verify_anchored_dir_chain(root, &format!("threads/{thread}/notes"))?;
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
    let tex_title = trimmed
        .replace('\\', "\\textbackslash{}")
        .replace('{', "\\{")
        .replace('}', "\\}")
        .replace('_', "\\_")
        .replace('%', "\\%")
        .replace('&', "\\&")
        .replace('#', "\\#")
        .replace('$', "\\$");
    let content = match ext {
        ".tex" => format!(
            "\\documentclass[11pt]{{article}}\n\
             \\usepackage{{amsmath,amssymb,amsthm}}\n\
             \\title{{{tex_title}}}\n\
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
    card_edit::check_thread_not_settled(root, thread)
        .map_err(card_edit::CardEditError::into_anyhow)?;
    let val = value.trim();
    if val.is_empty() {
        bail!("link value cannot be empty");
    }
    let _cards_lock = crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Cards)?;
    let cards_dir =
        crate::fsutil::verify_anchored_dir_chain(root, &format!("threads/{thread}/cards"))?;
    let path = cards_dir.join(format!("{claim}.md"));
    let raw_bytes = crate::fsutil::read_regular_file_bounded(
        &path,
        crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
    )
    .with_context(|| format!("read {}", path.display()))?;
    let raw = String::from_utf8(raw_bytes)
        .with_context(|| format!("decode UTF-8 in {}", path.display()))?;
    let (mut fm, body) = split_frontmatter(&raw)?;
    let old_fm = fm.clone();
    if field == CardLinkField::LeanFile {
        if add {
            let thread_dir = root.join("threads").join(thread);
            safe_join(&thread_dir, val)?;
            fm.lean_file = Some(val.to_string());
        } else if fm.lean_file.as_deref() == Some(val) || val == "*" {
            fm.lean_file = None;
        }
        card_edit::check_statement_lock(root, thread, claim, &old_fm, "", &fm, "")
            .map_err(card_edit::CardEditError::into_anyhow)?;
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
                let n = normalize_card_ref_for_field(thread, claim, field.as_str(), val)
                    .map_err(anyhow::Error::msg)?;
                if field == CardLinkField::Deps {
                    card_edit::validate_spool_deps_allowed(root, std::slice::from_ref(&n))
                        .map_err(card_edit::CardEditError::into_anyhow)?;
                }
                n
            } else {
                let (dep_t, dep_c) = crate::identifiers::parse_card_ref(thread, val);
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
            if add && !crate::identifiers::is_valid_lean_decl_name(val) {
                bail!("invalid Lean declaration name `{val}`");
            }
            (&mut fm.lean_decls, val.to_string())
        }
        CardLinkField::LeanFile => unreachable!("handled above"),
    };
    if add {
        if matches!(field, CardLinkField::Deps | CardLinkField::Targets) {
            let target_ref = crate::identifiers::parse_card_ref(thread, &norm_val);
            if !list
                .iter()
                .any(|x| crate::identifiers::parse_card_ref(thread, x) == target_ref)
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
        let target_ref = crate::identifiers::parse_card_ref(thread, val);
        list.retain(|x| crate::identifiers::parse_card_ref(thread, x) != target_ref);
    } else if field == CardLinkField::Sources {
        let target_ref = crate::library::parse_source_ref(val);
        list.retain(|x| crate::library::parse_source_ref(x) != target_ref);
    } else {
        list.retain(|x| x != val);
    }
    card_edit::check_statement_lock(root, thread, claim, &old_fm, "", &fm, "")
        .map_err(card_edit::CardEditError::into_anyhow)?;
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

#[derive(Debug, Clone, Default)]
pub struct ConventionEntryInput<'a> {
    pub symbol: &'a str,
    pub definition: &'a str,
    pub katex_macro: Option<(String, String)>,
    pub source_notation: Option<String>,
    pub tex: Option<String>,
    pub expanded_tex: Option<String>,
    pub typst: Option<String>,
    pub expanded_typst: Option<String>,
    pub origin: Option<String>,
}

fn build_validated_convention(key: &str, input: ConventionEntryInput<'_>) -> Result<Convention> {
    let clean_macro = match input.katex_macro {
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
    let clean_opt =
        |opt: Option<String>| opt.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let clean_tex = clean_opt(input.tex);
    let clean_expanded_tex = clean_opt(input.expanded_tex);
    let clean_typst = clean_opt(input.typst);
    let clean_expanded_typst = clean_opt(input.expanded_typst);
    let clean_origin = clean_opt(input.origin);
    let clean_source = clean_opt(input.source_notation);
    let sym = input.symbol.trim();
    let def = input.definition.trim();
    if def.is_empty() && clean_tex.is_none() && clean_typst.is_none() && clean_macro.is_none() {
        bail!(
            "convention `{key}` requires `--def` (and `--symbol`), or a macro expansion via `--tex`/`--typst`/`--macro`"
        );
    }
    if !def.is_empty()
        && sym.is_empty()
        && clean_tex.is_none()
        && clean_typst.is_none()
        && clean_macro.is_none()
    {
        bail!("convention `{key}` with `--def` also requires `--symbol`, `--tex`, or `--typst`");
    }
    if clean_tex.is_some() && clean_macro.is_none() && !key.bytes().all(|b| b.is_ascii_alphabetic())
    {
        bail!(
            "convention `{key}` sets `--tex`, but TeX control sequence names can only contain ASCII letters (A-Z, a-z); use an alphabetic key or pass `--macro '\\cmd'`"
        );
    }
    let cv = Convention {
        symbol: sym.to_string(),
        definition: def.to_string(),
        katex_macro: clean_macro,
        source_notation: clean_source,
        tex: clean_tex,
        expanded_tex: clean_expanded_tex,
        typst: clean_typst,
        expanded_typst: clean_expanded_typst,
        origin: clean_origin,
        ..Default::default()
    };
    crate::conventions::validate_expanded_fields(key, &cv).map_err(|e| anyhow!("{e}"))?;
    Ok(cv)
}

pub(crate) fn upsert_convention_file_entry(
    root: &Path,
    cpath: &Path,
    key: &str,
    input: ConventionEntryInput<'_>,
) -> Result<()> {
    let cv = build_validated_convention(key, input)?;
    let _conv_lock =
        crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Conventions)?;
    let mut cf: ConventionsFile = if cpath.is_file() {
        toml::from_str(&fs::read_to_string(cpath)?)
            .with_context(|| format!("parse {}", cpath.display()))?
    } else {
        ConventionsFile::default()
    };
    cf.symbols.insert(key.to_string(), cv);
    let body = toml::to_string_pretty(&cf)?;
    atomic_write_bytes(cpath, body.as_bytes())?;
    Ok(())
}

fn check_scope_macro_cycles<'a>(
    scope_label: &str,
    mut eff: BTreeMap<String, &'a Convention>,
    key: &str,
    candidate: &'a Convention,
) -> Result<()> {
    eff.insert(key.to_string(), candidate);
    let cycles = crate::conventions::detect_macro_cycles(&eff);
    if let Some(cyc) = cycles.first() {
        bail!(
            "circular macro expansion in {scope_label}: {}",
            cyc.join(" -> ")
        );
    }
    Ok(())
}

fn check_candidate_macro_cycles(
    ws: &Workspace,
    thread: Option<&str>,
    key: &str,
    candidate: &Convention,
) -> Result<()> {
    match thread {
        Some(t) => {
            let eff = ws
                .effective_conventions(t)
                .into_iter()
                .map(|(k, (cv, _, _))| (k, cv))
                .collect();
            check_scope_macro_cycles(&format!("thread `{t}`"), eff, key, candidate)?;
        }
        None => {
            let root_eff: BTreeMap<String, &Convention> = ws
                .conventions
                .symbols
                .iter()
                .map(|(k, cv)| (k.clone(), cv))
                .collect();
            check_scope_macro_cycles("shared conventions", root_eff, key, candidate)?;
            for (th, td) in &ws.threads {
                if td.conventions.symbols.contains_key(key) {
                    continue;
                }
                let eff = ws
                    .effective_conventions(th)
                    .into_iter()
                    .map(|(k, (cv, _, _))| (k, cv))
                    .collect();
                check_scope_macro_cycles(&format!("thread `{th}`"), eff, key, candidate)?;
            }
        }
    }
    Ok(())
}

fn conv_closure_contains_key(
    seed: &[String],
    base_eff: &BTreeMap<String, &Convention>,
    key: &str,
    cand: &Convention,
) -> bool {
    if seed.iter().any(|c| c == key) {
        return true;
    }
    if crate::conventions::resolve_expanded_transitive_keys(seed, base_eff, false)
        .iter()
        .any(|c| c == key)
    {
        return true;
    }
    let mut next_eff = base_eff.clone();
    next_eff.insert(key.to_string(), cand);
    crate::conventions::resolve_expanded_transitive_keys(seed, &next_eff, false)
        .iter()
        .any(|c| c == key)
}

fn collect_locked_cards_using_convention(
    ws: &Workspace,
    edit_thread: Option<&str>,
    key: &str,
    candidate: &Convention,
) -> Vec<String> {
    let root_map: BTreeMap<String, &Convention> = ws
        .conventions
        .symbols
        .iter()
        .map(|(k, cv)| (k.clone(), cv))
        .collect();
    let cand_for_thread = |th: &str| -> Option<&Convention> {
        match edit_thread {
            Some(et) if et == th => Some(candidate),
            None if !ws
                .threads
                .get(th)
                .is_some_and(|td| td.conventions.symbols.contains_key(key)) =>
            {
                Some(candidate)
            }
            _ => None,
        }
    };
    let ctx = ConvLockSearchCtx {
        ws,
        edit_thread,
        key,
        candidate,
        root_map: &root_map,
        cand_for_thread: &cand_for_thread,
    };
    let mut blocked = Vec::new();
    for (th_slug, td) in &ws.threads {
        for (cid, ev) in &td.evidence {
            if ev.locked_interface_hash.is_none() {
                continue;
            }
            let mut visited = BTreeSet::new();
            if card_interface_uses_convention(&ctx, th_slug, cid, &mut visited) {
                blocked.push(format!("{th_slug}/{cid}"));
            }
        }
    }
    blocked
}

struct ConvLockSearchCtx<'a, F> {
    ws: &'a Workspace,
    edit_thread: Option<&'a str>,
    key: &'a str,
    candidate: &'a Convention,
    root_map: &'a BTreeMap<String, &'a Convention>,
    cand_for_thread: &'a F,
}

fn card_excerpts_use_convention<'a, F>(ctx: &ConvLockSearchCtx<'a, F>, doc: &ClaimDoc) -> bool
where
    F: Fn(&str) -> Option<&'a Convention>,
{
    let skip_ae = doc.frontmatter.audited_excerpt.as_deref().and_then(|ae| {
        let (s, e) = crate::library::parse_source_ref(ae);
        e.map(|slug| (s, slug))
    });
    let mut ctx_seeds: Vec<(String, String)> = Vec::new();
    for raw_src in &doc.frontmatter.sources {
        let (sid, ex_opt) = crate::library::parse_source_ref(raw_src);
        let Some(ex_slug) = ex_opt else {
            continue;
        };
        let Some(ex_doc) = ctx
            .ws
            .library
            .excerpts
            .get(sid)
            .and_then(|m| m.get(ex_slug))
        else {
            continue;
        };
        if conv_closure_contains_key(
            &ex_doc.frontmatter.conventions,
            ctx.root_map,
            ctx.key,
            ctx.candidate,
        ) {
            return true;
        }
        for raw_ctx in &ex_doc.frontmatter.context {
            let (csid, cex) = crate::library::resolve_excerpt_context_ref(sid, raw_ctx);
            ctx_seeds.push((csid.to_string(), cex.to_string()));
        }
    }
    ctx.ws
        .library
        .walk_excerpt_bfs(ctx_seeds, skip_ae)
        .into_iter()
        .any(|v| {
            ctx.ws
                .library
                .excerpts
                .get(&v.source_id)
                .and_then(|m| m.get(&v.excerpt_slug))
                .is_some_and(|ex_doc| {
                    conv_closure_contains_key(
                        &ex_doc.frontmatter.conventions,
                        ctx.root_map,
                        ctx.key,
                        ctx.candidate,
                    )
                })
        })
}

fn card_interface_uses_convention<'a, F>(
    ctx: &ConvLockSearchCtx<'a, F>,
    th_slug: &str,
    cid: &str,
    visited: &mut BTreeSet<(String, String)>,
) -> bool
where
    F: Fn(&str) -> Option<&'a Convention>,
{
    if !visited.insert((th_slug.to_string(), cid.to_string())) {
        return false;
    }
    let Some(doc) = ctx.ws.card(th_slug, cid) else {
        return false;
    };
    let kind = doc.frontmatter.kind;
    if let Some(cand) = (ctx.cand_for_thread)(th_slug) {
        let eff_map: BTreeMap<String, &Convention> = ctx
            .ws
            .effective_conventions(th_slug)
            .into_iter()
            .map(|(k, (cv, _, _))| (k, cv))
            .collect();
        if conv_closure_contains_key(&doc.frontmatter.conventions, &eff_map, ctx.key, cand) {
            return true;
        }
    }
    if ctx.edit_thread.is_none()
        && matches!(kind, CardKind::Definition | CardKind::Example)
        && card_excerpts_use_convention(ctx, doc)
    {
        return true;
    }
    if kind == CardKind::DeadEnd {
        return false;
    }
    for d in &doc.frontmatter.deps {
        if crate::identifiers::parse_spool_ref(d).is_some() {
            continue;
        }
        let (dt, dc) = crate::identifiers::parse_card_ref(th_slug, d);
        let include_dep = matches!(kind, CardKind::Definition | CardKind::Example)
            || ctx
                .ws
                .card(dt, dc)
                .is_some_and(|dep_doc| dep_doc.frontmatter.kind == CardKind::Definition);
        if include_dep && card_interface_uses_convention(ctx, dt, dc, visited) {
            return true;
        }
    }
    false
}

/// Validate a convention upsert against macro cycles and statement-locked cards without writing.
pub(crate) fn validate_convention_upsert(
    root: &Path,
    thread: Option<&str>,
    key: &str,
    input: ConventionEntryInput<'_>,
) -> Result<Convention> {
    if !crate::fsutil::is_valid_convention_key(key) {
        bail!("invalid convention key `{key}`");
    }
    if let Some(t) = thread {
        if !is_valid_slug(t) {
            bail!("invalid thread slug `{t}`");
        }
        card_edit::check_thread_not_settled(root, t)
            .map_err(card_edit::CardEditError::into_anyhow)?;
        let tdir = root.join("threads").join(t);
        if !tdir.join("thread.toml").is_file() {
            bail!("unknown thread `{t}`");
        }
    }
    let candidate = build_validated_convention(key, input)?;
    let ws = Workspace::load(root)?;
    check_candidate_macro_cycles(&ws, thread, key, &candidate)?;
    let prev_eff = match thread {
        Some(t) => ws.resolve_convention(t, key).map(|(c, _)| c),
        None => ws.conventions.symbols.get(key),
    };
    let cmd_changed = prev_eff
        .and_then(|p| p.effective_tex_macro(key))
        .map(|(c, _)| c)
        != candidate.effective_tex_macro(key).map(|(c, _)| c);
    let may_affect_interface = match prev_eff {
        Some(prev) => !prev.hashed_fields_match(&candidate) || cmd_changed,
        None => candidate.effective_tex_macro(key).is_some(),
    };
    if may_affect_interface {
        let blocked = collect_locked_cards_using_convention(&ws, thread, key, &candidate);
        if !blocked.is_empty() {
            bail!(
                "cannot modify convention `{key}` while statement-locked card(s) depend on it ({}); unlock statement first",
                blocked.join(", ")
            );
        }
    }
    Ok(candidate)
}

/// Add or update a symbol entry in `threads/<thread>/conventions.toml` (or root when `thread` is `None`).
pub fn upsert_convention_entry(
    root: &Path,
    thread: Option<&str>,
    key: &str,
    input: ConventionEntryInput<'_>,
) -> Result<()> {
    let _conv_lock =
        crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Conventions)?;
    validate_convention_upsert(root, thread, key, input.clone())?;
    let path = match thread {
        Some(t) => root.join("threads").join(t).join("conventions.toml"),
        None => root.join("conventions.toml"),
    };
    upsert_convention_file_entry(root, &path, key, input)
}

/// Add or update a symbol entry in `threads/<thread>/conventions.toml`.
#[cfg(test)]
pub fn add_convention(
    root: &Path,
    thread: &str,
    key: &str,
    symbol: &str,
    definition: &str,
    katex_macro: Option<(String, String)>,
    source_notation: Option<String>,
) -> Result<()> {
    if !is_valid_slug(thread) || !crate::fsutil::is_valid_convention_key(key) {
        bail!("invalid thread slug `{thread}` or convention key `{key}`");
    }
    let tdir = root.join("threads").join(thread);
    if !tdir.join("thread.toml").is_file() {
        bail!("unknown thread `{thread}`");
    }
    upsert_convention_file_entry(
        root,
        &tdir.join("conventions.toml"),
        key,
        ConventionEntryInput {
            symbol,
            definition,
            katex_macro,
            source_notation,
            ..Default::default()
        },
    )
}

/// Add or update a workspace-wide shared symbol entry in `<root>/conventions.toml`.
#[cfg(test)]
pub fn add_shared_convention(
    root: &Path,
    key: &str,
    symbol: &str,
    definition: &str,
    katex_macro: Option<(String, String)>,
    source_notation: Option<String>,
) -> Result<()> {
    if !crate::fsutil::is_valid_convention_key(key) {
        bail!("invalid convention key `{key}`");
    }
    upsert_convention_file_entry(
        root,
        &root.join("conventions.toml"),
        key,
        ConventionEntryInput {
            symbol,
            definition,
            katex_macro,
            source_notation,
            ..Default::default()
        },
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
    let mut expanded_refs: Vec<String> = Vec::new();
    let check_scope_refs = |eff: BTreeMap<String, &Convention>, out: &mut Vec<String>| {
        for (other_k, other_cv) in &eff {
            if other_k == key || other_cv.normalized_expanded_tex().is_none() {
                continue;
            }
            if crate::conventions::resolve_expanded_transitive_keys(
                std::slice::from_ref(other_k),
                &eff,
                false,
            )
            .iter()
            .any(|k| k == key)
                && !out.contains(other_k)
            {
                out.push(other_k.clone());
            }
        }
    };
    if is_shared {
        let root_map: BTreeMap<String, &Convention> = ws
            .conventions
            .symbols
            .iter()
            .map(|(k, cv)| (k.clone(), cv))
            .collect();
        check_scope_refs(root_map, &mut expanded_refs);
        for (th, td) in &ws.threads {
            if td.conventions.symbols.contains_key(key) {
                continue;
            }
            let eff = ws
                .effective_conventions(th)
                .into_iter()
                .map(|(k, (cv, _, _))| (k, cv))
                .collect();
            check_scope_refs(eff, &mut expanded_refs);
        }
    } else if let Some(thread) = scope_thread {
        let eff = ws
            .effective_conventions(thread)
            .into_iter()
            .map(|(k, (cv, _, _))| (k, cv))
            .collect();
        check_scope_refs(eff, &mut expanded_refs);
    }
    if card_refs > 0 || excerpt_refs > 0 || !expanded_refs.is_empty() {
        let exp_suffix = if expanded_refs.is_empty() {
            String::new()
        } else {
            format!(
                " and referenced in `expanded_tex` of {}",
                expanded_refs.join(", ")
            )
        };
        bail!(
            "Cannot delete convention `{key}`: still referenced by {card_refs} card(s) and {excerpt_refs} excerpt(s){exp_suffix}"
        );
    }
    Ok(false)
}

fn remove_from_convention_file(root: &Path, cpath: &Path, key: &str) -> Result<()> {
    let _conv_lock =
        crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Conventions)?;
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

/// Remove a symbol entry from `threads/<thread>/conventions.toml`, blocking removal if the thread
/// is settled, if reverting an override would introduce a macro cycle or alter a statement-locked
/// card's effective interface, or if cards still reference it with no shared fallback.
pub fn remove_convention(root: &Path, thread: &str, key: &str) -> Result<RemoveConventionOutcome> {
    if !is_valid_slug(thread) || !crate::fsutil::is_valid_convention_key(key) {
        bail!("invalid thread slug `{thread}` or convention key `{key}`");
    }
    let _conv_lock =
        crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Conventions)?;
    card_edit::check_thread_not_settled(root, thread)
        .map_err(card_edit::CardEditError::into_anyhow)?;
    let tdir = root.join("threads").join(thread);
    if !tdir.join("thread.toml").is_file() {
        bail!("unknown thread `{thread}`");
    }
    let ws = Workspace::load(root)?;
    let reverted_override = check_convention_unused(&ws, Some(thread), key)?;
    if reverted_override
        && let Some(shared_cv) = ws.conventions.symbols.get(key)
        && let Some(prev_override) = ws
            .threads
            .get(thread)
            .and_then(|td| td.conventions.symbols.get(key))
    {
        check_candidate_macro_cycles(&ws, Some(thread), key, shared_cv)?;
        let cmd_changed = prev_override.effective_tex_macro(key).map(|(c, _)| c)
            != shared_cv.effective_tex_macro(key).map(|(c, _)| c);
        if !prev_override.hashed_fields_match(shared_cv) || cmd_changed {
            let blocked = collect_locked_cards_using_convention(&ws, Some(thread), key, shared_cv);
            if !blocked.is_empty() {
                bail!(
                    "cannot revert convention override `{key}` while statement-locked card(s) depend on it ({}); unlock statement first",
                    blocked.join(", ")
                );
            }
        }
    }
    remove_from_convention_file(root, &tdir.join("conventions.toml"), key)?;
    Ok(RemoveConventionOutcome { reverted_override })
}

/// Remove a symbol entry from `<root>/conventions.toml`, blocking removal while any non-overriding
/// card or library excerpt references it.
pub fn remove_shared_convention(root: &Path, key: &str) -> Result<RemoveConventionOutcome> {
    if !crate::fsutil::is_valid_convention_key(key) {
        bail!("invalid convention key `{key}`");
    }
    let _conv_lock =
        crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Conventions)?;
    let ws = Workspace::load(root)?;
    let reverted_override = check_convention_unused(&ws, None, key)?;
    remove_from_convention_file(root, &root.join("conventions.toml"), key)?;
    Ok(RemoveConventionOutcome { reverted_override })
}

/// Apply a statement lock/unlock transition to `ev` in memory without touching disk.
/// Returns `(changed, resulting_locked_statement_hash)`.
pub(crate) fn apply_card_statement_lock_to_evidence(
    ev: &mut EvidenceFile,
    doc: &ClaimDoc,
    unlock: bool,
    interface_hash: Option<String>,
    fresh_lean_signatures: BTreeMap<String, String>,
    resolve_git_sha: impl FnOnce() -> Option<String>,
) -> (bool, Option<String>) {
    let cur_sh =
        crate::model::compute_card_statement_hash(doc.frontmatter.kind, &doc.statement_section);
    if unlock {
        let old_sh = ev.locked_statement_hash.take();
        let old_ih = ev.locked_interface_hash.take();
        let had_lean = !ev.locked_lean_signatures.is_empty();
        ev.locked_lean_signatures.clear();
        if old_sh.is_none() && old_ih.is_none() && !had_lean {
            return (false, None);
        }
        let git_sha = resolve_git_sha();
        ev.append_statement_history(StatementHistoryEntry {
            from_statement_hash: old_sh,
            to_statement_hash: cur_sh,
            recorded_at: Utc::now(),
            action: StatementAction::Unlock,
            reason: None,
            fidelity: None,
            git_sha,
        });
        (true, None)
    } else {
        let had_any_lock = ev.locked_statement_hash.is_some()
            || ev.locked_interface_hash.is_some()
            || !ev.locked_lean_signatures.is_empty();
        let stmt_broken = ev
            .locked_statement_hash
            .as_deref()
            .is_some_and(|old| old != cur_sh.as_str());
        let iface_broken =
            ev.locked_interface_hash.is_some() && ev.locked_interface_hash != interface_hash;
        let lean_broken = crate::model::lean_sig_lock_status(doc, ev).0;

        // Unbroken existing lock: strictly additive backfill only (never evict or overwrite
        // existing pinned Lean signatures when a check is temporarily stale or failing).
        if ev.locked_statement_hash.is_some() && !stmt_broken && !iface_broken && !lean_broken {
            let pure_ih_backfill = ev.locked_interface_hash.is_none() && interface_hash.is_some();
            let mut merged_lean = ev.locked_lean_signatures.clone();
            for (cid, sig) in &fresh_lean_signatures {
                merged_lean
                    .entry(cid.clone())
                    .or_insert_with(|| sig.clone());
            }
            let pure_lean_backfill = merged_lean != ev.locked_lean_signatures;
            if !pure_ih_backfill && !pure_lean_backfill {
                return (false, Some(cur_sh));
            }
            if pure_ih_backfill {
                ev.locked_interface_hash = interface_hash;
            }
            if pure_lean_backfill {
                ev.locked_lean_signatures = merged_lean;
            }
            return (true, Some(cur_sh));
        }

        // Initial lock OR explicit human relock of a broken statement/interface/Lean lock:
        // replace the full lock tuple with the current state and record Lock / Relock history.
        let old_sh = ev.locked_statement_hash.replace(cur_sh.clone());
        ev.locked_interface_hash = interface_hash;
        ev.locked_lean_signatures = fresh_lean_signatures;
        let action = if had_any_lock {
            StatementAction::Relock
        } else {
            StatementAction::Lock
        };
        let git_sha = resolve_git_sha();
        ev.append_statement_history(StatementHistoryEntry {
            from_statement_hash: old_sh,
            to_statement_hash: cur_sh.clone(),
            recorded_at: Utc::now(),
            action,
            reason: None,
            fidelity: None,
            git_sha,
        });
        (true, Some(cur_sh))
    }
}

/// Lock or unlock a card's canonical statement hash (and optional semantic interface hash)
/// inside CLI-owned `.evidence/<thread>/<card>.json`.
/// Returns `Ok(Some(statement_hash))` when locked, or `Ok(None)` when unlocked.
pub fn lock_card_statement_with_interface(
    ws: &Workspace,
    thread: &str,
    card_id: &str,
    unlock: bool,
    interface_hash: Option<String>,
    fresh_lean_signatures: BTreeMap<String, String>,
    precomputed_git_sha: Option<Option<String>>,
) -> Result<Option<String>> {
    let td = ws
        .threads
        .get(thread)
        .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
    let doc = td
        .claims
        .get(card_id)
        .ok_or_else(|| anyhow!("unknown card `{thread}/{card_id}`"))?;
    let card_rel = format!("threads/{thread}/cards/{card_id}.md");
    let resolve_git_sha = || match &precomputed_git_sha {
        Some(opt) => opt.clone(),
        None => git_head_if_file_clean(&ws.root, &card_rel),
    };
    ws.update_evidence_strict_if_changed(thread, card_id, |ev| {
        Ok(apply_card_statement_lock_to_evidence(
            ev,
            doc,
            unlock,
            interface_hash.clone(),
            fresh_lean_signatures.clone(),
            resolve_git_sha,
        ))
    })
}

/// Strictly read and parse `.evidence/<thread>/<card_id>.json` if it exists on disk, failing
/// closed on symlinked directories/files, invalid slugs, oversized files (> 16 MiB), or JSON
/// parse errors (unlike `Workspace::load_evidence`).
pub fn read_evidence_strict(
    root: &Path,
    thread: &str,
    card_id: &str,
) -> Result<Option<EvidenceFile>> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    if !is_valid_slug(card_id) {
        bail!("invalid card slug `{card_id}`");
    }
    let ev_dir = crate::fsutil::verify_anchored_dir_chain(root, &format!(".evidence/{thread}"))?;
    let p = ev_dir.join(format!("{card_id}.json"));
    match fs::symlink_metadata(&p) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                bail!(
                    "refusing symlink or non-regular evidence file {}",
                    p.display()
                );
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("stat {}", p.display())),
    }
    let bytes =
        crate::fsutil::read_regular_file_bounded(&p, crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES)
            .with_context(|| format!("read {}", p.display()))?;
    let ev: EvidenceFile = serde_json::from_slice(&bytes).with_context(|| {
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
#[cfg(test)]
mod tests;
