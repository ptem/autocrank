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
    "TYPST_FONT_PATHS",
    "TEXINPUTS",
    "BIBINPUTS",
    "BSTINPUTS",
    "OSFONTDIR",
];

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

/// Clear the subprocess environment and forward only profile-appropriate non-secret toolchain
/// variables, scrubbing API keys, tokens, and agent sockets from all checks, evals, parsers,
/// Lean builds, and compilers.
pub(crate) fn apply_scrubbed_env(
    cmd: &mut tokio::process::Command,
    profile: RunnerEnvProfile,
    ephemeral_tmp: Option<&Path>,
) -> Result<()> {
    let env_root = ephemeral_tmp.map(|p| {
        if profile == RunnerEnvProfile::RefereeEval {
            SandboxEnvRoot::InSandbox(p.to_path_buf())
        } else {
            SandboxEnvRoot::Host(p.to_path_buf())
        }
    });
    apply_scrubbed_env_target(cmd, profile, env_root.as_ref())
}

pub(crate) fn apply_scrubbed_env_target(
    cmd: &mut impl EnvCommandTarget,
    profile: RunnerEnvProfile,
    env_root: Option<&SandboxEnvRoot>,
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
            ensure_subdirs(root, &["tmp", "home", "mpl", "cache", "dot_sage"])?;
            let p = root.path();
            set_str_env(cmd, "TMPDIR", p.join("tmp"));
            set_str_env(cmd, "HOME", p.join("home"));
            set_str_env(cmd, "DOT_SAGE", p.join("dot_sage"));
            set_str_env(cmd, "MPLCONFIGDIR", p.join("mpl"));
            set_str_env(cmd, "XDG_CACHE_HOME", p.join("cache"));
            set_str_env(cmd, "PYTHONUNBUFFERED", "1");
            set_str_env(cmd, "MPLBACKEND", "Agg");
        }
        RunnerEnvProfile::RefereeEval => {
            let root =
                env_root.ok_or_else(|| anyhow!("RefereeEval profile requires sandbox env_root"))?;
            ensure_subdirs(root, &["tmp", "home", "mpl", "cache", "dot_sage"])?;
            let p = root.path();
            set_str_env(cmd, "TMPDIR", p.join("tmp"));
            set_str_env(cmd, "HOME", p.join("home"));
            set_str_env(cmd, "DOT_SAGE", p.join("dot_sage"));
            set_str_env(cmd, "MPLCONFIGDIR", p.join("mpl"));
            set_str_env(cmd, "XDG_CACHE_HOME", p.join("cache"));
            set_str_env(cmd, "PYTHONNOUSERSITE", "1");
            set_str_env(cmd, "PYTHONUNBUFFERED", "1");
            set_str_env(cmd, "PYTHONDONTWRITEBYTECODE", "1");
            set_str_env(cmd, "MPLBACKEND", "Agg");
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
                ensure_subdirs(root, &["tmp", "home", "mpl", "cache", "dot_sage"])?;
                let p = root.path();
                set_str_env(cmd, "TMPDIR", p.join("tmp"));
                set_str_env(cmd, "HOME", p.join("home"));
                set_str_env(cmd, "DOT_SAGE", p.join("dot_sage"));
                set_str_env(cmd, "MPLCONFIGDIR", p.join("mpl"));
                set_str_env(cmd, "XDG_CACHE_HOME", p.join("cache"));
                set_str_env(cmd, "MPLBACKEND", "Agg");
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
            // into the writable sandbox scratch directory while preserving pre-cached read-only
            // user Typst/TeX trees bound separately.
            if let Some(root) = env_root {
                ensure_subdirs(root, &["tmp", "home", "cache", "texmf_var"])?;
                let p = root.path();
                set_str_env(cmd, "TMPDIR", p.join("tmp"));
                set_str_env(cmd, "HOME", p.join("home"));
                set_str_env(cmd, "XDG_CACHE_HOME", p.join("cache"));
                set_str_env(cmd, "TEXMFVAR", p.join("texmf_var"));
                set_str_env(cmd, "TEXMFCACHE", p.join("texmf_var"));
            }
        }
    }
    Ok(())
}
