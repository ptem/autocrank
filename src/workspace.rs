use crate::library::{LibraryData, load_library};
use crate::model::*;
use anyhow::{Context, Result, anyhow, bail};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Clone)]
pub struct ThreadData {
    pub slug: String,
    pub dir: PathBuf,
    pub config: ThreadConfig,
    pub conventions: ConventionsFile,
    pub sources: SourcesFile,
    pub routes: RoutesFile,
    pub claims: BTreeMap<String, ClaimDoc>,
    pub evidence: BTreeMap<String, EvidenceFile>,
    pub notes: Vec<NoteDoc>,
    pub parse_errors: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct Workspace {
    pub root: PathBuf,
    pub config: ProjectConfig,
    pub threads: BTreeMap<String, ThreadData>,
    pub library: LibraryData,
}

/// Strictly confine a relative path inside `base` (blocks `..`, root paths, and symlink escapes).
pub fn safe_join(base: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel);
    if rel_path.is_absolute() {
        bail!("absolute path is not allowed: {rel}");
    }
    for comp in rel_path.components() {
        match comp {
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                bail!("path escapes workspace root: {rel}");
            }
            _ => {}
        }
    }
    let joined = base.join(rel_path);
    // If target already exists, canonicalize and verify containment.
    if joined.exists() {
        let base_c = base
            .canonicalize()
            .with_context(|| format!("canonicalize base {}", base.display()))?;
        let joined_c = joined
            .canonicalize()
            .with_context(|| format!("canonicalize {}", joined.display()))?;
        if !joined_c.starts_with(&base_c) {
            bail!("symlink escapes workspace root: {rel}");
        }
        return Ok(joined_c);
    }
    // Otherwise check nearest existing ancestor.
    let base_c = base
        .canonicalize()
        .with_context(|| format!("canonicalize base {}", base.display()))?;
    let mut anc = joined.parent();
    while let Some(p) = anc {
        if p.exists() {
            let p_c = p.canonicalize()?;
            if !p_c.starts_with(&base_c) {
                bail!("path ancestor escapes workspace root: {rel}");
            }
            break;
        }
        anc = p.parent();
    }
    Ok(joined)
}

/// Split TOML frontmatter delimited by `+++` (canonical) or `---` from markdown body.
pub fn split_frontmatter(raw: &str) -> Result<(ClaimFrontmatter, String)> {
    let stripped_bom = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let norm = stripped_bom.replace("\r\n", "\n");
    let mut lines = norm.split_inclusive('\n');
    let first = lines
        .next()
        .ok_or_else(|| anyhow!("empty claim file (missing TOML frontmatter)"))?;
    let delim = match first.trim() {
        "+++" => "+++",
        "---" => "---",
        _ => bail!("missing TOML frontmatter (expected opening `+++` or `---`)"),
    };

    let mut fm_lines = Vec::new();
    let mut consumed = first.len();
    let mut closed = false;
    for line in lines {
        consumed += line.len();
        if line.trim() == delim {
            closed = true;
            break;
        }
        fm_lines.push(line);
    }
    if !closed {
        bail!("unterminated frontmatter block (missing closing `{delim}`)");
    }
    let fm_str = fm_lines.concat();
    let body = norm[consumed..].to_string();

    let fm: ClaimFrontmatter =
        toml::from_str(&fm_str).with_context(|| "invalid TOML frontmatter")?;
    Ok((fm, body))
}

/// Partition markdown body into `## Statement`, `## Proof`, and `## Notes` (case-insensitive heading match).
/// ONLY `## Notes` is excluded from the Merkle hash; any subsequent non-Notes `## ` heading
/// (such as `## Appendix` or `## Proof (continued)`) switches back into `Proof` so it is hashed.
pub fn split_body_sections(body: &str) -> (String, String, String) {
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

    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(h) = trimmed.strip_prefix("## ") {
            let low = h.trim().to_ascii_lowercase();
            if low.starts_with("statement") {
                cur = Sec::Statement;
                continue;
            } else if low.starts_with("proof") {
                cur = Sec::Proof;
                continue;
            } else if low.starts_with("notes") {
                cur = Sec::Notes;
                continue;
            } else if cur == Sec::Notes {
                // Any non-Notes heading after `## Notes` is treated as mathematical content.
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

pub fn parse_claim_file(raw: &str) -> Result<ClaimDoc> {
    let (frontmatter, body) = split_frontmatter(raw)?;
    let (statement_section, proof_section, _notes_section) = split_body_sections(&body);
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

/// Pick a unique slug inside `dir` (checking `<slug><suffix>`), appending `-2`, `-3`, ... on collision.
pub fn unique_slug_in(dir: &Path, base: &str, suffix: &str) -> String {
    let clean = if is_valid_slug(base) {
        base.to_string()
    } else {
        slugify(base)
    };
    if !dir.join(format!("{clean}{suffix}")).exists() {
        return clean;
    }
    for n in 2..1000 {
        let cand = format!("{clean}-{n}");
        if !dir.join(format!("{cand}{suffix}")).exists() {
            return cand;
        }
    }
    format!("{clean}-new")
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

        let mut threads = BTreeMap::new();
        let threads_dir = root.join("threads");
        if threads_dir.is_dir() {
            let mut entries: Vec<_> = fs::read_dir(&threads_dir)?
                .filter_map(|e| e.ok())
                .collect();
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
            threads,
            library,
        })
    }

    fn load_thread(root: &Path, slug: &str, dir: &Path) -> Result<ThreadData> {
        let mut parse_errors = Vec::new();
        let tc_path = dir.join("thread.toml");
        let config: ThreadConfig = toml::from_str(
            &fs::read_to_string(&tc_path)
                .with_context(|| format!("read {}", tc_path.display()))?,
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
        let claims_dir = dir.join("claims");
        if claims_dir.is_dir() {
            let mut entries: Vec<_> = fs::read_dir(&claims_dir)?
                .filter_map(|e| e.ok())
                .collect();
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
                let rel = format!("threads/{slug}/claims/{id}.md");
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
                match fs::read_to_string(&p)
                    .map_err(anyhow::Error::from)
                    .and_then(|raw| Ok(serde_json::from_str::<EvidenceFile>(&raw)?))
                {
                    Ok(ev) => {
                        evidence.insert(id, ev);
                    }
                    Err(e) => {
                        parse_errors.push(format!(".evidence/{slug}/{id}.json: {e}"));
                    }
                }
            }
        }

        // Load thread scratch / reading notes (explicitly outside the epistemic state machine)
        let mut notes = Vec::new();
        let notes_dir = dir.join("notes");
        if notes_dir.is_dir() {
            let mut entries: Vec<_> = fs::read_dir(&notes_dir)?
                .filter_map(|e| e.ok())
                .collect();
            entries.sort_by_key(|e| e.file_name());
            for entry in entries {
                let p = entry.path();
                if !p.is_file() {
                    continue;
                }
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
                if ext != "md" && ext != "tex" {
                    continue;
                }
                let fname = p.file_name().unwrap().to_string_lossy().to_string();
                let raw_text = fs::read_to_string(&p).unwrap_or_default();
                notes.push(NoteDoc {
                    slug: fname,
                    raw_text,
                    is_tex: ext == "tex",
                });
            }
        }

        Ok(ThreadData {
            slug: slug.to_string(),
            dir: dir.to_path_buf(),
            config,
            conventions,
            sources,
            routes,
            claims,
            evidence,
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

    pub fn save_evidence(&self, thread: &str, claim: &str, ev: &EvidenceFile) -> Result<()> {
        let p = self.evidence_path(thread, claim);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = p.with_extension("json.tmp");
        let data = serde_json::to_string_pretty(ev)?;
        fs::write(&tmp, data + "\n")?;
        fs::rename(&tmp, &p)?;
        Ok(())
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
}

/// Initialize a clean `autocrank` math research repository with a starter thread.
pub fn init_workspace(root: &Path, name: &str, thread_slug: &str, mode: VerificationMode) -> Result<()> {
    if !is_valid_slug(thread_slug) {
        bail!("invalid thread slug `{thread_slug}` (use lowercase letters, digits, `-`, `_`)");
    }
    fs::create_dir_all(root)?;
    let proj_path = root.join("project.toml");
    if proj_path.exists() {
        bail!("workspace already initialized at {}", proj_path.display());
    }

    let proj = ProjectConfig {
        name: name.to_string(),
        description: format!("autocrank mathematics research workspace for {name}"),
        ..ProjectConfig::default()
    };
    fs::write(&proj_path, toml::to_string_pretty(&proj)?)?;
    fs::create_dir_all(root.join(".evidence"))?;

    let gitignore = root.join(".gitignore");
    if !gitignore.exists() {
        fs::write(
            &gitignore,
            ".autocrank-worktrees/\nlibrary/blobs/\nlibrary/cache/\n*.aux\n*.log\n*.out\n*.fls\n*.fdb_latexmk\n__pycache__/\n.lake/\n",
        )?;
    }
    fs::create_dir_all(root.join("library").join("excerpts"))?;

    // Generate repo-native AGENTS.md (plus CLAUDE.md pointer) so agents living in the repo
    // know the exact autocrank protocol without manual prompt copying.
    let agents_md = root.join("AGENTS.md");
    if !agents_md.exists() {
        fs::write(&agents_md, default_agents_md(name))?;
    }
    let claude_md = root.join("CLAUDE.md");
    if !claude_md.exists() {
        fs::write(
            &claude_md,
            "Read and follow `AGENTS.md` for all workspace conventions and `autocrank` commands.\n",
        )?;
    }

    create_thread(
        root,
        thread_slug,
        &format!("{thread_slug} research thread"),
        "State the main research question for this thread here.",
        mode,
    )?;
    Ok(())
}

pub fn default_agents_md(project_name: &str) -> String {
    format!(
        "# {project_name} — Agent Instructions (`autocrank`)\n\n\
         This repository is managed by `autocrank`. All epistemic claim states are derived from\n\
         SHA-256 Merkle hashes and CLI-owned receipts in `.evidence/`.\n\n\
         ## Hard rules\n\n\
         1. **Never edit `.evidence/` directly.** Only `autocrank run-check`, `autocrank referee record`,\n\
            and `autocrank verify` write receipts.\n\
         2. **Start every session by checking live state:** run `autocrank status` and `autocrank check`.\n\
         3. **Follow thread conventions:** read `threads/<thread>/conventions.toml` and `sources.toml`\n\
            before writing math. Never silently change a sign or normalization.\n\
         4. **Keep working remarks in `## Notes`:** `## Statement`, `## Proof`, and optional `proof_file`\n\
            are Merkle-hashed; `## Notes` is excluded so commentary edits do not invalidate verdicts.\n\
         5. **Honest source provenance & excerpts:** discover verbatim arXiv theorems with\n\
            `autocrank source find-theorem \"<statement>\"` (free, no API key), then register load-bearing\n\
            papers in `library/` via `autocrank source add <arxiv-id|pdf>` (fetches lossless `.tex` for\n\
            arXiv papers; tags scans `scanned_pdf`). Search locally with `autocrank source search <query>`.\n\
            For load-bearing theorems, transcribe exact statements into `library/excerpts/<source>/<thm>.md`\n\
            via `autocrank source add-excerpt` and cite them as `sources = [\"<source>#<thm>\"]`.\n\
         6. **Separate check scopes:** tag scripts in claim frontmatter as `falsification` (attacks the\n\
            claim), `sanity` (auxiliary non-proving check), or `formal_proof` (Lean 4 target; set\n\
            `fresh_checker = true` with `module` to also replay via `leanchecker --fresh`).\n\
         7. **Log dead ends and parked routes:** whenever an approach fails or stalls, record the concrete\n\
            obstruction or counterexample in `threads/<thread>/routes.toml` via `autocrank route add` or\n\
            `autocrank route set` so later sessions do not re-walk refuted paths.\n\
         8. **Whole-manuscript seam check:** before sharing or submitting a compiled `.tex`/`.typ` writeup,\n\
            run `autocrank manuscript precheck <thread> notes/<paper>.tex` and\n\
            `autocrank manuscript verify <thread> notes/<paper>.tex` to audit the standalone paper with\n\
            zero claim-card side context.\n\n\
         ## Role workflows\n\n\
         - **Scout (`scout <thread>`):** Check `threads/<thread>/routes.toml` first so you do not repeat\n\
           logged dead ends. Map 3 to 5 candidate approaches in `notes/scratch.md` (and register key ones\n\
           with `autocrank route add`) with dependencies and cheapest falsification tests. Do not write proofs yet.\n\
         - **Falsify (`falsify <thread>/<claim>`):** Try to break the claim on small, boundary, or\n\
           degenerate cases. Write a runnable script under `threads/<thread>/checks/`, register it with\n\
           `kind = \"falsification\"`, and run `autocrank run-check <thread> <claim>`.\n\
         - **Develop (`develop <thread>/<claim>`):** Develop the proof in `## Proof` (or `proof_file` `.tex`\n\
           for multi-page LaTeX proofs, or `formal/*.lean` for `hybrid`/`formal` threads), then run\n\
           `autocrank check` and `autocrank run-check <thread> <claim>`. If a prior referee flagged a\n\
           genuine issue, fix it; if the referee misunderstood a valid step, add an explicit clarifying\n\
           justification rather than blindly rewriting.\n\
         - **Referee (`referee <thread>/<claim>`):** Act adversarially as a bug-report-only reviewer (do\n\
           not rewrite the proof). Check every step, audit unused hypotheses from `## Statement`, expand\n\
           local definitions of cited sources/excerpts against `conventions.toml`, and verify Lean types.\n\
           Record your verdict via:\n\
           `autocrank referee record <thread> <claim> --verdict PASS|GAP|FAIL --reviewer <model> --notes \"...\"`\n"
    )
}

pub fn create_thread(
    root: &Path,
    slug: &str,
    title: &str,
    question: &str,
    mode: VerificationMode,
) -> Result<()> {
    if !is_valid_slug(slug) {
        bail!("invalid thread slug `{slug}`");
    }
    let tdir = root.join("threads").join(slug);
    if tdir.exists() {
        bail!("thread `{slug}` already exists");
    }
    fs::create_dir_all(tdir.join("claims"))?;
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
        tdir.join("routes.toml"),
        "# Thread route board & dead-end log (outside the claim Merkle hash).\n\
         # status: active | parked | dead_end | succeeded\n\
         # Entries here are auto-injected into scout/falsify/develop prompts so failed paths are not re-walked.\n\n\
         [routes]\n",
    )?;

    fs::write(
        tdir.join("notes").join("scratch.md"),
        format!(
            "# Scratch & ideas ({slug})\n\n\
             Free-form mathematical notes, hunches, and literature summaries.\n\
             This file sits outside the epistemic state machine; promote solid ideas to `claims/`.\n"
        ),
    )?;
    Ok(())
}

pub fn create_claim(root: &Path, thread: &str, slug: &str, title: &str) -> Result<PathBuf> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    if !is_valid_slug(slug) {
        bail!("invalid claim slug `{slug}`");
    }
    let path = root
        .join("threads")
        .join(thread)
        .join("claims")
        .join(format!("{slug}.md"));
    if path.exists() {
        bail!("claim `{thread}/{slug}` already exists");
    }
    let content = format!(
        "+++\n\
         title = {:?}\n\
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
         Edits under `## Notes` do not invalidate the Merkle hash.\n",
        title
    );
    fs::write(&path, content)?;
    Ok(path)
}

/// Create a claim from just a title, auto-deriving a unique slug. Returns `(slug, path)`.
pub fn create_claim_from_title(
    root: &Path,
    thread: &str,
    title: &str,
    explicit_slug: Option<&str>,
) -> Result<(String, PathBuf)> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    let claims_dir = root.join("threads").join(thread).join("claims");
    fs::create_dir_all(&claims_dir)?;
    let slug = match explicit_slug {
        Some(s) if !s.trim().is_empty() => s.trim().to_string(),
        _ => unique_slug_in(&claims_dir, &slugify(title), ".md"),
    };
    let path = create_claim(root, thread, &slug, title)?;
    Ok((slug, path))
}

/// Create a new markdown or LaTeX note in `threads/<thread>/notes/` from a name.
pub fn create_note(root: &Path, thread: &str, name: &str) -> Result<(String, PathBuf)> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    let notes_dir = root.join("threads").join(thread).join("notes");
    fs::create_dir_all(&notes_dir)?;
    let trimmed = name.trim();
    let (base, ext) = if let Some(b) = trimmed.strip_suffix(".tex") {
        (b, ".tex")
    } else if let Some(b) = trimmed.strip_suffix(".md") {
        (b, ".md")
    } else {
        (trimmed, ".md")
    };
    let slug = unique_slug_in(&notes_dir, &slugify(base), ext);
    let fname = format!("{slug}{ext}");
    let path = notes_dir.join(&fname);
    let content = if ext == ".tex" {
        format!(
            "\\documentclass[11pt]{{article}}\n\
             \\usepackage{{amsmath,amssymb,amsthm}}\n\
             \\title{{{trimmed}}}\n\
             \\begin{{document}}\n\
             \\maketitle\n\n\
             \\end{{document}}\n"
        )
    } else {
        format!("# {trimmed}\n\n")
    };
    fs::write(&path, content)?;
    Ok((fname, path))
}

/// Safely add or remove an entry in a claim's frontmatter array (`deps`, `sources`, or `conventions`)
/// while preserving the claim markdown body verbatim.
pub fn update_claim_link(
    root: &Path,
    thread: &str,
    claim: &str,
    field: &str,
    value: &str,
    add: bool,
) -> Result<()> {
    if !is_valid_slug(thread) || !is_valid_slug(claim) {
        bail!("invalid thread or claim slug");
    }
    let val = value.trim();
    if val.is_empty() {
        bail!("link value cannot be empty");
    }
    let path = root
        .join("threads")
        .join(thread)
        .join("claims")
        .join(format!("{claim}.md"));
    let raw = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let (mut fm, body) = split_frontmatter(&raw)?;
    let list = match field {
        "deps" => {
            if add && val == claim {
                bail!("claim cannot depend on itself");
            }
            &mut fm.deps
        }
        "sources" => &mut fm.sources,
        "conventions" => &mut fm.conventions,
        _ => bail!("unsupported link field `{field}`"),
    };
    if add {
        if !list.iter().any(|x| x == val) {
            list.push(val.to_string());
        }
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
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = path.with_extension("toml.tmp");
    let body = format!(
        "# Thread route board & dead-end log (outside the claim Merkle hash).\n\
         # status: active | parked | dead_end | succeeded\n\n{}",
        toml::to_string_pretty(rf)?
    );
    fs::write(&tmp, body)?;
    fs::rename(&tmp, path)?;
    Ok(())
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
        assert_eq!(slugify("Upper bound on spectral gap!"), "upper-bound-on-spectral-gap");
        assert_eq!(slugify("  $K_3(D)$ = 24?  "), "k-3-d-24");
        let dir = tempfile::tempdir().unwrap();
        init_workspace(dir.path(), "demo", "main", VerificationMode::Hybrid).unwrap();
        assert!(dir.path().join("AGENTS.md").is_file());
        assert!(dir.path().join("CLAUDE.md").is_file());
        let (s1, _) = create_claim_from_title(dir.path(), "main", "Spectral Gap", None).unwrap();
        let (s2, _) = create_claim_from_title(dir.path(), "main", "Spectral Gap", None).unwrap();
        assert_eq!(s1, "spectral-gap");
        assert_eq!(s2, "spectral-gap-2");
    }
}
