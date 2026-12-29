use crate::fsutil::{autocrank_config_root, repo_config_dir_from_identity};
use crate::git::repo_identity_string;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Sensitive `$HOME`-relative subpaths that must never be exposed via user `extra_ro_paths` or
/// `extra_rw_paths` (and are explicitly denied under macOS Seatbelt).
pub(crate) const HOME_SECRET_SUBPATHS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".config/autocrank",
    ".local/share/autocrank/spools",
    "Library/Keychains",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SandboxBackendChoice {
    #[default]
    Auto,
    Bwrap,
    Seatbelt,
    Off,
}

impl SandboxBackendChoice {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "auto" | "on" | "1" | "true" => Some(Self::Auto),
            "bwrap" | "bubblewrap" => Some(Self::Bwrap),
            "seatbelt" | "macos" => Some(Self::Seatbelt),
            "off" | "0" | "false" => Some(Self::Off),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Bwrap => "bwrap",
            Self::Seatbelt => "seatbelt",
            Self::Off => "off",
        }
    }

    pub const fn is_enabled(self) -> bool {
        !matches!(self, Self::Off)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SandboxUnavailablePolicy {
    /// Block Lab scripts and blind referee eval when no OS sandbox is available; warn and run
    /// offline PDF parsers, TeX/Typst compilers, and bound checks.
    #[default]
    #[serde(rename = "default", alias = "block_lab_warn_others")]
    BlockLabWarnOthers,
    /// Refuse to run any sandboxed surface without an active OS sandbox backend.
    #[serde(rename = "fail_closed", alias = "block_all")]
    FailClosed,
    /// Warn and run unsandboxed across surfaces (blind referee eval still stays fail-closed).
    #[serde(rename = "warn_and_run")]
    WarnAndRun,
}

impl SandboxUnavailablePolicy {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "default" | "block_lab_warn_others" => Some(Self::BlockLabWarnOthers),
            "fail_closed" | "block_all" => Some(Self::FailClosed),
            "warn_and_run" => Some(Self::WarnAndRun),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BlockLabWarnOthers => "default",
            Self::FailClosed => "fail_closed",
            Self::WarnAndRun => "warn_and_run",
        }
    }

    pub const fn display_label(self) -> &'static str {
        match self {
            Self::BlockLabWarnOthers => "Block Lab, warn others",
            Self::FailClosed => "Block all",
            Self::WarnAndRun => "Warn and run",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SandboxSurface {
    LabScripts,
    RefereeEval,
    WorkerCheck,
    PdfParsers,
    PdfCompilers,
    Checks,
}

impl SandboxSurface {
    pub const fn label(self) -> &'static str {
        match self {
            Self::LabScripts => "Lab scripts",
            Self::RefereeEval => "blind referee eval",
            Self::WorkerCheck => "native worker checks",
            Self::PdfParsers => "PDF import tools",
            Self::PdfCompilers => "PDF and manuscript builds",
            Self::Checks => "verification checks",
        }
    }

    pub const fn allows_extra_paths(self) -> bool {
        matches!(self, Self::LabScripts | Self::PdfCompilers | Self::Checks)
    }

    pub const fn allows_extra_rw_paths(self) -> bool {
        matches!(self, Self::LabScripts | Self::Checks)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum SandboxSurfacePolicy {
    #[default]
    #[serde(rename = "strict", alias = "offline")]
    Strict,
    #[serde(rename = "network")]
    Network,
    #[serde(rename = "off")]
    Off,
}

impl SandboxSurfacePolicy {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "strict" | "offline" => Some(Self::Strict),
            "network" | "allow_network" => Some(Self::Network),
            "off" => Some(Self::Off),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Strict => "strict",
            Self::Network => "network",
            Self::Off => "off",
        }
    }

    pub const fn display_label(self) -> &'static str {
        match self {
            Self::Strict => "Offline",
            Self::Network => "Allow network",
            Self::Off => "Off",
        }
    }
}

/// One-off CLI override passed via `--sandbox <strict|network|off>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SandboxOverride {
    #[default]
    Default,
    Strict,
    AllowNetwork,
    NoSandbox,
}

impl SandboxOverride {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "strict" | "offline" => Some(Self::Strict),
            "network" => Some(Self::AllowNetwork),
            "off" => Some(Self::NoSandbox),
            _ => None,
        }
    }

    pub const fn is_weakening(self) -> bool {
        matches!(self, Self::AllowNetwork | Self::NoSandbox)
    }
}

/// Machine-local `[sandbox]` table stored inside `~/.config/autocrank/settings.toml`
/// or `~/.config/autocrank/repos/<repo_key>/local.toml` (never in committed `project.toml`).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SandboxConfigFile {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backend: Option<SandboxBackendChoice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_unavailable: Option<SandboxUnavailablePolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lab_scripts: Option<SandboxSurfacePolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdf_parsers: Option<SandboxSurfacePolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdf_compilers: Option<SandboxSurfacePolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<SandboxSurfacePolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_ro_paths: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extra_rw_paths: Option<Vec<String>>,
}

impl SandboxConfigFile {
    pub fn is_empty(&self) -> bool {
        self.backend.is_none()
            && self.on_unavailable.is_none()
            && self.lab_scripts.is_none()
            && self.pdf_parsers.is_none()
            && self.pdf_compilers.is_none()
            && self.checks.is_none()
            && self.extra_ro_paths.is_none()
            && self.extra_rw_paths.is_none()
    }

    /// Strict fail-closed sentinel used when a settings file is unreadable or malformed so a
    /// syntax typo in repo-local `local.toml` can never let looser global overrides bleed through.
    pub fn fail_closed_sentinel() -> Self {
        Self {
            backend: Some(SandboxBackendChoice::Auto),
            on_unavailable: Some(SandboxUnavailablePolicy::FailClosed),
            lab_scripts: Some(SandboxSurfacePolicy::Strict),
            pdf_parsers: Some(SandboxSurfacePolicy::Strict),
            pdf_compilers: Some(SandboxSurfacePolicy::Strict),
            checks: Some(SandboxSurfacePolicy::Strict),
            extra_ro_paths: Some(Vec::new()),
            extra_rw_paths: Some(Vec::new()),
        }
    }
}

/// Fully resolved sandbox policy (built-in defaults <- global <- repo-local).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSandboxConfig {
    pub backend: SandboxBackendChoice,
    pub on_unavailable: SandboxUnavailablePolicy,
    pub lab_scripts: SandboxSurfacePolicy,
    pub pdf_parsers: SandboxSurfacePolicy,
    pub pdf_compilers: SandboxSurfacePolicy,
    pub checks: SandboxSurfacePolicy,
    pub extra_ro_paths: Vec<String>,
    pub extra_rw_paths: Vec<String>,
    /// Legacy `allow_unsandboxed_lab_scripts = true` fallback when `on_unavailable` is
    /// `BlockLabWarnOthers`. Never disables an available OS sandbox (such as macOS Seatbelt).
    pub legacy_lab_allow_unsandboxed: bool,
}

impl Default for ResolvedSandboxConfig {
    fn default() -> Self {
        Self {
            backend: SandboxBackendChoice::Auto,
            on_unavailable: SandboxUnavailablePolicy::BlockLabWarnOthers,
            lab_scripts: SandboxSurfacePolicy::Strict,
            pdf_parsers: SandboxSurfacePolicy::Strict,
            pdf_compilers: SandboxSurfacePolicy::Strict,
            checks: SandboxSurfacePolicy::Strict,
            extra_ro_paths: Vec::new(),
            extra_rw_paths: Vec::new(),
            legacy_lab_allow_unsandboxed: false,
        }
    }
}

impl ResolvedSandboxConfig {
    pub fn resolve(
        global: Option<&SandboxConfigFile>,
        global_legacy_lab: Option<bool>,
        repo: Option<&SandboxConfigFile>,
        repo_legacy_lab: Option<bool>,
    ) -> Self {
        let g = global.cloned().unwrap_or_default();
        let r = repo.cloned().unwrap_or_default();
        let backend = r.backend.or(g.backend).unwrap_or_default();
        let on_unavailable = r.on_unavailable.or(g.on_unavailable).unwrap_or_default();
        let lab_scripts = r.lab_scripts.or(g.lab_scripts).unwrap_or_default();
        // PDF parsers only support Offline (`Strict`) or `Off`.
        let pdf_parsers = match r.pdf_parsers.or(g.pdf_parsers).unwrap_or_default() {
            SandboxSurfacePolicy::Off => SandboxSurfacePolicy::Off,
            SandboxSurfacePolicy::Strict | SandboxSurfacePolicy::Network => {
                SandboxSurfacePolicy::Strict
            }
        };
        let pdf_compilers = r.pdf_compilers.or(g.pdf_compilers).unwrap_or_default();
        let checks = r.checks.or(g.checks).unwrap_or_default();
        let extra_ro_paths = r.extra_ro_paths.or(g.extra_ro_paths).unwrap_or_default();
        let extra_rw_paths = r.extra_rw_paths.or(g.extra_rw_paths).unwrap_or_default();

        // Precedence for legacy `allow_unsandboxed_lab_scripts`:
        // repo explicit `on_unavailable` > repo legacy bool > global explicit `on_unavailable` > global legacy bool.
        let legacy_lab_allow_unsandboxed = if r.on_unavailable.is_some() {
            false
        } else if let Some(b) = repo_legacy_lab {
            b
        } else if g.on_unavailable.is_some() {
            false
        } else {
            global_legacy_lab.unwrap_or(false)
        };

        Self {
            backend,
            on_unavailable,
            lab_scripts,
            pdf_parsers,
            pdf_compilers,
            checks,
            extra_ro_paths,
            extra_rw_paths,
            legacy_lab_allow_unsandboxed,
        }
    }

    pub const fn surface_policy(&self, surface: SandboxSurface) -> SandboxSurfacePolicy {
        match surface {
            SandboxSurface::LabScripts => self.lab_scripts,
            SandboxSurface::RefereeEval | SandboxSurface::WorkerCheck => {
                SandboxSurfacePolicy::Strict
            }
            SandboxSurface::PdfParsers => self.pdf_parsers,
            SandboxSurface::PdfCompilers => self.pdf_compilers,
            SandboxSurface::Checks => self.checks,
        }
    }

    /// True when `surface` must fail closed if no OS sandbox backend is available on this host.
    pub const fn should_fail_closed_when_unavailable(&self, surface: SandboxSurface) -> bool {
        match surface {
            SandboxSurface::RefereeEval | SandboxSurface::WorkerCheck => true,
            SandboxSurface::LabScripts => match self.on_unavailable {
                SandboxUnavailablePolicy::FailClosed => true,
                SandboxUnavailablePolicy::WarnAndRun => false,
                SandboxUnavailablePolicy::BlockLabWarnOthers => !self.legacy_lab_allow_unsandboxed,
            },
            SandboxSurface::PdfParsers | SandboxSurface::PdfCompilers | SandboxSurface::Checks => {
                matches!(self.on_unavailable, SandboxUnavailablePolicy::FailClosed)
            }
        }
    }
}

#[derive(Debug, Default, Deserialize)]
struct PartialSandboxSettingsFile {
    #[serde(default)]
    sandbox: Option<SandboxConfigFile>,
    #[serde(default)]
    allow_unsandboxed_lab_scripts: Option<bool>,
}

fn load_partial_sandbox_file(path: &Path) -> PartialSandboxSettingsFile {
    if !path.is_file() {
        return PartialSandboxSettingsFile::default();
    }
    let Ok(raw) = std::fs::read_to_string(path) else {
        return PartialSandboxSettingsFile {
            sandbox: Some(SandboxConfigFile::fail_closed_sentinel()),
            allow_unsandboxed_lab_scripts: Some(false),
        };
    };
    match toml::from_str(&raw) {
        Ok(cfg) => cfg,
        Err(_) => PartialSandboxSettingsFile {
            sandbox: Some(SandboxConfigFile::fail_closed_sentinel()),
            allow_unsandboxed_lab_scripts: Some(false),
        },
    }
}

/// Load effective machine-local `[sandbox]` settings (global <- repo-local) using only `fsutil`
/// and `git` leaves so low-level subsystems such as `src/library/` never depend on `src/settings.rs`.
pub fn load_effective_sandbox_config(ws_root: Option<&Path>) -> ResolvedSandboxConfig {
    let global = autocrank_config_root()
        .map(|d| load_partial_sandbox_file(&d.join("settings.toml")))
        .unwrap_or_default();
    let repo = ws_root
        .and_then(|root| {
            let id = repo_identity_string(root);
            repo_config_dir_from_identity(&id)
        })
        .map(|d| load_partial_sandbox_file(&d.join("local.toml")))
        .unwrap_or_default();
    ResolvedSandboxConfig::resolve(
        global.sandbox.as_ref(),
        global.allow_unsandboxed_lab_scripts,
        repo.sandbox.as_ref(),
        repo.allow_unsandboxed_lab_scripts,
    )
}

/// Validate a single extra readable/writable folder entry before saving or applying.
/// Accepts absolute paths (`/path`) or home-relative paths (`~/subpath`); rejects control
/// characters, relative paths, `/` alone, and `~` alone.
pub fn validate_extra_path_entry(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Folder path cannot be empty.".to_string());
    }
    if trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err(format!(
            "Folder path contains invalid control characters: {trimmed:?}"
        ));
    }
    if trimmed == "/" || trimmed == "~" || trimmed == "~/" {
        return Err(format!(
            "Refusing broad root `{trimmed}` in extra sandbox folders. Choose a specific subfolder."
        ));
    }
    let is_abs = trimmed.starts_with('/');
    let is_tilde = trimmed.starts_with("~/") && trimmed.len() > 2;
    if !is_abs && !is_tilde {
        return Err(format!(
            "Extra sandbox folder `{trimmed}` must be an absolute path (starting with `/` or `~/`)."
        ));
    }
    // Trim trailing slashes while preserving a leading `/` or `~/`.
    let cleaned = trimmed.trim_end_matches('/');
    if cleaned.is_empty() || cleaned == "~" {
        return Err(format!(
            "Refusing broad root `{trimmed}` in extra sandbox folders. Choose a specific subfolder."
        ));
    }
    Ok(cleaned.to_string())
}

/// Parse newline-separated folder entries from Settings UI textarea into validated unique paths.
pub fn parse_extra_paths_textarea(raw: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        let valid = validate_extra_path_entry(t)?;
        if !out.contains(&valid) {
            out.push(valid);
        }
    }
    Ok(out)
}

fn paths_overlap(a: &Path, b: &Path) -> bool {
    a == b || a.starts_with(b) || b.starts_with(a)
}

/// True when canonicalized `canon` is a forbidden system/home/secret/evidence/repo root that must
/// never be mounted via user `extra_ro_paths` or `extra_rw_paths`.
pub(crate) fn is_forbidden_extra_mount(
    canon: &Path,
    home_canon: Option<&Path>,
    config_root_canon: Option<&Path>,
    mask_paths: &[PathBuf],
    ws_root_canon: Option<&Path>,
    is_rw: bool,
) -> bool {
    if matches!(
        canon.to_str(),
        Some(
            "/" | "/home"
                | "/root"
                | "/Users"
                | "/tmp"
                | "/var/tmp"
                | "/private"
                | "/private/tmp"
                | "/private/var"
                | "/private/var/folders"
                | "/run"
                | "/var/run"
                | "/etc"
                | "/private/etc"
                | "/dev"
                | "/proc"
                | "/System"
                | "/usr"
                | "/bin"
                | "/sbin"
        )
    ) {
        return true;
    }
    if canon.starts_with("/run")
        || canon.starts_with("/var/run")
        || canon.starts_with("/proc")
        || canon.starts_with("/dev")
        || canon.starts_with("/etc")
        || canon.starts_with("/private/etc")
    {
        return true;
    }
    if let Some(h) = home_canon {
        // Block `$HOME` itself or any ancestor of `$HOME`.
        if h == canon || h.starts_with(canon) {
            return true;
        }
        // Block sensitive `$HOME` subtrees (or any ancestor/descendant thereof).
        for rel in HOME_SECRET_SUBPATHS {
            let secret = h.join(rel);
            let secret_canon = secret.canonicalize().unwrap_or(secret);
            if paths_overlap(canon, &secret_canon) {
                return true;
            }
        }
    }
    if let Some(cfg_root) = config_root_canon
        && paths_overlap(canon, cfg_root)
    {
        return true;
    }
    for mp in mask_paths {
        let mc = mp.canonicalize().unwrap_or_else(|_| mp.clone());
        if paths_overlap(canon, &mc) {
            return true;
        }
    }
    if let Some(ws) = ws_root_canon {
        // Extra RW folders must stay strictly outside the active repository (and any linked
        // worktree's main checkout) so they can never punch writable holes into cards, checks,
        // project.toml, `.git/`, or `.evidence/`.
        if is_rw && paths_overlap(canon, ws) {
            return true;
        }
        let ev = ws.join(".evidence");
        let ev_canon = ev.canonicalize().unwrap_or(ev);
        if paths_overlap(canon, &ev_canon) {
            return true;
        }
        let git_path = ws.join(".git");
        let git_canon = git_path.canonicalize().unwrap_or(git_path);
        if paths_overlap(canon, &git_canon) {
            return true;
        }
        if let Some(gd) = crate::git::resolve_git_dirs(ws) {
            let gd_dir = gd.git_dir.canonicalize().unwrap_or(gd.git_dir);
            let gd_common = gd.common_dir.canonicalize().unwrap_or(gd.common_dir);
            if paths_overlap(canon, &gd_dir) || paths_overlap(canon, &gd_common) {
                return true;
            }
            if gd_common.file_name().and_then(|n| n.to_str()) == Some(".git")
                && let Some(main_root) = gd_common.parent()
            {
                let main_canon = main_root
                    .canonicalize()
                    .unwrap_or_else(|_| main_root.to_path_buf());
                if is_rw && paths_overlap(canon, &main_canon) {
                    return true;
                }
                let main_ev = main_canon.join(".evidence");
                let main_ev_canon = main_ev.canonicalize().unwrap_or(main_ev);
                if paths_overlap(canon, &main_ev_canon) {
                    return true;
                }
            }
        }
    }
    false
}

/// Expand, canonicalize, and validate user-configured extra folders, skipping missing or
/// forbidden entries with concise warnings rather than crashing `bwrap` or leaking secrets.
/// Returns `(host_canon, mount_dst)` pairs so symlinked extra paths (such as `~/datasets`)
/// remain accessible at both their symlinked alias and canonical target inside `bwrap`.
pub(crate) fn resolve_validated_extra_paths(
    raw_entries: &[String],
    mask_paths: &[PathBuf],
    ws_root_canon: Option<&Path>,
    is_rw: bool,
) -> (Vec<(PathBuf, PathBuf)>, Vec<String>) {
    let home_dir = std::env::var_os("HOME").map(PathBuf::from);
    let home_canon = home_dir.as_deref().and_then(|p| p.canonicalize().ok());
    let config_root_canon =
        autocrank_config_root().map(|p| p.canonicalize().unwrap_or_else(|_| p.clone()));
    let kind_lbl = if is_rw {
        "extra_rw_paths"
    } else {
        "extra_ro_paths"
    };

    let mut out: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut warnings = Vec::new();
    for raw in raw_entries {
        let Ok(clean) = validate_extra_path_entry(raw) else {
            warnings.push(format!(
                "[sandbox] ignored invalid `{kind_lbl}` entry `{raw}`"
            ));
            continue;
        };
        let expanded = if let Some(rest) = clean.strip_prefix("~/") {
            let Some(ref home) = home_dir else {
                warnings.push(format!(
                    "[sandbox] ignored `{kind_lbl}` entry `{clean}` (HOME is unset)"
                ));
                continue;
            };
            home.join(rest)
        } else {
            PathBuf::from(&clean)
        };
        if !expanded.exists() {
            warnings.push(format!(
                "[sandbox] skipped missing `{kind_lbl}` folder `{}`",
                expanded.display()
            ));
            continue;
        }
        let Ok(canon) = expanded.canonicalize() else {
            warnings.push(format!(
                "[sandbox] skipped unreadable `{kind_lbl}` folder `{}`",
                expanded.display()
            ));
            continue;
        };
        if is_forbidden_extra_mount(
            &canon,
            home_canon.as_deref(),
            config_root_canon.as_deref(),
            mask_paths,
            ws_root_canon,
            is_rw,
        ) {
            warnings.push(format!(
                "[sandbox] blocked protected `{kind_lbl}` folder `{}` (home, credentials, system dirs, repo internals, and .evidence stay isolated)",
                canon.display()
            ));
            continue;
        }
        let canon_pair = (canon.clone(), canon.clone());
        if !out.contains(&canon_pair) {
            out.push(canon_pair);
        }
        if expanded != canon
            && !is_forbidden_extra_mount(
                &expanded,
                home_canon.as_deref(),
                config_root_canon.as_deref(),
                mask_paths,
                ws_root_canon,
                is_rw,
            )
        {
            let alias_pair = (canon, expanded);
            if !out.contains(&alias_pair) {
                out.push(alias_pair);
            }
        }
    }
    (out, warnings)
}

/// Detect known environment wrapper commands (such as `nix develop`, `direnv exec`, `uv run`,
/// `conda run`, `poetry run`, `pixi run`) that cannot run cleanly inside an offline OS sandbox.
pub fn detect_env_wrapper(bin: &str, args: &[String]) -> Option<String> {
    let base = Path::new(bin.trim())
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let stem = base.strip_suffix(".exe").unwrap_or(&base);
    let first_arg = args.first().map(|s| s.trim()).unwrap_or("");
    match stem {
        "nix" => {
            if matches!(first_arg, "develop" | "shell" | "run") {
                Some(format!("nix {first_arg}"))
            } else {
                Some("nix".to_string())
            }
        }
        "nix-shell" => Some("nix-shell".to_string()),
        "direnv" => Some("direnv".to_string()),
        "uv" if first_arg == "run" => Some("uv run".to_string()),
        "conda" | "mamba" | "micromamba" if first_arg == "run" => Some(format!("{stem} run")),
        "poetry" if first_arg == "run" => Some("poetry run".to_string()),
        "pixi" if first_arg == "run" => Some("pixi run".to_string()),
        _ => None,
    }
}

/// Plain-English notice printed when a known environment wrapper bypasses OS sandboxing.
pub fn wrapped_command_notice(wrapper: &str) -> String {
    format!(
        "Sandbox skipped inside '{wrapper}' wrapper (running unsandboxed). Enter '{wrapper}' before starting autocrank to keep tools isolated."
    )
}

/// Plain-English hint appended when a sandboxed CLI command exits non-zero.
pub fn sandbox_nonzero_exit_hint(allow_network: bool) -> &'static str {
    if allow_network {
        "Sandbox active (workspace read-only, network allowed). Need files outside this repo? Add the folder in Settings -> Sandbox."
    } else {
        "Sandbox active (workspace read-only, offline). Need internet for this run? Retry with --sandbox network. Need files outside this repo? Add the folder in Settings -> Sandbox."
    }
}

/// Plain-English hint appended to the Lab browser stream when a sandboxed Lab script exits non-zero.
pub fn sandbox_lab_nonzero_exit_hint(allow_network: bool) -> &'static str {
    if allow_network {
        "Sandbox active (workspace read-only, network allowed). Need files outside this repo? Add the folder in Settings -> Sandbox."
    } else {
        "Sandbox active (workspace read-only, offline). Need internet? Set Lab scripts to Allow network in Settings -> Sandbox -> Advanced. Need files outside this repo? Add the folder in Settings -> Sandbox."
    }
}
