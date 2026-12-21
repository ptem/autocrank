mod bwrap;
pub(crate) mod env;
mod seatbelt;

pub(crate) use env::{RunnerEnvProfile, apply_scrubbed_env};

use anyhow::Result;
use std::path::{Path, PathBuf};
use tokio::process::Command;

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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NetworkPolicy {
    Deny,
}

#[derive(Debug, Clone)]
pub struct SandboxSpec {
    pub network: NetworkPolicy,
    pub chdir: PathBuf,
    pub ro_paths: Vec<PathBuf>,
    pub rw_paths: Vec<PathBuf>,
    /// `(host_src, sandbox_dst)` read-only file binds (used by Linux `bwrap` for `/work/eval.*`).
    pub ro_file_mounts: Vec<(PathBuf, PathBuf)>,
    /// Workspace root and linked-worktree main repo checkouts to mask from read access.
    pub mask_paths: Vec<PathBuf>,
    /// Optional size-capped in-sandbox tmpfs workdir `(mount_dir, size_bytes, subdirs)` (Linux `bwrap`).
    pub work_tmpfs: Option<(PathBuf, u64, Vec<&'static str>)>,
    pub env_profile: RunnerEnvProfile,
    pub env_root: Option<PathBuf>,
}

pub struct PreparedSandboxCommand {
    pub command: Command,
    pub backend: SandboxBackend,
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

/// Build a `tokio::process::Command` wrapped in the detected OS sandbox (or direct execution when
/// `SandboxBackend::None`), applying the scrubbed `RunnerEnvProfile`.
pub fn prepare_sandboxed_command(
    spec: &SandboxSpec,
    bin: &str,
    args: &[String],
) -> Result<PreparedSandboxCommand> {
    let backend = detect_backend();
    let mut command = match backend {
        SandboxBackend::Bwrap => {
            #[cfg(target_os = "linux")]
            {
                let use_size = bwrap::detect_bwrap_support() == bwrap::BwrapSupport::WithSize;
                let bwrap_args = bwrap::build_bwrap_args(spec, bin, args, use_size);
                let mut c = Command::new("bwrap");
                c.args(&bwrap_args);
                c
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
                let tc_binds = bwrap::collect_toolchain_ro_binds(
                    bin,
                    &spec.mask_paths,
                    bwrap::ToolchainScope::SeatbeltNonSystem,
                );
                let sbpl =
                    seatbelt::build_seatbelt_profile(spec, home_canon.as_deref(), &tc_binds)?;
                let mut c = Command::new("/usr/bin/sandbox-exec");
                c.arg("-p")
                    .arg(&sbpl)
                    .arg("--")
                    .arg(bin)
                    .args(args)
                    .current_dir(&spec.chdir);
                c
            }
            #[cfg(not(target_os = "macos"))]
            {
                unreachable!("Seatbelt backend is only detected on macOS")
            }
        }
        SandboxBackend::None => {
            let mut c = Command::new(bin);
            c.args(args).current_dir(&spec.chdir);
            c
        }
    };

    apply_scrubbed_env(&mut command, spec.env_profile, spec.env_root.as_deref())?;
    Ok(PreparedSandboxCommand { command, backend })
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
            network: NetworkPolicy::Deny,
            chdir: PathBuf::from("/tmp/work"),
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
            env_root: Some(PathBuf::from("/tmp/work")),
        };
        let args: Vec<String> = bwrap::build_bwrap_args(
            &spec,
            py.to_str().unwrap(),
            &["/tmp/work/eval.py".into()],
            true,
        )
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();

        assert!(args.contains(&"--unshare-net".to_string()));
        assert!(args.contains(&"--cap-drop".to_string()));
        // Every `--tmpfs` must be immediately preceded by `--size <bytes>` when `use_size = true`.
        for (idx, a) in args.iter().enumerate() {
            if a == "--tmpfs" {
                assert!(
                    idx >= 2 && args[idx - 2] == "--size",
                    "missing --size before --tmpfs at {idx}: {args:?}"
                );
            }
        }
        // Venv prefix (not just bin/) is bound RO so pyvenv.cfg and lib/ remain accessible.
        let venv_s = venv.canonicalize().unwrap().to_string_lossy().into_owned();
        assert!(
            args.windows(3)
                .any(|w| w[0] == "--ro-bind" && w[1] == venv_s && w[2] == venv_s),
            "expected venv prefix RO bind `{venv_s}` in {args:?}"
        );
        // Workspace root itself must never be RO-bound.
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

        // Linked worktree `commondir` (`../..`) must resolve to main repo root, not `.git/worktrees`.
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

        // SeatbeltNonSystem collects non-system toolchain prefixes while still blocking workspace ancestors.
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
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&run_tmp).unwrap();

        let spec = SandboxSpec {
            network: NetworkPolicy::Deny,
            chdir: run_tmp.clone(),
            ro_paths: Vec::new(),
            rw_paths: vec![run_tmp.clone()],
            ro_file_mounts: Vec::new(),
            mask_paths: vec![ws.clone()],
            work_tmpfs: None,
            env_profile: RunnerEnvProfile::RefereeEval,
            env_root: Some(run_tmp.clone()),
        };
        let prof =
            seatbelt::build_seatbelt_profile(&spec, Some(Path::new("/Users/alice")), &[]).unwrap();
        assert!(prof.contains("(deny default)"));
        assert!(prof.contains("(allow process-fork)"));
        assert!(prof.contains("(allow file-map-executable)"));
        assert!(prof.contains("(allow file-read-metadata)"));
        assert!(prof.contains("(allow signal (target same-sandbox))"));
        assert!(prof.contains("\"/private/var/db\""));
        assert!(prof.contains("my \\\"repo\\\""));
        assert!(!prof.contains("(allow network*)"));

        let deny_ws_pos = prof.find("(deny file-read*").unwrap();
        let allow_rw_pos = prof.find("(allow file-read* file-write*").unwrap();
        assert!(
            deny_ws_pos < allow_rw_pos,
            "denies must precede targeted rw allows under SBPL last-match-wins"
        );
    }

    #[test]
    fn seatbelt_rejects_control_chars_in_path() {
        let bad = Path::new("/tmp/bad\npath");
        assert!(seatbelt::escape_sbpl_path(bad).is_err());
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
            network: NetworkPolicy::Deny,
            chdir: work.canonicalize().unwrap(),
            ro_paths: Vec::new(),
            rw_paths: vec![work.canonicalize().unwrap()],
            ro_file_mounts: Vec::new(),
            mask_paths: vec![masked.canonicalize().unwrap()],
            work_tmpfs: None,
            env_profile: RunnerEnvProfile::RefereeEval,
            env_root: Some(work.canonicalize().unwrap()),
        };
        let home_canon = std::env::var_os("HOME")
            .map(PathBuf::from)
            .and_then(|p| p.canonicalize().ok());
        let sbpl = seatbelt::build_seatbelt_profile(&spec, home_canon.as_deref(), &[]).unwrap();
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
}
