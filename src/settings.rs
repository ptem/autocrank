use crate::drivers::{DriverConfig, DriversFile, is_driver_runnable, user_drivers_path};
use crate::model::{EffortLevel, ProjectConfig, ThreadConfig};
use crate::workspace::{Workspace, find_executable, is_valid_slug};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_SYNC_AUTO_CHECK_SECS: u64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ColorScheme {
    #[default]
    System,
    Dark,
    Light,
}

impl ColorScheme {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum EditorDefault {
    #[default]
    Auto,
    Preview,
    Split,
}

impl EditorDefault {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "preview" => Some(Self::Preview),
            "split" => Some(Self::Split),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Preview => "preview",
            Self::Split => "split",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PreviewWidth {
    Standard,
    #[default]
    Wide,
    Full,
}

impl PreviewWidth {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "standard" => Some(Self::Standard),
            "wide" => Some(Self::Wide),
            "full" => Some(Self::Full),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Wide => "wide",
            Self::Full => "full",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsScope {
    Global,
    Repo,
}

impl SettingsScope {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "repo" | "local" => Self::Repo,
            _ => Self::Global,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Repo => "repo",
        }
    }
}

/// Optional local overrides stored in `~/.config/autocrank/settings.toml` (global)
/// or gitignored `<repo>/.autocrank/local.toml` (per-repo).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalSettingsFile {
    /// Upstream auto-check cooldown in seconds when opening `/sync` (`0` = manual only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_auto_check_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_dev_driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_referee_driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_dev_effort: Option<EffortLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_referee_effort: Option<EffortLevel>,
    /// UI theme override: `"default"` | `"balmer"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_scheme: Option<ColorScheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor_default: Option<EditorDefault>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_width: Option<PreviewWidth>,
}

impl LocalSettingsFile {
    pub fn is_empty(&self) -> bool {
        self.sync_auto_check_secs.is_none()
            && self.default_dev_driver.is_none()
            && self.default_referee_driver.is_none()
            && self.default_dev_effort.is_none()
            && self.default_referee_effort.is_none()
            && self.theme.is_none()
            && self.color_scheme.is_none()
            && self.editor_default.is_none()
            && self.preview_width.is_none()
    }
}

/// Fully resolved settings (built-in defaults <- `project.toml` <- global <- repo-local).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectiveSettings {
    pub sync_auto_check_secs: u64,
    pub default_dev_driver: Option<String>,
    pub default_referee_driver: Option<String>,
    pub default_dev_effort: EffortLevel,
    pub default_referee_effort: EffortLevel,
    pub theme: String,
    pub color_scheme: ColorScheme,
    pub editor_default: EditorDefault,
    pub preview_width: PreviewWidth,
}

pub fn normalize_theme(raw: Option<&str>) -> Option<String> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("balmer") => Some("balmer".to_string()),
        Some("default") => Some("default".to_string()),
        _ => None,
    }
}

pub fn user_settings_path() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|d| d.join("autocrank").join("settings.toml"))
}

pub fn repo_settings_path(ws_root: &Path) -> PathBuf {
    ws_root.join(".autocrank").join("local.toml")
}

pub fn load_local_settings_file(path: &Path) -> LocalSettingsFile {
    let Ok(raw) = fs::read_to_string(path) else {
        return LocalSettingsFile::default();
    };
    toml::from_str(&raw).unwrap_or_default()
}

pub fn load_global_settings() -> LocalSettingsFile {
    user_settings_path()
        .map(|p| load_local_settings_file(&p))
        .unwrap_or_default()
}

pub fn load_repo_settings(ws_root: &Path) -> LocalSettingsFile {
    load_local_settings_file(&repo_settings_path(ws_root))
}

/// Pure precedence resolver: built-in <- `project.toml` <- global <- repo-local.
pub fn resolve_effective_settings(
    project: &ProjectConfig,
    global: &LocalSettingsFile,
    repo: &LocalSettingsFile,
) -> EffectiveSettings {
    let sync_auto_check_secs = repo
        .sync_auto_check_secs
        .or(global.sync_auto_check_secs)
        .unwrap_or(DEFAULT_SYNC_AUTO_CHECK_SECS);

    let default_dev_driver = repo
        .default_dev_driver
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            global
                .default_dev_driver
                .clone()
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| {
            project
                .default_dev_driver
                .clone()
                .filter(|s| !s.trim().is_empty())
        });

    let default_referee_driver = repo
        .default_referee_driver
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            global
                .default_referee_driver
                .clone()
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| {
            project
                .default_referee_driver
                .clone()
                .filter(|s| !s.trim().is_empty())
        });

    let default_dev_effort = repo
        .default_dev_effort
        .or(global.default_dev_effort)
        .or(project.default_dev_effort)
        .unwrap_or(EffortLevel::High);

    let default_referee_effort = repo
        .default_referee_effort
        .or(global.default_referee_effort)
        .or(project.default_referee_effort)
        .unwrap_or(EffortLevel::High);

    let theme = normalize_theme(repo.theme.as_deref())
        .or_else(|| normalize_theme(global.theme.as_deref()))
        .or_else(|| normalize_theme(project.theme.as_deref()))
        .unwrap_or_else(|| "default".to_string());

    let color_scheme = repo
        .color_scheme
        .or(global.color_scheme)
        .unwrap_or(ColorScheme::System);

    let editor_default = repo
        .editor_default
        .or(global.editor_default)
        .unwrap_or(EditorDefault::Auto);

    let preview_width = repo
        .preview_width
        .or(global.preview_width)
        .unwrap_or(PreviewWidth::Wide);

    EffectiveSettings {
        sync_auto_check_secs,
        default_dev_driver,
        default_referee_driver,
        default_dev_effort,
        default_referee_effort,
        theme,
        color_scheme,
        editor_default,
        preview_width,
    }
}

pub fn load_effective_settings(ws: &Workspace) -> EffectiveSettings {
    let global = load_global_settings();
    let repo = load_repo_settings(&ws.root);
    resolve_effective_settings(&ws.config, &global, &repo)
}

/// Ensures `.autocrank/` is listed in `.git/info/exclude` (local-only ignore) so existing repos
/// never show `.autocrank/local.toml` as untracked in `git status`.
pub fn ensure_local_git_exclude(ws_root: &Path) {
    let info_dir = ws_root.join(".git").join("info");
    if !info_dir.is_dir() {
        return;
    }
    let exclude = info_dir.join("exclude");
    let existing = fs::read_to_string(&exclude).unwrap_or_default();
    if existing.lines().any(|l| l.trim() == ".autocrank/") {
        return;
    }
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(".autocrank/\n");
    let _ = fs::write(&exclude, updated);
}

pub fn save_local_settings(
    ws_root: &Path,
    scope: SettingsScope,
    cfg: &LocalSettingsFile,
) -> Result<PathBuf> {
    let path = match scope {
        SettingsScope::Global => {
            user_settings_path().context("could not determine ~/.config/autocrank path")?
        }
        SettingsScope::Repo => {
            ensure_local_git_exclude(ws_root);
            repo_settings_path(ws_root)
        }
    };
    save_local_settings_to_path(&path, cfg)?;
    Ok(path)
}

pub fn save_local_settings_to_path(path: &Path, cfg: &LocalSettingsFile) -> Result<()> {
    if cfg.is_empty() {
        if path.is_file() {
            fs::remove_file(path).with_context(|| format!("remove {}", path.display()))?;
        }
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let body = toml::to_string_pretty(cfg).context("serialize settings.toml")?;
    fs::write(path, body).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

pub fn save_project_config(ws_root: &Path, cfg: &ProjectConfig) -> Result<()> {
    let path = ws_root.join("project.toml");
    let body = toml::to_string_pretty(cfg).context("serialize project.toml")?;
    fs::write(&path, body).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

pub fn save_thread_config(ws_root: &Path, slug: &str, cfg: &ThreadConfig) -> Result<()> {
    if !is_valid_slug(slug) {
        bail!("invalid thread slug `{slug}`");
    }
    let path = ws_root.join("threads").join(slug).join("thread.toml");
    if !path.is_file() {
        bail!("thread `{slug}` does not exist");
    }
    let body = toml::to_string_pretty(cfg).context("serialize thread.toml")?;
    fs::write(&path, body).with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

pub fn drivers_file_path_for_scope(ws_root: &Path, scope: SettingsScope) -> Result<PathBuf> {
    match scope {
        SettingsScope::Global => {
            user_drivers_path().context("could not determine ~/.config/autocrank/drivers.toml")
        }
        SettingsScope::Repo => Ok(ws_root.join("drivers.toml")),
    }
}

pub fn upsert_driver_in_scope(
    ws_root: &Path,
    scope: SettingsScope,
    name: &str,
    cfg: DriverConfig,
) -> Result<PathBuf> {
    let name = name.trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("driver name must use letters, digits, `-`, or `_`");
    }
    let path = drivers_file_path_for_scope(ws_root, scope)?;
    let mut file = if path.is_file() {
        toml::from_str::<DriversFile>(&fs::read_to_string(&path)?)
            .with_context(|| format!("parse {}", path.display()))?
    } else {
        DriversFile {
            drivers: BTreeMap::new(),
        }
    };
    file.drivers.insert(name.to_string(), cfg);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).with_context(|| format!("create {}", parent.display()))?;
    }
    let body = toml::to_string_pretty(&file).context("serialize drivers.toml")?;
    fs::write(&path, body).with_context(|| format!("write {}", path.display()))?;
    Ok(path)
}

pub fn remove_driver_in_scope(ws_root: &Path, scope: SettingsScope, name: &str) -> Result<bool> {
    let path = drivers_file_path_for_scope(ws_root, scope)?;
    if !path.is_file() {
        return Ok(false);
    }
    let mut file = toml::from_str::<DriversFile>(&fs::read_to_string(&path)?)
        .with_context(|| format!("parse {}", path.display()))?;
    let removed = file.drivers.remove(name.trim()).is_some();
    if removed {
        if file.drivers.is_empty() {
            fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
        } else {
            let body = toml::to_string_pretty(&file).context("serialize drivers.toml")?;
            fs::write(&path, body).with_context(|| format!("write {}", path.display()))?;
        }
    }
    Ok(removed)
}

#[derive(Debug, Clone)]
pub struct DriverProbe {
    pub name: String,
    pub kind_label: &'static str,
    pub target_summary: String,
    pub status_label: String,
    pub status_tone: &'static str,  // "success" | "warning" | "muted"
    pub source_scope: &'static str, // "built-in" | "global" | "this repo"
}

pub fn inspect_drivers(ws_root: &Path) -> Vec<DriverProbe> {
    let mut merged = DriversFile::default().drivers;
    let mut scopes: BTreeMap<String, &'static str> =
        merged.keys().map(|k| (k.clone(), "built-in")).collect();

    if let Some(p) = user_drivers_path()
        && p.is_file()
        && let Ok(raw) = fs::read_to_string(&p)
        && let Ok(parsed) = toml::from_str::<DriversFile>(&raw)
    {
        for (k, v) in parsed.drivers {
            merged.insert(k.clone(), v);
            scopes.insert(k, "global");
        }
    }

    let repo_path = ws_root.join("drivers.toml");
    if repo_path.is_file()
        && let Ok(raw) = fs::read_to_string(&repo_path)
        && let Ok(parsed) = toml::from_str::<DriversFile>(&raw)
    {
        for (k, v) in parsed.drivers {
            merged.insert(k.clone(), v);
            scopes.insert(k, "this repo");
        }
    }

    merged
        .into_iter()
        .map(|(name, cfg)| {
            let runnable = is_driver_runnable(&cfg);
            let (kind_label, target_summary, status_label, status_tone) = match &cfg {
                DriverConfig::Cli { cmd, .. } => {
                    let target = cmd.join(" ");
                    let (st, tone) = if runnable {
                        ("ready".to_string(), "success")
                    } else {
                        ("not on PATH".to_string(), "muted")
                    };
                    ("cli", target, st, tone)
                }
                DriverConfig::Anthropic {
                    model, api_key_env, ..
                } => {
                    let target = format!("{model} ({api_key_env})");
                    let (st, tone) = if runnable {
                        ("ready".to_string(), "success")
                    } else {
                        ("env unset".to_string(), "warning")
                    };
                    ("anthropic", target, st, tone)
                }
                DriverConfig::OpenAiCompat {
                    base_url,
                    model,
                    api_key_env,
                    ..
                } => {
                    let target = match api_key_env.as_deref().filter(|s| !s.is_empty()) {
                        Some(env) => format!("{model} @ {base_url} ({env})"),
                        None => format!("{model} @ {base_url}"),
                    };
                    let (st, tone) = if runnable {
                        ("ready".to_string(), "success")
                    } else if api_key_env.as_deref().is_some_and(|s| !s.is_empty()) {
                        ("env unset".to_string(), "warning")
                    } else {
                        ("offline".to_string(), "muted")
                    };
                    ("openai_compat", target, st, tone)
                }
            };
            DriverProbe {
                source_scope: scopes.get(&name).copied().unwrap_or("built-in"),
                name,
                kind_label,
                target_summary,
                status_label,
                status_tone,
            }
        })
        .collect()
}

#[derive(Debug, Clone)]
pub struct ToolProbe {
    pub name: &'static str,
    pub installed: bool,
    pub detail: String,
}

pub fn inspect_env_tools() -> Vec<ToolProbe> {
    let specs: &[(&'static str, &'static str)] = &[
        ("python3", "add \"python\" to flake.nix"),
        ("lean", "add \"lean4\" to flake.nix"),
        ("lake", "included with lean4"),
        ("sage", "add \"sage\" to flake.nix"),
        ("gp", "add \"pari\" to flake.nix"),
        ("pdftotext", "bundled by mkResearchShell (poppler)"),
        ("pdftoppm", "bundled by mkResearchShell (poppler)"),
        ("pdflatex", "add \"latex\" to flake.nix"),
        ("typst", "add \"typst\" to flake.nix"),
        ("git", "required for Sync & Cook"),
        ("nix", "optional reproducible research shell"),
        ("direnv", "optional auto-activating dev shell"),
    ];
    specs
        .iter()
        .map(|(bin, hint)| match find_executable(bin) {
            Some(p) => ToolProbe {
                name: bin,
                installed: true,
                detail: p.display().to_string(),
            },
            None => ToolProbe {
                name: bin,
                installed: false,
                detail: (*hint).to_string(),
            },
        })
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct FlakeInfo {
    pub present: bool,
    pub tools: Vec<String>,
    pub raw_preview: String,
}

/// Read-only inspection of `flake.nix` (extracts `tools = [ ... ];` when present).
pub fn inspect_flake_nix(ws_root: &Path) -> FlakeInfo {
    let path = ws_root.join("flake.nix");
    let Ok(raw) = fs::read_to_string(&path) else {
        return FlakeInfo::default();
    };
    let mut tools = Vec::new();
    if let Some(pos) = raw.find("tools")
        && let Some(lb) = raw[pos..].find('[')
        && let Some(rb) = raw[pos + lb + 1..].find(']')
    {
        let inside = &raw[pos + lb + 1..pos + lb + 1 + rb];
        let mut chars = inside.chars().peekable();
        while let Some(ch) = chars.next() {
            if ch == '"' {
                let mut tok = String::new();
                for c in chars.by_ref() {
                    if c == '"' {
                        break;
                    }
                    tok.push(c);
                }
                if !tok.trim().is_empty() {
                    tools.push(tok);
                }
            }
        }
    }
    FlakeInfo {
        present: true,
        tools,
        raw_preview: raw,
    }
}

/// Parse a simple whitespace-separated command line with optional single/double quotes.
pub fn parse_command_vec(raw: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut has_token = false;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => {
                in_single = !in_single;
                has_token = true;
            }
            '"' if !in_single => {
                in_double = !in_double;
                has_token = true;
            }
            '\\' if in_double => {
                if let Some(next) = chars.next() {
                    cur.push(next);
                    has_token = true;
                }
            }
            ch if ch.is_whitespace() && !in_single && !in_double => {
                if has_token {
                    out.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            ch => {
                cur.push(ch);
                has_token = true;
            }
        }
    }
    if in_single || in_double {
        bail!("unclosed quote in command `{raw}`");
    }
    if has_token {
        out.push(cur);
    }
    if out.is_empty() {
        bail!("command cannot be empty");
    }
    Ok(out)
}

pub fn format_command_vec(cmd: &[String]) -> String {
    cmd.iter()
        .map(|arg| {
            if arg.is_empty() || arg.chars().any(|c| c.is_whitespace() || c == '"') {
                format!("\"{}\"", arg.replace('"', "\\\""))
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_layers_project_global_and_repo_overrides() {
        let project = ProjectConfig {
            theme: Some("balmer".into()),
            default_dev_driver: Some("claude-code".into()),
            default_referee_driver: Some("codex-cli".into()),
            default_dev_effort: Some(EffortLevel::Medium),
            default_referee_effort: Some(EffortLevel::Max),
            ..ProjectConfig::default()
        };
        let global = LocalSettingsFile {
            sync_auto_check_secs: Some(300),
            default_referee_driver: Some("agy-cli".into()),
            default_referee_effort: Some(EffortLevel::High),
            color_scheme: Some(ColorScheme::Dark),
            editor_default: Some(EditorDefault::Preview),
            ..LocalSettingsFile::default()
        };
        let repo = LocalSettingsFile {
            sync_auto_check_secs: Some(0),
            default_dev_driver: Some("ollama-local".into()),
            default_dev_effort: Some(EffortLevel::Low),
            theme: Some("default".into()),
            ..LocalSettingsFile::default()
        };

        let eff = resolve_effective_settings(&project, &global, &repo);
        assert_eq!(eff.sync_auto_check_secs, 0);
        assert_eq!(eff.default_dev_driver.as_deref(), Some("ollama-local"));
        assert_eq!(eff.default_referee_driver.as_deref(), Some("agy-cli"));
        assert_eq!(eff.default_dev_effort, EffortLevel::Low);
        assert_eq!(eff.default_referee_effort, EffortLevel::High);
        assert_eq!(eff.theme, "default");
        assert_eq!(eff.color_scheme, ColorScheme::Dark);
        assert_eq!(eff.editor_default, EditorDefault::Preview);

        // When repo overrides are cleared, global + project shine through
        let eff2 = resolve_effective_settings(&project, &global, &LocalSettingsFile::default());
        assert_eq!(eff2.sync_auto_check_secs, 300);
        assert_eq!(eff2.default_dev_driver.as_deref(), Some("claude-code"));
        assert_eq!(eff2.default_dev_effort, EffortLevel::Medium);
        assert_eq!(eff2.default_referee_effort, EffortLevel::High);
        assert_eq!(eff2.theme, "balmer");

        // Fresh default project resolves both efforts to High
        let eff_def = resolve_effective_settings(
            &ProjectConfig::default(),
            &LocalSettingsFile::default(),
            &LocalSettingsFile::default(),
        );
        assert_eq!(eff_def.default_dev_effort, EffortLevel::High);
        assert_eq!(eff_def.default_referee_effort, EffortLevel::High);
    }

    #[test]
    fn empty_local_settings_removes_file_and_flake_parser_extracts_tools() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join(".autocrank").join("local.toml");
        let cfg = LocalSettingsFile {
            sync_auto_check_secs: Some(900),
            ..LocalSettingsFile::default()
        };
        save_local_settings_to_path(&p, &cfg).unwrap();
        assert!(p.is_file());
        assert_eq!(load_local_settings_file(&p), cfg);

        save_local_settings_to_path(&p, &LocalSettingsFile::default()).unwrap();
        assert!(!p.exists());

        fs::write(
            tmp.path().join("flake.nix"),
            r#"{ outputs = { ... }: { devShells.x86_64-linux.default = autocrank.lib.mkResearchShell { tools = [ "python" "lean4" "sympy" ]; }; }; }"#,
        )
        .unwrap();
        let fi = inspect_flake_nix(tmp.path());
        assert!(fi.present);
        assert_eq!(fi.tools, vec!["python", "lean4", "sympy"]);
    }

    #[test]
    fn command_vec_roundtrip_handles_empty_and_quoted_args() {
        let v = parse_command_vec(r#"gemini -p """#).unwrap();
        assert_eq!(v, vec!["gemini", "-p", ""]);
        assert_eq!(format_command_vec(&v), r#"gemini -p """#);
        assert!(parse_command_vec("   ").is_err());
        assert!(parse_command_vec(r#"foo "unclosed"#).is_err());
    }
}
