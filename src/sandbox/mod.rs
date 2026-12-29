mod bwrap;
pub(crate) mod config;
pub(crate) mod env;
mod seatbelt;

#[cfg(any(target_os = "linux", target_os = "macos", test))]
pub(crate) use bwrap::collect_lean_toolchain_dirs;
pub(crate) use config::is_forbidden_extra_mount;
#[cfg(test)]
pub use config::validate_extra_path_entry;
pub use config::{
    ResolvedSandboxConfig, SandboxBackendChoice, SandboxConfigFile, SandboxOverride,
    SandboxSurface, SandboxSurfacePolicy, SandboxUnavailablePolicy, detect_env_wrapper,
    load_effective_sandbox_config, parse_extra_paths_textarea, sandbox_lab_nonzero_exit_hint,
    sandbox_nonzero_exit_hint, wrapped_command_notice,
};
pub(crate) use env::{
    CompilerCacheDirs, RunnerEnvProfile, SandboxEnvRoot, apply_scrubbed_env_target,
};

use anyhow::{Result, bail};
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SandboxBackend {
    Bwrap,
    Seatbelt,
    None,
}

impl SandboxBackend {
    pub const fn label(self) -> &'static str {
        match self {
            Self::Bwrap => "bwrap",
            Self::Seatbelt => "seatbelt",
            Self::None => "none",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::Bwrap => "Linux bubblewrap",
            Self::Seatbelt => "macOS Seatbelt",
            Self::None => "Unavailable",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkPolicy {
    Deny,
    AllowAll,
}

#[derive(Debug, Clone)]
pub struct SandboxSpec {
    pub surface: SandboxSurface,
    pub network: NetworkPolicy,
    pub chdir: PathBuf,
    pub ws_root_canon: Option<PathBuf>,
    pub ro_paths: Vec<PathBuf>,
    pub rw_paths: Vec<PathBuf>,
    /// `(host_src, sandbox_dst)` read-only file binds (used by Linux `bwrap` for `/tmp/work/eval.*`).
    pub ro_file_mounts: Vec<(PathBuf, PathBuf)>,
    /// Workspace root and linked-worktree main repo checkouts to mask from read access.
    pub mask_paths: Vec<PathBuf>,
    /// Optional size-capped in-sandbox tmpfs workdir `(mount_dir, size_bytes, subdirs)` (Linux `bwrap`).
    pub work_tmpfs: Option<(PathBuf, u64, Vec<&'static str>)>,
    pub env_profile: RunnerEnvProfile,
    pub env_root: Option<SandboxEnvRoot>,
}

pub struct PreparedSandboxCommand {
    pub command: tokio::process::Command,
    pub backend: SandboxBackend,
    pub allow_network: bool,
    pub notices: Vec<String>,
}

/// Detect the active OS process sandbox backend (`bwrap` on Linux, `sandbox-exec` on macOS, or `None`).
pub fn detect_backend() -> SandboxBackend {
    if bwrap::detect_bwrap_support() != bwrap::BwrapSupport::Unavailable {
        SandboxBackend::Bwrap
    } else if seatbelt::seatbelt_available() {
        SandboxBackend::Seatbelt
    } else {
        SandboxBackend::None
    }
}

/// True when an OS-enforced process sandbox (`bwrap` on Linux or Seatbelt on macOS) is available.
#[cfg(test)]
pub fn is_sandbox_available() -> bool {
    detect_backend() != SandboxBackend::None
}

/// Resolve the active backend honoring user `SandboxBackendChoice` and host availability.
pub fn resolve_backend(choice: SandboxBackendChoice) -> SandboxBackend {
    match choice {
        SandboxBackendChoice::Off => SandboxBackend::None,
        SandboxBackendChoice::Auto => detect_backend(),
        SandboxBackendChoice::Bwrap => {
            if bwrap::detect_bwrap_support() != bwrap::BwrapSupport::Unavailable {
                SandboxBackend::Bwrap
            } else {
                SandboxBackend::None
            }
        }
        SandboxBackendChoice::Seatbelt => {
            if seatbelt::seatbelt_available() {
                SandboxBackend::Seatbelt
            } else {
                SandboxBackend::None
            }
        }
    }
}

/// Collect canonical paths to mask for blind isolation: `ws_root_canon` plus the main repo checkout
/// when `ws_root_canon` is a linked Git worktree (so `cook`/`swarm` blind referees cannot read
/// `<main_repo>/.evidence/`, `cards/`, or `dead_end` cards).
pub fn collect_workspace_mask_paths(ws_root_canon: &Path) -> Vec<PathBuf> {
    let mut out = vec![ws_root_canon.to_path_buf()];
    if let Some(git_dirs) = crate::git::resolve_git_dirs(ws_root_canon)
        && let Ok(common_canon) = git_dirs.common_dir.canonicalize()
    {
        // Canonicalize `common_dir` BEFORE calling `.parent()` because linked worktree `commondir`
        // files contain `../..`, where lexical `.parent()` resolves to `.git/worktrees` instead of
        // the main checkout root.
        let main_target = if common_canon.file_name() == Some(std::ffi::OsStr::new(".git")) {
            common_canon
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or(common_canon)
        } else {
            common_canon
        };
        if !out.contains(&main_target) {
            out.push(main_target);
        }
    }
    out
}

/// Resolve whether Lab script execution is permitted on this host and what posture it will use.
pub fn resolve_lab_sandbox_posture(
    cfg: &ResolvedSandboxConfig,
) -> Result<(SandboxBackend, NetworkPolicy)> {
    if cfg.backend == SandboxBackendChoice::Off || cfg.lab_scripts == SandboxSurfacePolicy::Off {
        return Ok((SandboxBackend::None, NetworkPolicy::AllowAll));
    }
    let backend = resolve_backend(cfg.backend);
    let net = match cfg.lab_scripts {
        SandboxSurfacePolicy::Network => NetworkPolicy::AllowAll,
        SandboxSurfacePolicy::Strict | SandboxSurfacePolicy::Off => NetworkPolicy::Deny,
    };
    if backend == SandboxBackend::None
        && cfg.should_fail_closed_when_unavailable(SandboxSurface::LabScripts)
    {
        bail!(
            "OS sandboxing is unavailable on this host, so Lab scripts are blocked by default. Install bubblewrap on Linux or adjust fallback behavior in Settings -> Sandbox."
        );
    }
    Ok((backend, net))
}

struct SandboxInvocation {
    program: OsString,
    args: Vec<OsString>,
    chdir: Option<PathBuf>,
    backend: SandboxBackend,
    allow_network: bool,
    env_profile: RunnerEnvProfile,
    env_root: Option<SandboxEnvRoot>,
    compiler_caches: Option<CompilerCacheDirs>,
    notices: Vec<String>,
}

fn resolve_effective_surface_policy(
    surface: SandboxSurface,
    cfg: &ResolvedSandboxConfig,
    override_mode: SandboxOverride,
) -> SandboxSurfacePolicy {
    match surface {
        SandboxSurface::RefereeEval | SandboxSurface::WorkerCheck => SandboxSurfacePolicy::Strict,
        SandboxSurface::PdfParsers => match override_mode {
            SandboxOverride::NoSandbox => SandboxSurfacePolicy::Off,
            SandboxOverride::Default => match cfg.surface_policy(surface) {
                SandboxSurfacePolicy::Off => SandboxSurfacePolicy::Off,
                SandboxSurfacePolicy::Strict | SandboxSurfacePolicy::Network => {
                    SandboxSurfacePolicy::Strict
                }
            },
            SandboxOverride::Strict | SandboxOverride::AllowNetwork => SandboxSurfacePolicy::Strict,
        },
        SandboxSurface::LabScripts | SandboxSurface::PdfCompilers | SandboxSurface::Checks => {
            match override_mode {
                SandboxOverride::Default => cfg.surface_policy(surface),
                SandboxOverride::Strict => SandboxSurfacePolicy::Strict,
                SandboxOverride::AllowNetwork => SandboxSurfacePolicy::Network,
                SandboxOverride::NoSandbox => SandboxSurfacePolicy::Off,
            }
        }
    }
}

fn build_unsandboxed_invocation(
    spec: &SandboxSpec,
    bin: &str,
    args: &[String],
    notices: Vec<String>,
) -> SandboxInvocation {
    // When running unsandboxed, keep host env for CheckScript / PdfCompiler (only preserve
    // ephemeral env_root for LabScript / RefereeEval / PdfParser where required).
    let env_root = match spec.env_profile {
        RunnerEnvProfile::LabScript | RunnerEnvProfile::RefereeEval => spec.env_root.clone(),
        RunnerEnvProfile::PdfParser
        | RunnerEnvProfile::CheckScript
        | RunnerEnvProfile::LeanFormal
        | RunnerEnvProfile::PdfCompiler => None,
    };
    SandboxInvocation {
        program: OsString::from(bin),
        args: args.iter().map(OsString::from).collect(),
        chdir: Some(spec.chdir.clone()),
        backend: SandboxBackend::None,
        allow_network: true,
        env_profile: spec.env_profile,
        env_root,
        compiler_caches: None,
        notices,
    }
}

fn resolve_sandbox_invocation(
    spec: &SandboxSpec,
    cfg: &ResolvedSandboxConfig,
    override_mode: SandboxOverride,
    bin: &str,
    args: &[String],
) -> Result<SandboxInvocation> {
    let mut notices = Vec::new();
    let surf_policy = resolve_effective_surface_policy(spec.surface, cfg, override_mode);

    let always_strict_surface = match spec.surface {
        SandboxSurface::RefereeEval | SandboxSurface::WorkerCheck => true,
        SandboxSurface::LabScripts
        | SandboxSurface::PdfParsers
        | SandboxSurface::PdfCompilers
        | SandboxSurface::Checks => false,
    };
    if !always_strict_surface {
        if override_mode == SandboxOverride::NoSandbox {
            notices.push("Sandbox bypassed via --sandbox off for this run.".to_string());
            return Ok(build_unsandboxed_invocation(spec, bin, args, notices));
        }
        if cfg.backend == SandboxBackendChoice::Off || surf_policy == SandboxSurfacePolicy::Off {
            return Ok(build_unsandboxed_invocation(spec, bin, args, notices));
        }
    }

    // Known environment wrappers (`nix develop`, `direnv`, `uv run`, `conda run`) fail inside
    // an isolated sandbox; bypass cleanly with a plain-English notice unless `Block all` or
    // `--sandbox strict` is explicitly requested (never bypassed for `WorkerCheck` or `RefereeEval`).
    if matches!(
        spec.surface,
        SandboxSurface::Checks | SandboxSurface::PdfCompilers
    ) && let Some(wrapper) = detect_env_wrapper(bin, args)
    {
        let msg = wrapped_command_notice(&wrapper);
        if cfg.on_unavailable == SandboxUnavailablePolicy::FailClosed
            || override_mode == SandboxOverride::Strict
        {
            bail!("{msg}");
        }
        notices.push(msg);
        return Ok(build_unsandboxed_invocation(spec, bin, args, notices));
    }

    let backend_choice = if always_strict_surface {
        SandboxBackendChoice::Auto
    } else {
        cfg.backend
    };
    let backend = resolve_backend(backend_choice);
    if backend == SandboxBackend::None {
        if cfg.should_fail_closed_when_unavailable(spec.surface) {
            bail!(
                "OS sandboxing is unavailable on this host, so {} cannot run. Install bubblewrap on Linux or adjust fallback behavior in Settings -> Sandbox.",
                spec.surface.label()
            );
        }
        notices.push(format!(
            "OS sandboxing is unavailable on this host; running {} unsandboxed.",
            spec.surface.label()
        ));
        return Ok(build_unsandboxed_invocation(spec, bin, args, notices));
    }

    let network = match surf_policy {
        SandboxSurfacePolicy::Network => NetworkPolicy::AllowAll,
        SandboxSurfacePolicy::Strict | SandboxSurfacePolicy::Off => spec.network,
    };
    let mut eff_spec = spec.clone();
    eff_spec.network = network;

    let mut extra_ro: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut extra_rw: Vec<(PathBuf, PathBuf)> = Vec::new();
    let compiler_caches = if spec.surface == SandboxSurface::PdfCompilers {
        let caches = bwrap::collect_compiler_cache_dirs(&spec.mask_paths);
        extra_ro.extend(caches.ro_binds.iter().map(|p| (p.clone(), p.clone())));
        Some(caches)
    } else if spec.env_profile == RunnerEnvProfile::LeanFormal {
        let caches = bwrap::collect_lean_toolchain_dirs(&spec.mask_paths);
        extra_ro.extend(caches.ro_binds.iter().map(|p| (p.clone(), p.clone())));
        Some(caches)
    } else {
        None
    };
    if spec.surface.allows_extra_paths() && !cfg.extra_ro_paths.is_empty() {
        let (paths, warns) = config::resolve_validated_extra_paths(
            &cfg.extra_ro_paths,
            &spec.mask_paths,
            spec.ws_root_canon.as_deref(),
            false,
        );
        extra_ro.extend(paths);
        notices.extend(warns);
    }
    if spec.surface.allows_extra_rw_paths() && !cfg.extra_rw_paths.is_empty() {
        let (paths, warns) = config::resolve_validated_extra_paths(
            &cfg.extra_rw_paths,
            &spec.mask_paths,
            spec.ws_root_canon.as_deref(),
            true,
        );
        extra_rw.extend(paths);
        notices.extend(warns);
    }

    let (program, cmd_args, chdir) = match backend {
        SandboxBackend::Bwrap => {
            #[cfg(target_os = "linux")]
            {
                let use_size = bwrap::detect_bwrap_support() == bwrap::BwrapSupport::WithSize;
                let bwrap_args =
                    bwrap::build_bwrap_args(&eff_spec, &extra_ro, &extra_rw, bin, args, use_size);
                (OsString::from("bwrap"), bwrap_args, None)
            }
            #[cfg(not(target_os = "linux"))]
            {
                unreachable!("Bwrap backend is only detected on Linux")
            }
        }
        SandboxBackend::Seatbelt => {
            #[cfg(target_os = "macos")]
            {
                let home_canon = std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .and_then(|p| p.canonicalize().ok());
                let config_root_canon = crate::fsutil::autocrank_config_root()
                    .map(|p| p.canonicalize().unwrap_or_else(|_| p.clone()));
                let tc_binds = bwrap::collect_toolchain_ro_binds(
                    bin,
                    &eff_spec.mask_paths,
                    bwrap::ToolchainScope::SeatbeltNonSystem,
                );
                let sbpl = seatbelt::build_seatbelt_profile(
                    &eff_spec,
                    home_canon.as_deref(),
                    config_root_canon.as_deref(),
                    &tc_binds,
                    &extra_ro,
                    &extra_rw,
                )?;
                let mut sb_args: Vec<OsString> = vec![
                    OsString::from("-p"),
                    OsString::from(sbpl),
                    OsString::from("--"),
                    OsString::from(bin),
                ];
                sb_args.extend(args.iter().map(OsString::from));
                (
                    OsString::from("/usr/bin/sandbox-exec"),
                    sb_args,
                    Some(eff_spec.chdir.clone()),
                )
            }
            #[cfg(not(target_os = "macos"))]
            {
                unreachable!("Seatbelt backend is only detected on macOS")
            }
        }
        SandboxBackend::None => unreachable!(),
    };

    Ok(SandboxInvocation {
        program,
        args: cmd_args,
        chdir,
        backend,
        allow_network: network == NetworkPolicy::AllowAll,
        env_profile: eff_spec.env_profile,
        env_root: eff_spec.env_root,
        compiler_caches,
        notices,
    })
}

/// Build an async `tokio::process::Command` wrapped in the resolved OS sandbox (or direct
/// execution when disabled/bypassed), applying the scrubbed `RunnerEnvProfile`.
pub fn prepare_sandboxed_command(
    spec: &SandboxSpec,
    cfg: &ResolvedSandboxConfig,
    override_mode: SandboxOverride,
    bin: &str,
    args: &[String],
) -> Result<PreparedSandboxCommand> {
    let inv = resolve_sandbox_invocation(spec, cfg, override_mode, bin, args)?;
    let mut command = tokio::process::Command::new(&inv.program);
    command.args(&inv.args);
    if let Some(ref dir) = inv.chdir {
        command.current_dir(dir);
    }
    apply_scrubbed_env_target(
        &mut command,
        inv.env_profile,
        inv.env_root.as_ref(),
        inv.compiler_caches.as_ref(),
    )?;
    Ok(PreparedSandboxCommand {
        command,
        backend: inv.backend,
        allow_network: inv.allow_network,
        notices: inv.notices,
    })
}

pub struct PreparedStdSandboxCommand {
    pub command: std::process::Command,
    pub notices: Vec<String>,
}

/// Build a synchronous `std::process::Command` wrapped in the resolved OS sandbox (for sync
/// read-only helpers such as `pdfinfo`), preserving any sandbox bypass/fallback notices.
pub fn prepare_sandboxed_std_command(
    spec: &SandboxSpec,
    cfg: &ResolvedSandboxConfig,
    bin: &str,
    args: &[String],
) -> Result<PreparedStdSandboxCommand> {
    let inv = resolve_sandbox_invocation(spec, cfg, SandboxOverride::Default, bin, args)?;
    let mut command = std::process::Command::new(&inv.program);
    command.args(&inv.args);
    if let Some(ref dir) = inv.chdir {
        command.current_dir(dir);
    }
    apply_scrubbed_env_target(
        &mut command,
        inv.env_profile,
        inv.env_root.as_ref(),
        inv.compiler_caches.as_ref(),
    )?;
    Ok(PreparedStdSandboxCommand {
        command,
        notices: inv.notices,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bwrap_args_mask_workspace_before_venv_and_cap_all_tmpfs() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("opt_ws");
        let venv = ws.join(".venv");
        let venv_bin = venv.join("bin");
        std::fs::create_dir_all(&venv_bin).unwrap();
        std::fs::write(venv.join("pyvenv.cfg"), "home = /usr/bin\n").unwrap();
        let py = venv_bin.join("python3");
        std::fs::write(&py, "#!/bin/sh\n").unwrap();
        let script = tmp.path().join("eval.py");
        std::fs::write(&script, "print(1)\n").unwrap();

        let spec = SandboxSpec {
            surface: SandboxSurface::RefereeEval,
            network: NetworkPolicy::Deny,
            chdir: PathBuf::from("/tmp/work"),
            ws_root_canon: Some(ws.canonicalize().unwrap()),
            ro_paths: Vec::new(),
            rw_paths: Vec::new(),
            ro_file_mounts: vec![(script.clone(), PathBuf::from("/tmp/work/eval.py"))],
            mask_paths: vec![ws.clone()],
            work_tmpfs: Some((
                PathBuf::from("/tmp/work"),
                64 * 1024 * 1024,
                vec!["tmp", "home", "dot_sage", "mpl", "cache"],
            )),
            env_profile: RunnerEnvProfile::RefereeEval,
            env_root: Some(SandboxEnvRoot::InSandbox(PathBuf::from("/tmp/work"))),
        };
        let args: Vec<String> = bwrap::build_bwrap_args(
            &spec,
            &[],
            &[],
            py.to_str().unwrap(),
            &["/tmp/work/eval.py".into()],
            true,
        )
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();

        assert!(args.contains(&"--unshare-net".to_string()));
        assert!(args.contains(&"--cap-drop".to_string()));
        for (idx, a) in args.iter().enumerate() {
            if a == "--tmpfs" {
                assert!(
                    idx >= 2 && args[idx - 2] == "--size",
                    "missing --size before --tmpfs at {idx}: {args:?}"
                );
            }
        }
        let venv_s = venv.canonicalize().unwrap().to_string_lossy().into_owned();
        assert!(
            args.windows(3)
                .any(|w| w[0] == "--ro-bind" && w[1] == venv_s && w[2] == venv_s),
            "expected venv prefix RO bind `{venv_s}` in {args:?}"
        );
        let ws_s = ws.canonicalize().unwrap().to_string_lossy().into_owned();
        assert!(
            !args
                .windows(3)
                .any(|w| w[0] == "--ro-bind" && (w[1] == ws_s || w[2] == ws_s)),
            "workspace root must never be RO-bound in blind eval: {args:?}"
        );
    }

    #[test]
    fn bwrap_refuses_arbitrary_workspace_script_dir_and_ancestor_unmask() {
        let tmp = tempfile::tempdir().unwrap();
        let dev = tmp.path().join("dev");
        let ws = dev.join("repo");
        let scripts = ws.join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        let custom_sh = scripts.join("py.sh");
        std::fs::write(&custom_sh, "#!/bin/sh\n").unwrap();
        let ancestor_py = dev.join("python3");
        std::fs::write(&ancestor_py, "#!/bin/sh\n").unwrap();

        let ws_canon = ws.canonicalize().unwrap();
        let binds = bwrap::collect_toolchain_ro_binds(
            custom_sh.to_str().unwrap(),
            std::slice::from_ref(&ws_canon),
            bwrap::ToolchainScope::BwrapMaskedTrees,
        );
        assert!(
            binds.is_empty(),
            "arbitrary workspace scripts dir must never be RO-bound: {binds:?}"
        );

        let ancestor_binds = bwrap::collect_toolchain_ro_binds(
            ancestor_py.to_str().unwrap(),
            std::slice::from_ref(&ws_canon),
            bwrap::ToolchainScope::BwrapMaskedTrees,
        );
        assert!(
            ancestor_binds.is_empty(),
            "ancestor directory of masked workspace must never be RO-bound: {ancestor_binds:?}"
        );

        let main_repo = tmp.path().join("main-repo");
        let wt_git = main_repo.join(".git/worktrees/wt1");
        let wt_dir = tmp.path().join("wt1-checkout");
        std::fs::create_dir_all(&wt_git).unwrap();
        std::fs::create_dir_all(&wt_dir).unwrap();
        std::fs::write(wt_git.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            wt_dir.join(".git"),
            format!("gitdir: {}\n", wt_git.display()),
        )
        .unwrap();
        let wt_canon = wt_dir.canonicalize().unwrap();
        let main_canon = main_repo.canonicalize().unwrap();
        let masks = collect_workspace_mask_paths(&wt_canon);
        assert!(
            masks.contains(&main_canon),
            "expected main repo `{}` in masks {masks:?}",
            main_canon.display()
        );

        let sb_venv = tmp.path().join("custom_sage_env");
        std::fs::create_dir_all(sb_venv.join("bin")).unwrap();
        std::fs::write(sb_venv.join("pyvenv.cfg"), "home = /usr/bin\n").unwrap();
        let sb_py = sb_venv.join("bin/python3");
        std::fs::write(&sb_py, "#!/bin/sh\n").unwrap();
        let sb_binds = bwrap::collect_toolchain_ro_binds(
            sb_py.to_str().unwrap(),
            std::slice::from_ref(&ws_canon),
            bwrap::ToolchainScope::SeatbeltNonSystem,
        );
        let sb_venv_canon = sb_venv.canonicalize().unwrap();
        assert!(
            sb_binds.contains(&sb_venv_canon),
            "SeatbeltNonSystem must include non-system venv prefix: {sb_binds:?}"
        );
        let sb_anc_binds = bwrap::collect_toolchain_ro_binds(
            ancestor_py.to_str().unwrap(),
            std::slice::from_ref(&ws_canon),
            bwrap::ToolchainScope::SeatbeltNonSystem,
        );
        assert!(
            sb_anc_binds.is_empty(),
            "SeatbeltNonSystem must still reject workspace ancestor dir: {sb_anc_binds:?}"
        );
    }

    #[test]
    fn seatbelt_profile_escapes_paths_and_orders_denies_before_rw_allows() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("my \"repo\"");
        let run_tmp = tmp.path().join("run_tmp");
        let extra_ro_file = tmp.path().join("single.pdf");
        let extra_rw_dir = tmp.path().join("extra_out");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&run_tmp).unwrap();
        std::fs::create_dir_all(&extra_rw_dir).unwrap();
        std::fs::write(&extra_ro_file, "%PDF-1.4\n").unwrap();

        let spec = SandboxSpec {
            surface: SandboxSurface::RefereeEval,
            network: NetworkPolicy::Deny,
            chdir: run_tmp.clone(),
            ws_root_canon: Some(ws.canonicalize().unwrap()),
            ro_paths: vec![extra_ro_file.clone()],
            rw_paths: vec![run_tmp.clone()],
            ro_file_mounts: Vec::new(),
            mask_paths: vec![ws.clone()],
            work_tmpfs: None,
            env_profile: RunnerEnvProfile::RefereeEval,
            env_root: Some(SandboxEnvRoot::Host(run_tmp.clone())),
        };
        let prof = seatbelt::build_seatbelt_profile(
            &spec,
            Some(Path::new("/Users/alice")),
            Some(Path::new("/opt/autocrank-cfg")),
            &[],
            &[],
            &[(extra_rw_dir.clone(), extra_rw_dir.clone())],
        )
        .unwrap();
        assert!(prof.contains("(deny default)"));
        assert!(prof.contains("(allow process-fork)"));
        assert!(prof.contains("(allow file-map-executable)"));
        assert!(prof.contains("(allow file-read-metadata)"));
        assert!(prof.contains("(allow signal (target same-sandbox))"));
        assert!(prof.contains("\"/private/var/db\""));
        assert!(prof.contains("\"/opt/autocrank-cfg\""));
        assert!(prof.contains("my \\\"repo\\\""));
        assert!(!prof.contains("(allow network*)"));
        assert!(
            prof.contains("(allow file-read* (literal \""),
            "single-file ro_path must emit (literal ...): {prof}"
        );

        let deny_ws_pos = prof.find("(deny file-read*").unwrap();
        let extra_rw_pos = prof
            .find(&format!(
                "(allow file-read* file-write* (subpath \"{}\"))",
                extra_rw_dir.canonicalize().unwrap().display()
            ))
            .unwrap();
        let app_rw_pos = prof
            .find(&format!(
                "(allow file-read* file-write* (subpath \"{}\"))",
                run_tmp.canonicalize().unwrap().display()
            ))
            .unwrap();
        assert!(
            extra_rw_pos < deny_ws_pos && deny_ws_pos < app_rw_pos,
            "extra_rw must precede secret/mask denies while app-owned rw follows denies"
        );

        let mut net_spec = spec;
        net_spec.network = NetworkPolicy::AllowAll;
        let net_prof = seatbelt::build_seatbelt_profile(
            &net_spec,
            Some(Path::new("/Users/alice")),
            None,
            &[],
            &[],
            &[],
        )
        .unwrap();
        assert!(net_prof.contains("(allow network*)"));
    }

    #[test]
    fn seatbelt_rejects_control_chars_in_path() {
        let bad = Path::new("/tmp/bad\npath");
        assert!(seatbelt::escape_sbpl_path(bad).is_err());
    }

    #[test]
    fn sandbox_config_resolution_validation_and_wrapper_detection() {
        // Legacy allow_unsandboxed_lab_scripts maps ONLY to Lab fallback, never disables surface.
        let eff = ResolvedSandboxConfig::resolve(None, Some(true), None, None);
        assert_eq!(eff.lab_scripts, SandboxSurfacePolicy::Strict);
        assert!(!eff.should_fail_closed_when_unavailable(SandboxSurface::LabScripts));
        assert!(eff.should_fail_closed_when_unavailable(SandboxSurface::RefereeEval));

        // Repo explicit `on_unavailable = FailClosed` overrides global legacy bool.
        let repo_strict = SandboxConfigFile::fail_closed_sentinel();
        let eff_strict = ResolvedSandboxConfig::resolve(
            Some(&SandboxConfigFile {
                backend: Some(SandboxBackendChoice::Off),
                extra_rw_paths: Some(vec!["/data".into()]),
                ..Default::default()
            }),
            Some(true),
            Some(&repo_strict),
            Some(false),
        );
        assert_eq!(eff_strict.backend, SandboxBackendChoice::Auto);
        assert!(eff_strict.should_fail_closed_when_unavailable(SandboxSurface::Checks));
        assert!(eff_strict.extra_rw_paths.is_empty());

        // Path validation rejects relative, broad roots, and control chars.
        assert!(validate_extra_path_entry("/").is_err());
        assert!(validate_extra_path_entry("~").is_err());
        assert!(validate_extra_path_entry("relative/dir").is_err());
        assert!(validate_extra_path_entry("/tmp/bad\nline").is_err());
        assert_eq!(
            validate_extra_path_entry("~/datasets/").unwrap(),
            "~/datasets"
        );

        // Forbidden extra mount rejects `$HOME/.ssh`, `/etc`, and `<ws>/.evidence` on RW.
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("ws");
        std::fs::create_dir_all(ws.join(".evidence")).unwrap();
        let ws_canon = ws.canonicalize().unwrap();
        let ev_canon = ws_canon.join(".evidence");
        assert!(config::is_forbidden_extra_mount(
            &ev_canon,
            None,
            None,
            &[],
            Some(&ws_canon),
            true
        ));
        assert!(config::is_forbidden_extra_mount(
            Path::new("/etc"),
            None,
            None,
            &[],
            None,
            false
        ));

        // Wrapper detection catches nix develop, direnv, uv run, conda run.
        assert_eq!(
            detect_env_wrapper("nix", &["develop".into(), "--command".into()]),
            Some("nix develop".to_string())
        );
        assert_eq!(
            detect_env_wrapper("direnv", &["exec".into(), ".".into()]),
            Some("direnv".to_string())
        );
        assert_eq!(
            detect_env_wrapper("uv", &["run".into(), "python3".into()]),
            Some("uv run".to_string())
        );
        assert_eq!(detect_env_wrapper("python3", &["check.py".into()]), None);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn seatbelt_live_smoke_runs_sh_and_blocks_masked_file() {
        use std::os::unix::process::ExitStatusExt;
        if detect_backend() != SandboxBackend::Seatbelt {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let masked = tmp.path().join("masked_ws");
        let work = tmp.path().join("work");
        std::fs::create_dir_all(&masked).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        let secret = masked.join("secret.txt");
        std::fs::write(&secret, "CANARY").unwrap();
        let secret_canon = secret.canonicalize().unwrap();
        let spec = SandboxSpec {
            surface: SandboxSurface::RefereeEval,
            network: NetworkPolicy::Deny,
            chdir: work.canonicalize().unwrap(),
            ws_root_canon: Some(masked.canonicalize().unwrap()),
            ro_paths: Vec::new(),
            rw_paths: vec![work.canonicalize().unwrap()],
            ro_file_mounts: Vec::new(),
            mask_paths: vec![masked.canonicalize().unwrap()],
            work_tmpfs: None,
            env_profile: RunnerEnvProfile::RefereeEval,
            env_root: Some(SandboxEnvRoot::Host(work.canonicalize().unwrap())),
        };
        let home_canon = std::env::var_os("HOME")
            .map(PathBuf::from)
            .and_then(|p| p.canonicalize().ok());
        let sbpl =
            seatbelt::build_seatbelt_profile(&spec, home_canon.as_deref(), None, &[], &[], &[])
                .unwrap();
        let out = std::process::Command::new("/usr/bin/sandbox-exec")
            .arg("-p")
            .arg(&sbpl)
            .arg("--")
            .arg("/bin/sh")
            .arg("-c")
            .arg(format!(
                "echo OK; if cat '{}' 2>/dev/null; then echo LEAK; else echo MASKED; fi",
                secret_canon.display()
            ))
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "seatbelt live smoke failed: code={:?} signal={:?}\nstdout={}\nstderr={}\nsbpl:\n{}",
            out.status.code(),
            out.status.signal(),
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr),
            sbpl
        );
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(stdout.contains("OK"), "unexpected stdout: {stdout}");
        assert!(
            stdout.contains("MASKED") && !stdout.contains("CANARY"),
            "masked workspace file leaked: {stdout}"
        );
    }

    #[test]
    fn forbidden_extra_mounts_block_repo_rw_linked_worktree_git_and_generic_dot_local() {
        let tmp = tempfile::tempdir().unwrap();
        let main_repo = tmp.path().join("main");
        let wt_git = main_repo.join(".git/worktrees/wt1");
        let wt_dir = tmp.path().join("wt1");
        std::fs::create_dir_all(&wt_git).unwrap();
        std::fs::create_dir_all(main_repo.join(".evidence")).unwrap();
        std::fs::create_dir_all(main_repo.join("threads/t1")).unwrap();
        std::fs::create_dir_all(wt_dir.join("threads/t1")).unwrap();
        std::fs::write(wt_git.join("commondir"), "../..\n").unwrap();
        std::fs::write(
            wt_dir.join(".git"),
            format!("gitdir: {}\n", wt_git.display()),
        )
        .unwrap();

        let wt_canon = wt_dir.canonicalize().unwrap();
        let main_canon = main_repo.canonicalize().unwrap();
        let wt_threads = wt_canon.join("threads/t1");
        let main_git = main_canon.join(".git");
        let main_ev = main_canon.join(".evidence");
        let main_threads = main_canon.join("threads/t1");

        // RW extra mounts must block active repo internals and linked main repo.
        assert!(config::is_forbidden_extra_mount(
            &wt_threads,
            None,
            None,
            &[],
            Some(&wt_canon),
            true
        ));
        assert!(config::is_forbidden_extra_mount(
            &main_git,
            None,
            None,
            &[],
            Some(&wt_canon),
            true
        ));
        assert!(config::is_forbidden_extra_mount(
            &main_ev,
            None,
            None,
            &[],
            Some(&wt_canon),
            true
        ));
        assert!(config::is_forbidden_extra_mount(
            &main_threads,
            None,
            None,
            &[],
            Some(&wt_canon),
            true
        ));
        // RO extra mounts must also block linked-worktree `.git` and main `.evidence`.
        assert!(config::is_forbidden_extra_mount(
            &main_git,
            None,
            None,
            &[],
            Some(&wt_canon),
            false
        ));
        assert!(config::is_forbidden_extra_mount(
            &main_ev,
            None,
            None,
            &[],
            Some(&wt_canon),
            false
        ));

        // Generic `~/.local` (`bin/` + `lib/` + `share/` without toolchain markers) must NOT be wholesale RO-bound.
        let fake_local = tmp.path().join("dot_local");
        std::fs::create_dir_all(fake_local.join("bin")).unwrap();
        std::fs::create_dir_all(fake_local.join("lib")).unwrap();
        std::fs::create_dir_all(fake_local.join("share/keyrings")).unwrap();
        let fake_bin = fake_local.join("bin/tool");
        std::fs::write(&fake_bin, "#!/bin/sh\n").unwrap();
        let binds = bwrap::collect_toolchain_ro_binds(
            fake_bin.to_str().unwrap(),
            &[],
            bwrap::ToolchainScope::BwrapMaskedTrees,
        );
        let fake_local_canon = fake_local.canonicalize().unwrap();
        assert!(
            !binds.contains(&fake_local_canon) && !binds.contains(&fake_local),
            "generic ~/.local must not be wholesale RO-bound: {binds:?}"
        );

        // RefereeEval never allows NoSandbox/Off; --sandbox strict rejects env-wrapper bypass.
        let ref_spec = SandboxSpec {
            surface: SandboxSurface::RefereeEval,
            network: NetworkPolicy::Deny,
            chdir: wt_canon.clone(),
            ws_root_canon: Some(wt_canon.clone()),
            ro_paths: Vec::new(),
            rw_paths: Vec::new(),
            ro_file_mounts: Vec::new(),
            mask_paths: vec![wt_canon.clone()],
            work_tmpfs: None,
            env_profile: RunnerEnvProfile::RefereeEval,
            env_root: None,
        };
        let off_cfg = ResolvedSandboxConfig {
            backend: SandboxBackendChoice::Off,
            ..Default::default()
        };
        if detect_backend() != SandboxBackend::None {
            let inv = resolve_sandbox_invocation(
                &ref_spec,
                &off_cfg,
                SandboxOverride::NoSandbox,
                "python3",
                &[],
            )
            .unwrap();
            assert_ne!(
                inv.backend,
                SandboxBackend::None,
                "RefereeEval must ignore NoSandbox and backend=Off"
            );
        }

        let chk_spec = SandboxSpec {
            surface: SandboxSurface::Checks,
            network: NetworkPolicy::Deny,
            chdir: wt_canon.clone(),
            ws_root_canon: Some(wt_canon),
            ro_paths: Vec::new(),
            rw_paths: Vec::new(),
            ro_file_mounts: Vec::new(),
            mask_paths: Vec::new(),
            work_tmpfs: None,
            env_profile: RunnerEnvProfile::CheckScript,
            env_root: None,
        };
        assert!(
            resolve_sandbox_invocation(
                &chk_spec,
                &ResolvedSandboxConfig::default(),
                SandboxOverride::Strict,
                "nix",
                &["develop".into(), "--command".into(), "python3".into()],
            )
            .is_err(),
            "--sandbox strict must refuse env-wrapper bypass"
        );
    }

    #[test]
    fn pdf_compiler_sandbox_derives_validated_cache_envs_and_respects_masks() {
        let tmp = tempfile::tempdir().unwrap();
        let texmf = tmp.path().join("texmf");
        let typst_cache = tmp.path().join("typst_cache");
        let typst_pkg = tmp.path().join("typst_pkg");
        let fonts = tmp.path().join("fonts");
        let scratch = tmp.path().join("scratch");
        for d in [&texmf, &typst_cache, &typst_pkg, &fonts] {
            std::fs::create_dir_all(d).unwrap();
        }
        let caches = CompilerCacheDirs {
            ro_binds: vec![
                texmf.clone(),
                typst_cache.clone(),
                typst_pkg.clone(),
                fonts.clone(),
            ],
            texmf_home: Some(texmf.clone()),
            typst_package_cache: Some(typst_cache.clone()),
            typst_package_path: Some(typst_pkg.clone()),
            font_dirs: vec![fonts.clone()],
            ..Default::default()
        };
        let mut cmd = std::process::Command::new("pdflatex");
        let env_root = SandboxEnvRoot::Host(scratch.clone());
        apply_scrubbed_env_target(
            &mut cmd,
            RunnerEnvProfile::PdfCompiler,
            Some(&env_root),
            Some(&caches),
        )
        .unwrap();
        let envs: std::collections::BTreeMap<String, String> = cmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v?.to_str()?.to_string())))
            .collect();
        assert_eq!(
            envs.get("HOME").map(String::as_str),
            Some(scratch.join("home").to_str().unwrap())
        );
        assert_eq!(
            envs.get("XDG_CACHE_HOME").map(String::as_str),
            Some(scratch.join("cache").to_str().unwrap())
        );
        assert_eq!(
            envs.get("TEXMFVAR").map(String::as_str),
            Some(scratch.join("texmf_var").to_str().unwrap())
        );
        if std::env::var_os("TEXMFHOME")
            .filter(|v| !v.is_empty())
            .is_none()
        {
            assert_eq!(
                envs.get("TEXMFHOME").map(String::as_str),
                Some(texmf.to_str().unwrap())
            );
        }
        if std::env::var_os("TYPST_PACKAGE_CACHE_PATH")
            .filter(|v| !v.is_empty())
            .is_none()
        {
            assert_eq!(
                envs.get("TYPST_PACKAGE_CACHE_PATH").map(String::as_str),
                Some(typst_cache.to_str().unwrap())
            );
        }
        if std::env::var_os("TYPST_PACKAGE_PATH")
            .filter(|v| !v.is_empty())
            .is_none()
        {
            assert_eq!(
                envs.get("TYPST_PACKAGE_PATH").map(String::as_str),
                Some(typst_pkg.to_str().unwrap())
            );
        }
        assert!(
            envs.get("OSFONTDIR")
                .is_some_and(|v| std::env::split_paths(v).any(|p| p == fonts)),
            "OSFONTDIR must include mounted font dir: {envs:?}"
        );
        assert!(
            envs.get("TYPST_FONT_PATHS")
                .is_some_and(|v| std::env::split_paths(v).any(|p| p == fonts)),
            "TYPST_FONT_PATHS must include mounted font dir: {envs:?}"
        );

        // Masking a candidate cache path (or its ancestor) must exclude it from ro_binds.
        let masked_caches = bwrap::collect_compiler_cache_dirs(&[tmp.path().to_path_buf()]);
        let tmp_canon = tmp.path().canonicalize().unwrap();
        assert!(
            !masked_caches
                .ro_binds
                .iter()
                .any(|p| p == &tmp_canon || tmp_canon.starts_with(p)),
            "masked ancestor must never be RO-bound: {:?}",
            masked_caches.ro_binds
        );
    }

    #[test]
    fn bwrap_masks_custom_home_not_system_roots_and_seatbelt_restricts_mach_and_prefs() {
        // 1. System roots are never added to custom $HOME tmpfs masks.
        for sys in ["/", "/etc", "/usr", "/var", "/nix", "/opt"] {
            let masks = bwrap::custom_home_mask_paths(Some(Path::new(sys)));
            assert!(
                !masks.iter().any(|p| p == Path::new(sys)),
                "system root `{sys}` must never be tmpfs-masked as custom $HOME: {masks:?}"
            );
        }

        // 2. Non-standard `$HOME` outside `/home`/`/root`/`/tmp` (tested via `/tmp`-independent
        //    helper + standalone script inside masked custom `$HOME`).
        let tmp = tempfile::tempdir().unwrap();
        let fake_home = tmp.path().join("custom_home");
        std::fs::create_dir_all(&fake_home).unwrap();
        let exe_in_home = fake_home.join("my_runner.sh");
        std::fs::write(&exe_in_home, "#!/bin/sh\nexit 0\n").unwrap();
        let spec = SandboxSpec {
            surface: SandboxSurface::Checks,
            network: NetworkPolicy::Deny,
            chdir: PathBuf::from("/tmp/work"),
            ws_root_canon: None,
            ro_paths: Vec::new(),
            rw_paths: Vec::new(),
            ro_file_mounts: Vec::new(),
            mask_paths: Vec::new(),
            work_tmpfs: Some((PathBuf::from("/tmp/work"), 64 * 1024 * 1024, vec!["tmp"])),
            env_profile: RunnerEnvProfile::CheckScript,
            env_root: Some(SandboxEnvRoot::InSandbox(PathBuf::from("/tmp/work"))),
        };
        let args: Vec<String> = bwrap::build_bwrap_args_with_home(
            &spec,
            &[],
            &[],
            exe_in_home.to_str().unwrap(),
            &[],
            true,
            Some(&fake_home),
        )
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        let exe_canon_s = exe_in_home
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(
            args.windows(3)
                .any(|w| w[0] == "--ro-bind" && w[1] == exe_canon_s && w[2] == exe_canon_s),
            "standalone runner inside masked $HOME must be RO-bound individually: {args:?}"
        );

        // 3. macOS Seatbelt profile omits blanket mach-lookup / user-preference-read and scopes
        //    TLS/DNS mach services strictly to NetworkPolicy::AllowAll.
        let offline_sbpl =
            seatbelt::build_seatbelt_profile(&spec, Some(&fake_home), None, &[], &[], &[]).unwrap();
        assert!(
            !offline_sbpl.contains("(allow mach-lookup)\n"),
            "Seatbelt must not allow blanket mach-lookup"
        );
        assert!(
            !offline_sbpl.contains("(allow user-preference-read)\n"),
            "Seatbelt must not allow blanket user-preference-read"
        );
        assert!(
            !offline_sbpl.contains("com.apple.SecurityServer")
                && !offline_sbpl.contains("com.apple.trustd")
                && !offline_sbpl.contains("com.apple.mDNSResponder"),
            "offline Seatbelt profile must exclude Keychain/trustd/mDNSResponder"
        );
        assert!(offline_sbpl.contains("com.apple.system.logger"));
        assert!(offline_sbpl.contains("kCFPreferencesAnyApplication"));

        let mut net_spec = spec.clone();
        net_spec.network = NetworkPolicy::AllowAll;
        let online_sbpl =
            seatbelt::build_seatbelt_profile(&net_spec, Some(&fake_home), None, &[], &[], &[])
                .unwrap();
        assert!(online_sbpl.contains("com.apple.mDNSResponder"));
        assert!(online_sbpl.contains("com.apple.trustd"));
        assert!(online_sbpl.contains("com.apple.SecurityServer"));

        // 4. LeanFormal profile redirects HOME/TMPDIR/XDG_CACHE_HOME while setting ELAN_HOME
        //    and LAKE_CACHE_DIR from validated canonical host directories.
        let elan_dir = tmp.path().join("elan");
        let lake_cache = tmp.path().join("lake_cache");
        let scratch = tmp.path().join("lean_scratch");
        std::fs::create_dir_all(&elan_dir).unwrap();
        std::fs::create_dir_all(&lake_cache).unwrap();
        let lean_caches = CompilerCacheDirs {
            ro_binds: vec![elan_dir.clone(), lake_cache.clone()],
            elan_home: Some(elan_dir.clone()),
            lake_cache_dir: Some(lake_cache.clone()),
            ..Default::default()
        };
        let mut lcmd = std::process::Command::new("lean");
        let lroot = SandboxEnvRoot::Host(scratch.clone());
        apply_scrubbed_env_target(
            &mut lcmd,
            RunnerEnvProfile::LeanFormal,
            Some(&lroot),
            Some(&lean_caches),
        )
        .unwrap();
        let lenvs: std::collections::BTreeMap<String, String> = lcmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?.to_string(), v?.to_str()?.to_string())))
            .collect();
        assert_eq!(
            lenvs.get("HOME").map(String::as_str),
            Some(scratch.join("home").to_str().unwrap())
        );
        if std::env::var_os("ELAN_HOME")
            .filter(|v| !v.is_empty())
            .is_none()
        {
            assert_eq!(
                lenvs.get("ELAN_HOME").map(String::as_str),
                Some(elan_dir.to_str().unwrap())
            );
        }
        if std::env::var_os("LAKE_CACHE_DIR")
            .filter(|v| !v.is_empty())
            .is_none()
        {
            assert_eq!(
                lenvs.get("LAKE_CACHE_DIR").map(String::as_str),
                Some(lake_cache.to_str().unwrap())
            );
        }
    }

    #[test]
    fn worker_check_surface_always_fails_closed() {
        let cfg_off = ResolvedSandboxConfig::resolve(
            Some(&SandboxConfigFile {
                backend: Some(SandboxBackendChoice::Off),
                on_unavailable: Some(SandboxUnavailablePolicy::WarnAndRun),
                checks: Some(SandboxSurfacePolicy::Off),
                ..SandboxConfigFile::default()
            }),
            Some(true),
            None,
            None,
        );
        assert_eq!(
            cfg_off.surface_policy(SandboxSurface::WorkerCheck),
            SandboxSurfacePolicy::Strict
        );
        assert!(cfg_off.should_fail_closed_when_unavailable(SandboxSurface::WorkerCheck));
        assert_eq!(
            resolve_effective_surface_policy(
                SandboxSurface::WorkerCheck,
                &cfg_off,
                SandboxOverride::NoSandbox,
            ),
            SandboxSurfacePolicy::Strict
        );
        assert_eq!(
            resolve_effective_surface_policy(
                SandboxSurface::WorkerCheck,
                &cfg_off,
                SandboxOverride::AllowNetwork,
            ),
            SandboxSurfacePolicy::Strict
        );
        assert!(!SandboxSurface::WorkerCheck.allows_extra_paths());
        assert!(!SandboxSurface::WorkerCheck.allows_extra_rw_paths());
    }
}
