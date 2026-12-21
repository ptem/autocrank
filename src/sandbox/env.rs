use anyhow::{Result, anyhow};
use std::path::Path;
use tokio::process::Command;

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
    CheckScript,
    LeanFormal,
    PdfCompiler,
}

/// Clear the subprocess environment and forward only profile-appropriate non-secret toolchain
/// variables, scrubbing API keys, tokens, and agent sockets from all checks, evals, Lean builds,
/// and compilers.
pub(crate) fn apply_scrubbed_env(
    cmd: &mut Command,
    profile: RunnerEnvProfile,
    ephemeral_tmp: Option<&Path>,
) -> Result<()> {
    cmd.env_clear();
    let base_allowlist = if profile == RunnerEnvProfile::RefereeEval {
        REFEREE_EVAL_ENV_ALLOWLIST
    } else {
        LAB_ENV_ALLOWLIST
    };
    for key in base_allowlist {
        if let Some(val) = std::env::var_os(key) {
            cmd.env(key, val);
        }
    }
    match profile {
        RunnerEnvProfile::LabScript => {
            let run_tmp_canon =
                ephemeral_tmp.ok_or_else(|| anyhow!("LabScript profile requires ephemeral_tmp"))?;
            let tmp_dir = run_tmp_canon.join("tmp");
            let home_dir = run_tmp_canon.join("home");
            let mpl_dir = run_tmp_canon.join("mpl");
            let cache_dir = run_tmp_canon.join("cache");
            let sage_dir = run_tmp_canon.join("dot_sage");
            for d in [&tmp_dir, &home_dir, &mpl_dir, &cache_dir, &sage_dir] {
                std::fs::create_dir_all(d)?;
            }
            cmd.env("TMPDIR", &tmp_dir)
                .env("HOME", &home_dir)
                .env("DOT_SAGE", &sage_dir)
                .env("MPLCONFIGDIR", &mpl_dir)
                .env("XDG_CACHE_HOME", &cache_dir)
                .env("PYTHONUNBUFFERED", "1")
                .env("MPLBACKEND", "Agg");
        }
        RunnerEnvProfile::RefereeEval => {
            // Note: on Linux `bwrap`, `env_root` is an in-sandbox tmpfs path (e.g. `/work`)
            // whose subdirs are created via `bwrap --dir`; on macOS Seatbelt it is a host TempDir
            // created by the caller before invoking `apply_scrubbed_env`.
            let env_root =
                ephemeral_tmp.ok_or_else(|| anyhow!("RefereeEval profile requires env_root"))?;
            cmd.env("TMPDIR", env_root.join("tmp"))
                .env("HOME", env_root.join("home"))
                .env("DOT_SAGE", env_root.join("dot_sage"))
                .env("MPLCONFIGDIR", env_root.join("mpl"))
                .env("XDG_CACHE_HOME", env_root.join("cache"))
                .env("PYTHONNOUSERSITE", "1")
                .env("PYTHONUNBUFFERED", "1")
                .env("PYTHONDONTWRITEBYTECODE", "1")
                .env("MPLBACKEND", "Agg")
                .env("OPENBLAS_NUM_THREADS", "1")
                .env("OMP_NUM_THREADS", "1");
        }
        RunnerEnvProfile::CheckScript => {
            for key in CHECK_EXTRA_ENV_ALLOWLIST {
                if let Some(val) = std::env::var_os(key) {
                    cmd.env(key, val);
                }
            }
        }
        RunnerEnvProfile::LeanFormal => {
            for key in CHECK_EXTRA_ENV_ALLOWLIST
                .iter()
                .chain(LEAN_EXTRA_ENV_ALLOWLIST.iter())
            {
                if let Some(val) = std::env::var_os(key) {
                    cmd.env(key, val);
                }
            }
        }
        RunnerEnvProfile::PdfCompiler => {
            for key in CHECK_EXTRA_ENV_ALLOWLIST
                .iter()
                .chain(PDF_EXTRA_ENV_ALLOWLIST.iter())
            {
                if let Some(val) = std::env::var_os(key) {
                    cmd.env(key, val);
                }
            }
            for (k, v) in std::env::vars_os() {
                if let Some(ks) = k.to_str()
                    && ks.starts_with("TEXMF")
                {
                    cmd.env(k, v);
                }
            }
        }
    }
    Ok(())
}
