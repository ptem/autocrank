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
/// commands declared in committed `project.toml` or `threads/<t>/thread.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrustFile {
    #[serde(default = "default_trust_version")]
    pub version: u32,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub runners: BTreeMap<String, Vec<Vec<String>>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pdf_compilers: Vec<Vec<String>>,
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
    if trust.runners.is_empty() && trust.pdf_compilers.is_empty() {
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
        "refusing to execute untrusted custom pdf_compiler (`{}`) from project.toml/thread.toml; inspect with `autocrank trust show` and approve with `autocrank trust approve` (or save it in Settings)",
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

pub fn inspect_workspace_trust(ws: &Workspace) -> WorkspaceTrustReport {
    let trust_path = trust_file_path(&ws.root);
    let trust = load_trust_file(&ws.root);
    let formal_keys = formal_lean_runner_keys(ws);
    let mut entries = Vec::new();

    for (key, argv) in &ws.config.runners {
        let is_formal = formal_keys.contains(key);
        let status = if classify_runner_command(key, argv, is_formal)
            == CommandTrustClass::SafeAllowlisted
        {
            CommandTrustStatus::SafeDefault
        } else if is_runner_trusted(&trust, key, argv) {
            CommandTrustStatus::Trusted
        } else {
            CommandTrustStatus::Untrusted
        };
        entries.push(CommandTrustEntry {
            scope: "project.toml".into(),
            kind: "runner",
            key: key.clone(),
            argv: argv.clone(),
            status,
        });
    }
    if let Some(ref argv) = ws.config.pdf_compiler {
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
        } else if is_pdf_compiler_trusted(&trust, argv) {
            CommandTrustStatus::Trusted
        } else {
            CommandTrustStatus::Untrusted
        };
        entries.push(CommandTrustEntry {
            scope: "project.toml".into(),
            kind: "pdf_compiler",
            key: "pdf_compiler".into(),
            argv: argv.clone(),
            status,
        });
    }

    for (slug, td) in &ws.threads {
        let scope = format!("threads/{slug}/thread.toml");
        for (key, argv) in &td.config.runners {
            let is_formal = formal_keys.contains(key);
            let status = if classify_runner_command(key, argv, is_formal)
                == CommandTrustClass::SafeAllowlisted
            {
                CommandTrustStatus::SafeDefault
            } else if is_runner_trusted(&trust, key, argv) {
                CommandTrustStatus::Trusted
            } else {
                CommandTrustStatus::Untrusted
            };
            entries.push(CommandTrustEntry {
                scope: scope.clone(),
                kind: "runner",
                key: key.clone(),
                argv: argv.clone(),
                status,
            });
        }
        if let Some(ref argv) = td.config.pdf_compiler {
            let is_typst = argv
                .first()
                .and_then(|b| Path::new(b).file_name())
                .and_then(|n| n.to_str())
                .is_some_and(|n| {
                    n.eq_ignore_ascii_case("typst") || n.eq_ignore_ascii_case("typst.exe")
                });
            let status =
                if classify_pdf_compiler(argv, is_typst) == CommandTrustClass::SafeAllowlisted {
                    CommandTrustStatus::SafeDefault
                } else if is_pdf_compiler_trusted(&trust, argv) {
                    CommandTrustStatus::Trusted
                } else {
                    CommandTrustStatus::Untrusted
                };
            entries.push(CommandTrustEntry {
                scope: scope.clone(),
                kind: "pdf_compiler",
                key: "pdf_compiler".into(),
                argv: argv.clone(),
                status,
            });
        }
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
