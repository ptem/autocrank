use anyhow::{Result, anyhow};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};

const LAB_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LOCALE_ARCHIVE",
    "LOCALE_ARCHIVE_2_27",
    "TZ",
    "TZDIR",
    "TERM",
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "NIX_LD",
    "NIX_LD_LIBRARY_PATH",
    "PYTHONPATH",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "NIX_SSL_CERT_FILE",
    "SAGE_ROOT",
    "SAGE_LOCAL",
    "SAGE_VENV",
    "GP_DATA_DIR",
];

/// Strictly isolated allowlist for blind-referee Python/Sage evaluation snippets.
/// Omits `PYTHONPATH` so ambient host or workspace module paths cannot leak into blind audits.
const REFEREE_EVAL_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LOCALE_ARCHIVE",
    "LOCALE_ARCHIVE_2_27",
    "TZ",
    "TZDIR",
    "TERM",
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "NIX_LD",
    "NIX_LD_LIBRARY_PATH",
    "VIRTUAL_ENV",
    "CONDA_PREFIX",
    "SAGE_ROOT",
    "SAGE_LOCAL",
    "SAGE_VENV",
];

/// Minimal allowlist for local PDF and archive parsers (`pdftoppm`, `pdftotext`, `pdftohtml`,
/// `pdfinfo`, `gunzip`).
const PDF_PARSER_ENV_ALLOWLIST: &[&str] = &[
    "PATH",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LOCALE_ARCHIVE",
    "LOCALE_ARCHIVE_2_27",
    "TZ",
    "TZDIR",
    "LD_LIBRARY_PATH",
    "DYLD_LIBRARY_PATH",
    "NIX_LD",
    "NIX_LD_LIBRARY_PATH",
    "FONTCONFIG_FILE",
    "FONTCONFIG_PATH",
    "OSFONTDIR",
];

pub(crate) const CHECK_EXTRA_ENV_ALLOWLIST: &[&str] = &[
    "HOME",
    "DOT_SAGE",
    "TMPDIR",
    "XDG_CACHE_HOME",
    "NIX_PATH",
    "NIX_PROFILES",
    "NIX_CONF_DIR",
    "NIX_REMOTE",
    "USER",
];

const LEAN_EXTRA_ENV_ALLOWLIST: &[&str] = &[
    "HOME",
    "ELAN_HOME",
    "ELAN_TOOLCHAIN",
    "LEAN_PATH",
    "LEAN_SRC_PATH",
    "LEAN_SYSROOT",
    "LAKE_HOME",
    "LAKE_CACHE_DIR",
    "CC",
    "CXX",
    "C_INCLUDE_PATH",
    "LIBRARY_PATH",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
];

const PDF_EXTRA_ENV_ALLOWLIST: &[&str] = &[
    "HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "FONTCONFIG_FILE",
    "FONTCONFIG_PATH",
    "TYPST_PACKAGE_CACHE_PATH",
    "TYPST_PACKAGE_PATH",
    "TYPST_FONT_PATHS",
    "TEXINPUTS",
    "BIBINPUTS",
    "BSTINPUTS",
    "OSFONTDIR",
];

/// Validated canonical read-only user TeX, Typst, font, and Lean/elan cache directories shared
/// between OS sandbox mounts (`bwrap`/`seatbelt`) and `PdfCompiler` / `LeanFormal` env derivation.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct CompilerCacheDirs {
    pub(crate) ro_binds: Vec<PathBuf>,
    pub(crate) texmf_home: Option<PathBuf>,
    pub(crate) typst_package_cache: Option<PathBuf>,
    pub(crate) typst_package_path: Option<PathBuf>,
    pub(crate) font_dirs: Vec<PathBuf>,
    pub(crate) elan_home: Option<PathBuf>,
    pub(crate) lake_cache_dir: Option<PathBuf>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RunnerEnvProfile {
    LabScript,
    RefereeEval,
    PdfParser,
    CheckScript,
    LeanFormal,
    PdfCompiler,
}

/// Where ephemeral writable env dirs (`TMPDIR`, `HOME`, caches) live.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SandboxEnvRoot {
    /// Host directory that must be created on disk (macOS Seatbelt or unsandboxed Lab).
    Host(PathBuf),
    /// In-sandbox tmpfs path created by `bwrap --dir` (Linux `bwrap` `/tmp/work`).
    InSandbox(PathBuf),
}

impl SandboxEnvRoot {
    pub fn path(&self) -> &Path {
        match self {
            Self::Host(p) | Self::InSandbox(p) => p,
        }
    }

    pub fn should_create_on_host(&self) -> bool {
        matches!(self, Self::Host(_))
    }
}

pub(crate) trait EnvCommandTarget {
    fn clear_env(&mut self);
    fn set_env(&mut self, key: &OsStr, val: &OsStr);
}

impl EnvCommandTarget for tokio::process::Command {
    fn clear_env(&mut self) {
        self.env_clear();
    }

    fn set_env(&mut self, key: &OsStr, val: &OsStr) {
        self.env(key, val);
    }
}

impl EnvCommandTarget for std::process::Command {
    fn clear_env(&mut self) {
        self.env_clear();
    }

    fn set_env(&mut self, key: &OsStr, val: &OsStr) {
        self.env(key, val);
    }
}

fn set_str_env(cmd: &mut impl EnvCommandTarget, key: &str, val: impl AsRef<OsStr>) {
    cmd.set_env(OsStr::new(key), val.as_ref());
}

fn ensure_subdirs(root: &SandboxEnvRoot, names: &[&str]) -> Result<()> {
    if root.should_create_on_host() {
        for sub in names {
            std::fs::create_dir_all(root.path().join(sub))?;
        }
    }
    Ok(())
}

fn append_env_paths(
    existing: Option<std::ffi::OsString>,
    extra: &[PathBuf],
) -> Option<std::ffi::OsString> {
    let mut combined: Vec<PathBuf> = existing
        .as_deref()
        .map(|v| {
            std::env::split_paths(v)
                .filter(|p| !p.as_os_str().is_empty())
                .collect()
        })
        .unwrap_or_default();
    for dir in extra {
        if !combined.contains(dir) {
            combined.push(dir.clone());
        }
    }
    if combined.is_empty() {
        return None;
    }
    std::env::join_paths(combined).ok()
}

fn apply_python_scratch_env(cmd: &mut impl EnvCommandTarget, root: &SandboxEnvRoot) -> Result<()> {
    ensure_subdirs(root, &["tmp", "home", "mpl", "cache", "dot_sage"])?;
    let p = root.path();
    set_str_env(cmd, "TMPDIR", p.join("tmp"));
    set_str_env(cmd, "HOME", p.join("home"));
    set_str_env(cmd, "DOT_SAGE", p.join("dot_sage"));
    set_str_env(cmd, "MPLCONFIGDIR", p.join("mpl"));
    set_str_env(cmd, "XDG_CACHE_HOME", p.join("cache"));
    set_str_env(cmd, "MPLBACKEND", "Agg");
    Ok(())
}

pub(crate) fn apply_scrubbed_env_target(
    cmd: &mut impl EnvCommandTarget,
    profile: RunnerEnvProfile,
    env_root: Option<&SandboxEnvRoot>,
    compiler_caches: Option<&CompilerCacheDirs>,
) -> Result<()> {
    cmd.clear_env();
    let base_allowlist = match profile {
        RunnerEnvProfile::RefereeEval => REFEREE_EVAL_ENV_ALLOWLIST,
        RunnerEnvProfile::PdfParser => PDF_PARSER_ENV_ALLOWLIST,
        RunnerEnvProfile::LabScript
        | RunnerEnvProfile::CheckScript
        | RunnerEnvProfile::LeanFormal
        | RunnerEnvProfile::PdfCompiler => LAB_ENV_ALLOWLIST,
    };
    for key in base_allowlist {
        if let Some(val) = std::env::var_os(key) {
            set_str_env(cmd, key, &val);
        }
    }
    match profile {
        RunnerEnvProfile::LabScript => {
            let root =
                env_root.ok_or_else(|| anyhow!("LabScript profile requires sandbox env_root"))?;
            apply_python_scratch_env(cmd, root)?;
            set_str_env(cmd, "PYTHONUNBUFFERED", "1");
        }
        RunnerEnvProfile::RefereeEval => {
            let root =
                env_root.ok_or_else(|| anyhow!("RefereeEval profile requires sandbox env_root"))?;
            apply_python_scratch_env(cmd, root)?;
            set_str_env(cmd, "PYTHONNOUSERSITE", "1");
            set_str_env(cmd, "PYTHONUNBUFFERED", "1");
            set_str_env(cmd, "PYTHONDONTWRITEBYTECODE", "1");
            set_str_env(cmd, "OPENBLAS_NUM_THREADS", "1");
            set_str_env(cmd, "OMP_NUM_THREADS", "1");
        }
        RunnerEnvProfile::PdfParser => {
            if let Some(root) = env_root {
                ensure_subdirs(root, &["tmp", "home", "cache"])?;
                let p = root.path();
                set_str_env(cmd, "TMPDIR", p.join("tmp"));
                set_str_env(cmd, "HOME", p.join("home"));
                set_str_env(cmd, "XDG_CACHE_HOME", p.join("cache"));
            }
        }
        RunnerEnvProfile::CheckScript => {
            for key in CHECK_EXTRA_ENV_ALLOWLIST {
                if let Some(val) = std::env::var_os(key) {
                    set_str_env(cmd, key, &val);
                }
            }
            // When sandboxed, redirect HOME/TMPDIR/caches into writable sandbox scratch so
            // fontconfig/matplotlib/Sage never hit 1 MiB `/home` ENOSPC or missing host TMPDIR.
            if let Some(root) = env_root {
                apply_python_scratch_env(cmd, root)?;
            }
        }
        RunnerEnvProfile::LeanFormal => {
            for key in CHECK_EXTRA_ENV_ALLOWLIST
                .iter()
                .chain(LEAN_EXTRA_ENV_ALLOWLIST.iter())
            {
                if let Some(val) = std::env::var_os(key) {
                    set_str_env(cmd, key, &val);
                }
            }
            // When sandboxed, redirect HOME/TMPDIR/XDG_CACHE_HOME into writable scratch while
            // pointing ELAN_HOME and LAKE_CACHE_DIR at validated canonical read-only host dirs
            // so standard `$HOME/.elan` toolchains keep working inside offline sandboxes.
            if let Some(root) = env_root {
                ensure_subdirs(root, &["tmp", "home", "cache"])?;
                let p = root.path();
                set_str_env(cmd, "TMPDIR", p.join("tmp"));
                set_str_env(cmd, "HOME", p.join("home"));
                set_str_env(cmd, "XDG_CACHE_HOME", p.join("cache"));
                if let Some(caches) = compiler_caches {
                    if std::env::var_os("ELAN_HOME")
                        .filter(|v| !v.is_empty())
                        .is_none()
                        && let Some(ref dir) = caches.elan_home
                    {
                        set_str_env(cmd, "ELAN_HOME", dir);
                    }
                    if std::env::var_os("LAKE_CACHE_DIR")
                        .filter(|v| !v.is_empty())
                        .is_none()
                        && let Some(ref dir) = caches.lake_cache_dir
                    {
                        set_str_env(cmd, "LAKE_CACHE_DIR", dir);
                    }
                }
            }
        }
        RunnerEnvProfile::PdfCompiler => {
            for key in CHECK_EXTRA_ENV_ALLOWLIST
                .iter()
                .chain(PDF_EXTRA_ENV_ALLOWLIST.iter())
            {
                if let Some(val) = std::env::var_os(key) {
                    set_str_env(cmd, key, &val);
                }
            }
            for (k, v) in std::env::vars_os() {
                if let Some(ks) = k.to_str()
                    && ks.starts_with("TEXMF")
                {
                    cmd.set_env(&k, &v);
                }
            }
            // When sandboxed, redirect writable caches (fontconfig, luaotfload, TEXMFVAR, TMPDIR)
            // into the writable sandbox scratch directory while pointing read-only TeX/Typst/font
            // search paths at the validated canonical host caches mounted into the sandbox.
            if let Some(root) = env_root {
                ensure_subdirs(root, &["tmp", "home", "cache", "texmf_var"])?;
                let p = root.path();
                set_str_env(cmd, "TMPDIR", p.join("tmp"));
                set_str_env(cmd, "HOME", p.join("home"));
                set_str_env(cmd, "XDG_CACHE_HOME", p.join("cache"));
                set_str_env(cmd, "TEXMFVAR", p.join("texmf_var"));
                set_str_env(cmd, "TEXMFCACHE", p.join("texmf_var"));
                if let Some(caches) = compiler_caches {
                    if std::env::var_os("TEXMFHOME")
                        .filter(|v| !v.is_empty())
                        .is_none()
                        && let Some(ref dir) = caches.texmf_home
                    {
                        set_str_env(cmd, "TEXMFHOME", dir);
                    }
                    if std::env::var_os("TYPST_PACKAGE_CACHE_PATH")
                        .filter(|v| !v.is_empty())
                        .is_none()
                        && let Some(ref dir) = caches.typst_package_cache
                    {
                        set_str_env(cmd, "TYPST_PACKAGE_CACHE_PATH", dir);
                    }
                    if std::env::var_os("TYPST_PACKAGE_PATH")
                        .filter(|v| !v.is_empty())
                        .is_none()
                        && let Some(ref dir) = caches.typst_package_path
                    {
                        set_str_env(cmd, "TYPST_PACKAGE_PATH", dir);
                    }
                    if !caches.font_dirs.is_empty() {
                        if let Some(val) =
                            append_env_paths(std::env::var_os("OSFONTDIR"), &caches.font_dirs)
                        {
                            set_str_env(cmd, "OSFONTDIR", &val);
                        }
                        if let Some(val) = append_env_paths(
                            std::env::var_os("TYPST_FONT_PATHS"),
                            &caches.font_dirs,
                        ) {
                            set_str_env(cmd, "TYPST_FONT_PATHS", &val);
                        }
                    }
                }
            }
        }
    }
    Ok(())
}
