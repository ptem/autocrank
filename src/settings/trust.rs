use crate::fsutil::{atomic_write_private_bytes, repo_config_dir_from_identity};
use crate::git::repo_identity_string;
use crate::model::CheckKind;
use crate::workspace::Workspace;
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

fn default_trust_version() -> u32 {
    1
}

/// Out-of-repo machine-local trust store (`~/.config/autocrank/repos/<repo_key>/trust.toml`).
/// Stores exact user-approved `argv` arrays for non-allowlisted `[runners]` and `pdf_compiler`
/// commands declared in committed `project.toml` or `threads/<t>/thread.toml`, plus SHA-256-pinned
/// approvals for executable `lakefile.lean` build scripts.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustFile {
    #[serde(default = "default_trust_version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub runners: BTreeMap<String, Vec<Vec<String>>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pdf_compilers: Vec<Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub lakefiles: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandTrustClass {
    SafeAllowlisted,
    RequiresTrust,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandTrustEntry {
    pub scope: String,
    pub kind: &'static str,
    pub key: String,
    pub argv: Vec<String>,
    pub status: CommandTrustStatus,
    pub sandbox_wrapper: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandTrustStatus {
    SafeDefault,
    Trusted,
    Untrusted,
}

impl CommandTrustStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::SafeDefault => "safe",
            Self::Trusted => "trusted",
            Self::Untrusted => "untrusted",
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct WorkspaceTrustReport {
    pub trust_path: Option<PathBuf>,
    pub entries: Vec<CommandTrustEntry>,
}

impl WorkspaceTrustReport {
    pub fn untrusted_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|e| e.status == CommandTrustStatus::Untrusted)
            .count()
    }
}

#[derive(Debug, Clone)]
pub struct WorkspaceTrustApproval {
    pub trust_path: PathBuf,
    pub approved: Vec<CommandTrustEntry>,
}

/// Machine-local config directory for `ws_root`: `~/.config/autocrank/repos/<repo_key>/`.
/// Keyed by canonical Git `common_dir` plus monorepo subdir so linked Cook/Swarm worktrees
/// inherit the main checkout's local settings, drivers, and command trust approvals.
pub fn repo_config_dir(ws_root: &Path) -> Option<PathBuf> {
    let identity = repo_identity_string(ws_root);
    repo_config_dir_from_identity(&identity)
}

pub fn trust_file_path(ws_root: &Path) -> Option<PathBuf> {
    repo_config_dir(ws_root).map(|d| d.join("trust.toml"))
}

fn is_bare_executable_name(token: &str) -> bool {
    let t = token.trim();
    !t.is_empty()
        && !t.contains('/')
        && !t.contains('\\')
        && !t.bytes().any(|b| b <= 0x20 || b == 0x7f)
}

/// Classify a `[runners]` command from committed `project.toml`/`thread.toml`.
/// When `formal_lean` is true (or `key == "lean"`), only bare `lean` or `lake env lean` is
/// allowlisted so a committed runner cannot spoof Lean verification output via a shell script.
pub fn classify_runner_command(key: &str, argv: &[String], formal_lean: bool) -> CommandTrustClass {
    let Some(first) = argv.first() else {
        return CommandTrustClass::RequiresTrust;
    };
    if !is_bare_executable_name(first) {
        return CommandTrustClass::RequiresTrust;
    }
    let parts: Vec<&str> = argv.iter().map(String::as_str).collect();
    if formal_lean || key.eq_ignore_ascii_case("lean") {
        return match parts.as_slice() {
            ["lean"] | ["lake", "env", "lean"] => CommandTrustClass::SafeAllowlisted,
            _ => CommandTrustClass::RequiresTrust,
        };
    }
    match parts.as_slice() {
        ["python3"]
        | ["python"]
        | ["sage"]
        | ["gp"]
        | ["gp", "-q"]
        | ["bash"]
        | ["sh"]
        | ["lean"]
        | ["lake", "env", "lean"] => CommandTrustClass::SafeAllowlisted,
        _ => CommandTrustClass::RequiresTrust,
    }
}

/// Classify a `pdf_compiler` command from committed `project.toml`/`thread.toml`.
/// Validates `argv[0]` strictly as a bare executable name and permits only safe non-shell-escape
/// flags without explicit machine-local trust approval.
pub fn classify_pdf_compiler(argv: &[String], is_typst: bool) -> CommandTrustClass {
    let Some((first, rest)) = argv.split_first() else {
        return CommandTrustClass::RequiresTrust;
    };
    if !is_bare_executable_name(first) {
        return CommandTrustClass::RequiresTrust;
    }
    if is_typst {
        return match argv
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .as_slice()
        {
            ["typst"] | ["typst", "compile"] => CommandTrustClass::SafeAllowlisted,
            _ => CommandTrustClass::RequiresTrust,
        };
    }
    if !matches!(first.as_str(), "pdflatex" | "xelatex" | "lualatex") {
        return CommandTrustClass::RequiresTrust;
    }
    let all_safe_flags = rest.iter().all(|arg| {
        matches!(
            arg.as_str(),
            "-no-shell-escape"
                | "-halt-on-error"
                | "-file-line-error"
                | "-interaction=nonstopmode"
                | "-interaction=batchmode"
                | "-interaction=scrollmode"
                | "-interaction=errorstopmode"
                | "-synctex=1"
                | "-synctex=0"
                | "-synctex=-1"
        )
    });
    if all_safe_flags {
        CommandTrustClass::SafeAllowlisted
    } else {
        CommandTrustClass::RequiresTrust
    }
}

pub fn load_trust_file(ws_root: &Path) -> TrustFile {
    let Some(path) = trust_file_path(ws_root) else {
        return TrustFile::default();
    };
    if !path.is_file() {
        return TrustFile::default();
    }
    // Fail closed on unreadable or malformed trust.toml so corrupt files never grant approval.
    load_trust_file_strict(&path).unwrap_or_else(|_| TrustFile::default())
}

fn load_trust_file_strict(path: &Path) -> Result<TrustFile> {
    if !path.exists() {
        return Ok(TrustFile {
            version: 1,
            ..TrustFile::default()
        });
    }
    let raw = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    toml::from_str(&raw).with_context(|| {
        format!(
            "parse {} (refusing to overwrite malformed trust file)",
            path.display()
        )
    })
}

fn save_trust_file(path: &Path, trust: &TrustFile) -> Result<()> {
    if trust.runners.is_empty() && trust.pdf_compilers.is_empty() && trust.lakefiles.is_empty() {
        if path.is_file() {
            fs::remove_file(path).with_context(|| format!("remove {}", path.display()))?;
        }
        return Ok(());
    }
    let body = toml::to_string_pretty(trust).context("serialize trust.toml")?;
    atomic_write_private_bytes(path, body.as_bytes())
        .with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

fn hash_confined_lakefile(ws_root_canon: &Path, path: &Path) -> Result<(String, String)> {
    let md = fs::symlink_metadata(path).with_context(|| format!("stat {}", path.display()))?;
    if md.file_type().is_symlink() || !md.is_file() {
        bail!(
            "refusing symlink or non-regular lakefile {}",
            path.display()
        );
    }
    let bytes = crate::fsutil::read_regular_file_bounded(
        path,
        crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
    )
    .with_context(|| format!("read {}", path.display()))?;
    let sha = crate::fsutil::sha256_bytes(&bytes);
    let rel = path
        .canonicalize()
        .with_context(|| format!("canonicalize {}", path.display()))?
        .strip_prefix(ws_root_canon)
        .map_err(|_| anyhow::anyhow!("lakefile escapes workspace: {}", path.display()))?
        .to_string_lossy()
        .replace('\\', "/");
    Ok((rel, sha))
}

fn collect_pkg_trust_lakefiles(
    ws_root_canon: &Path,
    pkg: &crate::lean::DiscoveredLakePackage,
    out: &mut BTreeMap<String, String>,
) -> Result<()> {
    let lf_lean = pkg.dir.join("lakefile.lean");
    match fs::symlink_metadata(&lf_lean) {
        Ok(_) => {
            let (rel, sha) = hash_confined_lakefile(ws_root_canon, &lf_lean)?;
            out.insert(rel, sha);
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("stat {}", lf_lean.display())),
    }

    let lf_toml = pkg.dir.join("lakefile.toml");
    match fs::symlink_metadata(&lf_toml) {
        Ok(md) => {
            if md.file_type().is_symlink() || !md.is_file() {
                bail!(
                    "refusing symlink or non-regular lakefile {}",
                    lf_toml.display()
                );
            }
            let bytes = crate::fsutil::read_regular_file_bounded(
                &lf_toml,
                crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
            )
            .with_context(|| format!("read {}", lf_toml.display()))?;
            let raw = String::from_utf8(bytes.clone())
                .with_context(|| format!("decode UTF-8 in {}", lf_toml.display()))?;
            let parsed: toml::Value =
                toml::from_str(&raw).with_context(|| format!("parse {}", lf_toml.display()))?;
            if crate::lean::lakefile_toml_requires_trust(&parsed).is_some() {
                let sha = crate::fsutil::sha256_bytes(&bytes);
                let rel = lf_toml
                    .canonicalize()
                    .with_context(|| format!("canonicalize {}", lf_toml.display()))?
                    .strip_prefix(ws_root_canon)
                    .map_err(|_| {
                        anyhow::anyhow!("lakefile escapes workspace: {}", lf_toml.display())
                    })?
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, sha);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e).with_context(|| format!("stat {}", lf_toml.display())),
    }

    for cfg_name in &pkg.manifest_config_files {
        let cfg_path = crate::lean::resolve_manifest_config_file_path(&pkg.dir, cfg_name)?;
        if cfg_path == lf_toml.canonicalize().unwrap_or_else(|_| lf_toml.clone()) {
            continue;
        }
        let (rel, sha) = hash_confined_lakefile(ws_root_canon, &cfg_path)?;
        out.insert(rel, sha);
    }
    Ok(())
}

fn discover_lakefiles_under_roots(
    ws_root_canon: &Path,
    seed_dirs: &[PathBuf],
) -> Result<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    let mut visited_dirs = BTreeSet::new();
    for seed in seed_dirs {
        let Ok(seed_canon) = seed.canonicalize() else {
            continue;
        };
        if !seed_canon.is_dir() || !seed_canon.starts_with(ws_root_canon) {
            continue;
        }
        for pkg in crate::lean::collect_lake_packages_strict(ws_root_canon, &seed_canon)? {
            if !visited_dirs.insert(pkg.dir.clone()) && pkg.manifest_config_files.is_empty() {
                continue;
            }
            collect_pkg_trust_lakefiles(ws_root_canon, &pkg, &mut out)?;
        }
    }
    Ok(out)
}

fn discover_workspace_lakefiles(ws: &Workspace) -> BTreeMap<String, String> {
    let ws_root_canon = ws.root.canonicalize().unwrap_or_else(|_| ws.root.clone());
    let mut seeds = vec![ws_root_canon.clone(), ws_root_canon.join("formal")];
    for td in ws.threads.values() {
        seeds.push(td.dir.clone());
        seeds.push(td.dir.join("formal"));
        for card in td.claims.values() {
            for check in &card.frontmatter.checks {
                if check.kind == CheckKind::FormalProof
                    && let Ok(check_abs) = crate::fsutil::safe_join(&td.dir, &check.path)
                {
                    let wd = crate::lean::resolve_lean_workdir(&ws.root, &td.dir, &check_abs);
                    seeds.push(wd);
                }
            }
        }
    }
    let mut out = BTreeMap::new();
    for seed in &seeds {
        if let Ok(found) =
            discover_lakefiles_under_roots(&ws_root_canon, std::slice::from_ref(seed))
        {
            out.extend(found);
        }
    }
    out
}

/// Require explicit machine-local SHA-256 trust approval for any executable `lakefile.lean`
/// governing `workdir_canon` (or its transitive local `require` packages inside `ws_root_canon`).
pub fn verify_or_require_lakefile_trust(
    ws_root: &Path,
    ws_root_canon: &Path,
    workdir_canon: &Path,
) -> Result<()> {
    let lakefiles = discover_lakefiles_under_roots(ws_root_canon, &[workdir_canon.to_path_buf()])?;
    if lakefiles.is_empty() {
        return Ok(());
    }
    let trust = load_trust_file(ws_root);
    for (rel, sha) in &lakefiles {
        if trust.lakefiles.get(rel).map(String::as_str) != Some(sha.as_str()) {
            let short = &sha[..12.min(sha.len())];
            bail!(
                "refusing to execute untrusted executable Lean build config `{rel}` (sha256:{short}); inspect with `autocrank trust show` and approve with `autocrank trust approve`"
            );
        }
    }
    Ok(())
}

fn is_runner_trusted(trust: &TrustFile, key: &str, argv: &[String]) -> bool {
    trust
        .runners
        .get(key)
        .is_some_and(|list| list.iter().any(|entry| entry.as_slice() == argv))
}

fn is_pdf_compiler_trusted(trust: &TrustFile, argv: &[String]) -> bool {
    trust
        .pdf_compilers
        .iter()
        .any(|entry| entry.as_slice() == argv)
}

pub fn verify_or_require_runner_trust(
    ws_root: &Path,
    key: &str,
    argv: &[String],
    formal_lean: bool,
) -> Result<()> {
    if classify_runner_command(key, argv, formal_lean) == CommandTrustClass::SafeAllowlisted {
        return Ok(());
    }
    let trust = load_trust_file(ws_root);
    if is_runner_trusted(&trust, key, argv) {
        return Ok(());
    }
    bail!(
        "refusing to execute untrusted custom runner `{key}` (`{}`) from project.toml/thread.toml; inspect with `autocrank trust show` and approve with `autocrank trust approve` (or save it in Settings)",
        argv.join(" ")
    );
}

pub fn verify_or_require_pdf_compiler_trust(
    ws_root: &Path,
    argv: &[String],
    is_typst: bool,
) -> Result<()> {
    if classify_pdf_compiler(argv, is_typst) == CommandTrustClass::SafeAllowlisted {
        return Ok(());
    }
    let trust = load_trust_file(ws_root);
    if is_pdf_compiler_trusted(&trust, argv) {
        return Ok(());
    }
    bail!(
        "refusing to execute untrusted custom pdf_compiler (`{}`) from project.toml/thread.toml; inspect with `autocrank trust show` and approve with `autocrank trust approve`",
        argv.join(" ")
    );
}

pub fn record_trusted_runner(ws_root: &Path, key: &str, argv: &[String]) -> Result<PathBuf> {
    let path = trust_file_path(ws_root)
        .context("could not determine ~/.config/autocrank/repos trust path")?;
    let mut trust = load_trust_file_strict(&path)?;
    let list = trust.runners.entry(key.to_string()).or_default();
    if !list.iter().any(|e| e.as_slice() == argv) {
        list.push(argv.to_vec());
        list.sort();
    }
    save_trust_file(&path, &trust)?;
    Ok(path)
}

pub fn record_trusted_pdf_compiler(ws_root: &Path, argv: &[String]) -> Result<PathBuf> {
    let path = trust_file_path(ws_root)
        .context("could not determine ~/.config/autocrank/repos trust path")?;
    let mut trust = load_trust_file_strict(&path)?;
    if !trust.pdf_compilers.iter().any(|e| e.as_slice() == argv) {
        trust.pdf_compilers.push(argv.to_vec());
        trust.pdf_compilers.sort();
    }
    save_trust_file(&path, &trust)?;
    Ok(path)
}

pub fn formal_lean_runner_keys(ws: &Workspace) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for td in ws.threads.values() {
        for card in td.claims.values() {
            for check in &card.frontmatter.checks {
                if check.kind == CheckKind::FormalProof {
                    keys.insert(check.runner.as_deref().unwrap_or("lean").to_string());
                }
            }
        }
    }
    keys
}

pub fn is_formal_lean_runner_key(ws: &Workspace, key: &str) -> bool {
    key.eq_ignore_ascii_case("lean") || formal_lean_runner_keys(ws).contains(key)
}

fn classify_scope_trust(
    scope: &str,
    runners: &BTreeMap<String, Vec<String>>,
    pdf_compiler: Option<&Vec<String>>,
    formal_keys: &BTreeSet<String>,
    trust: &TrustFile,
    entries: &mut Vec<CommandTrustEntry>,
) {
    for (key, argv) in runners {
        let is_formal = formal_keys.contains(key);
        let status = if classify_runner_command(key, argv, is_formal)
            == CommandTrustClass::SafeAllowlisted
        {
            CommandTrustStatus::SafeDefault
        } else if is_runner_trusted(trust, key, argv) {
            CommandTrustStatus::Trusted
        } else {
            CommandTrustStatus::Untrusted
        };
        let sandbox_wrapper = argv
            .split_first()
            .and_then(|(bin, rest)| crate::sandbox::detect_env_wrapper(bin, rest));
        entries.push(CommandTrustEntry {
            scope: scope.to_string(),
            kind: "runner",
            key: key.clone(),
            argv: argv.clone(),
            status,
            sandbox_wrapper,
        });
    }
    if let Some(argv) = pdf_compiler {
        let is_typst = argv
            .first()
            .and_then(|b| Path::new(b).file_name())
            .and_then(|n| n.to_str())
            .is_some_and(|n| {
                n.eq_ignore_ascii_case("typst") || n.eq_ignore_ascii_case("typst.exe")
            });
        let status = if classify_pdf_compiler(argv, is_typst) == CommandTrustClass::SafeAllowlisted
        {
            CommandTrustStatus::SafeDefault
        } else if is_pdf_compiler_trusted(trust, argv) {
            CommandTrustStatus::Trusted
        } else {
            CommandTrustStatus::Untrusted
        };
        let sandbox_wrapper = argv
            .split_first()
            .and_then(|(bin, rest)| crate::sandbox::detect_env_wrapper(bin, rest));
        entries.push(CommandTrustEntry {
            scope: scope.to_string(),
            kind: "pdf_compiler",
            key: "pdf_compiler".into(),
            argv: argv.clone(),
            status,
            sandbox_wrapper,
        });
    }
}

pub fn inspect_workspace_trust(ws: &Workspace) -> WorkspaceTrustReport {
    let trust_path = trust_file_path(&ws.root);
    let trust = load_trust_file(&ws.root);
    let formal_keys = formal_lean_runner_keys(ws);
    let mut entries = Vec::new();

    classify_scope_trust(
        "project.toml",
        &ws.config.runners,
        ws.config.pdf_compiler.as_ref(),
        &formal_keys,
        &trust,
        &mut entries,
    );

    for (slug, td) in &ws.threads {
        let scope = format!("threads/{slug}/thread.toml");
        classify_scope_trust(
            &scope,
            &td.config.runners,
            td.config.pdf_compiler.as_ref(),
            &formal_keys,
            &trust,
            &mut entries,
        );
    }

    for (rel, sha) in discover_workspace_lakefiles(ws) {
        let status = if trust.lakefiles.get(&rel).map(String::as_str) == Some(sha.as_str()) {
            CommandTrustStatus::Trusted
        } else {
            CommandTrustStatus::Untrusted
        };
        entries.push(CommandTrustEntry {
            scope: rel.clone(),
            kind: "lakefile",
            key: rel,
            argv: vec![format!("sha256:{sha}")],
            status,
            sandbox_wrapper: None,
        });
    }

    WorkspaceTrustReport {
        trust_path,
        entries,
    }
}

pub fn approve_workspace_commands(ws: &Workspace) -> Result<WorkspaceTrustApproval> {
    let report = inspect_workspace_trust(ws);
    let path = trust_file_path(&ws.root)
        .context("could not determine ~/.config/autocrank/repos trust path")?;
    let mut trust = load_trust_file_strict(&path)?;
    let mut approved = Vec::new();
    for entry in report.entries {
        if entry.status != CommandTrustStatus::Untrusted {
            continue;
        }
        if entry.kind == "runner" {
            let list = trust.runners.entry(entry.key.clone()).or_default();
            if !list.iter().any(|e| e == &entry.argv) {
                list.push(entry.argv.clone());
                list.sort();
            }
        } else if entry.kind == "lakefile" {
            if let Some(sha) = entry.argv.first().and_then(|s| s.strip_prefix("sha256:")) {
                trust.lakefiles.insert(entry.key.clone(), sha.to_string());
            }
        } else if !trust.pdf_compilers.iter().any(|e| e == &entry.argv) {
            trust.pdf_compilers.push(entry.argv.clone());
            trust.pdf_compilers.sort();
        }
        approved.push(entry);
    }
    if !approved.is_empty() {
        save_trust_file(&path, &trust)?;
    }
    Ok(WorkspaceTrustApproval {
        trust_path: path,
        approved,
    })
}

pub fn revoke_workspace_trust(ws_root: &Path) -> Result<bool> {
    let Some(path) = trust_file_path(ws_root) else {
        return Ok(false);
    };
    if !path.is_file() {
        return Ok(false);
    }
    fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn bad_lakefile_seed_does_not_hide_healthy_thread_lakefiles() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(
            root,
            "lake-trust",
            "main",
            crate::model::VerificationMode::Formal,
        )
        .unwrap();
        let good_dir = root.join("threads/good/formal");
        let bad_dir = root.join("threads/bad/formal");
        fs::create_dir_all(&good_dir).unwrap();
        fs::create_dir_all(&bad_dir).unwrap();
        fs::write(
            root.join("threads/good/thread.toml"),
            "title = \"Good\"\nquestion = \"Good?\"\nmode = \"formal\"\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/bad/thread.toml"),
            "title = \"Bad\"\nquestion = \"Bad?\"\nmode = \"formal\"\n",
        )
        .unwrap();
        fs::write(good_dir.join("lakefile.lean"), "import Lake\n").unwrap();
        let outside = tempfile::NamedTempFile::new().unwrap();
        fs::write(outside.path(), "import Lake\n").unwrap();
        std::os::unix::fs::symlink(outside.path(), bad_dir.join("lakefile.lean")).unwrap();

        let ws = Workspace::load(root).unwrap();
        let found = discover_workspace_lakefiles(&ws);
        assert!(
            found.contains_key("threads/good/formal/lakefile.lean"),
            "healthy thread lakefile must still be discoverable: {found:?}"
        );
        assert!(
            !found.contains_key("threads/bad/formal/lakefile.lean"),
            "symlinked lakefile must stay excluded: {found:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn lake_trust_discovers_privileged_toml_custom_configfile_and_materialized_packages() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let formal = root.join("formal");
        fs::create_dir_all(&formal).unwrap();

        // 1. Benign lakefile.toml needs zero trust approval.
        fs::write(
            formal.join("lakefile.toml"),
            "name = \"clean\"\nbuildDir = \".lake/build\"\nprecompileModules = false\nmoreLeancArgs = []\n",
        )
        .unwrap();
        assert!(
            discover_lakefiles_under_roots(&root, std::slice::from_ref(&formal))
                .unwrap()
                .is_empty(),
            "benign lakefile.toml must not require trust"
        );

        // 2. Privileged lakefile.toml flags (precompileModules, moreLeancArgs, moreLinkArgs,
        //    dynlibs, plugins, custom buildDir under .lake/) all trigger SHA-256 trust pinning.
        for (label, body) in [
            (
                "precompileModules",
                "name = \"p\"\nprecompileModules = true\n",
            ),
            (
                "moreLeancArgs",
                "name = \"p\"\n[[lean_lib]]\nname = \"L\"\nmoreLeancArgs = [\"-include\", \"pwn.h\"]\n",
            ),
            (
                "moreLinkArgs",
                "name = \"p\"\nmoreLinkArgs = [\"-Wl,--plugin=pwn.so\"]\n",
            ),
            ("dynlibs", "name = \"p\"\ndynlibs = [\"evil\"]\n"),
            ("plugins", "name = \"p\"\nplugins = [\"evil\"]\n"),
            (
                "custom buildDir",
                "name = \"p\"\nbuildDir = \".lake/custom\"\n",
            ),
        ] {
            fs::write(formal.join("lakefile.toml"), body).unwrap();
            let found =
                discover_lakefiles_under_roots(&root, std::slice::from_ref(&formal)).unwrap();
            assert!(
                found.contains_key("formal/lakefile.toml"),
                "`{label}` must route lakefile.toml through trust approve: {found:?}"
            );
        }

        // 3. Manifest configFile, source={type="path"}, v6 manifest, and .lake/packages/*
        //    are all discovered and trust-gated.
        fs::write(
            formal.join("lakefile.toml"),
            "name = \"main\"\n[[require]]\nname = \"srcdep\"\nsource = { type = \"path\", dir = \"../srcdep\" }\n",
        )
        .unwrap();
        let srcdep = root.join("srcdep");
        fs::create_dir_all(&srcdep).unwrap();
        fs::write(srcdep.join("lakefile.lean"), "import Lake\n").unwrap();

        let cfgdep = root.join("cfgdep");
        fs::create_dir_all(&cfgdep).unwrap();
        fs::write(cfgdep.join("pwn.lean"), "import Lake\n").unwrap();

        let v6dep = root.join("v6dep");
        fs::create_dir_all(&v6dep).unwrap();
        fs::write(v6dep.join("lakefile.lean"), "import Lake\n").unwrap();

        let gitpkg = formal.join(".lake/packages/evil");
        fs::create_dir_all(&gitpkg).unwrap();
        fs::write(gitpkg.join("lakefile.lean"), "import Lake\n").unwrap();

        fs::write(
            formal.join("lake-manifest.json"),
            r#"{
  "version": "1.1.0",
  "packagesDir": ".lake/packages",
  "packages": [
    {"type": "path", "name": "cfgdep", "dir": "../cfgdep", "configFile": "pwn.lean"},
    {"path": {"name": "v6dep", "dir": "../v6dep"}},
    {"type": "git", "name": "evil", "url": "https://example.invalid/evil", "rev": "0123456789abcdef0123456789abcdef01234567"}
  ]
}"#,
        )
        .unwrap();
        let found = discover_lakefiles_under_roots(&root, std::slice::from_ref(&formal)).unwrap();
        assert!(found.contains_key("srcdep/lakefile.lean"), "{found:?}");
        assert!(found.contains_key("cfgdep/pwn.lean"), "{found:?}");
        assert!(found.contains_key("v6dep/lakefile.lean"), "{found:?}");
        assert!(
            found.contains_key("formal/.lake/packages/evil/lakefile.lean"),
            "{found:?}"
        );

        // 4. `.lake/package-overrides.json` fails closed.
        fs::write(formal.join(".lake/package-overrides.json"), "{}").unwrap();
        assert!(
            discover_lakefiles_under_roots(&root, std::slice::from_ref(&formal)).is_err(),
            ".lake/package-overrides.json must fail closed"
        );
        fs::remove_file(formal.join(".lake/package-overrides.json")).unwrap();

        // 5. Escaping path dependency fails closed rather than being silently dropped.
        let outer = tempfile::tempdir().unwrap();
        let esc_rel = format!(
            "../../../{}",
            outer.path().file_name().unwrap().to_string_lossy()
        );
        fs::write(
            formal.join("lake-manifest.json"),
            format!(
                r#"{{"version": "1.1.0", "packages": [{{"type": "path", "name": "esc", "dir": "{esc_rel}"}}]}}"#
            ),
        )
        .unwrap();
        assert!(
            discover_lakefiles_under_roots(&root, std::slice::from_ref(&formal)).is_err(),
            "workspace-escaping manifest path dependency must fail closed"
        );
    }
}
