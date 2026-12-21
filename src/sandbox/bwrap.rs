#[cfg(any(target_os = "linux", test))]
use super::{NetworkPolicy, SandboxSpec};
#[cfg(any(target_os = "linux", test))]
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[cfg(any(target_os = "linux", test))]
const TMPFS_WORK_DEFAULT_BYTES: u64 = 64 * 1024 * 1024;
#[cfg(any(target_os = "linux", test))]
const TMPFS_SCRATCH_BYTES: u64 = 16 * 1024 * 1024;
#[cfg(any(target_os = "linux", test))]
const TMPFS_MASK_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BwrapSupport {
    Unavailable,
    #[cfg(target_os = "linux")]
    Basic,
    #[cfg(target_os = "linux")]
    WithSize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ToolchainScope {
    /// Linux `bwrap`: re-bind only toolchain prefixes hidden under masked roots (`/home`, `/root`,
    /// `/tmp`, `/var/tmp`, or masked workspace roots); `/usr`, `/nix/store`, etc. are already RO-bound.
    #[cfg(any(target_os = "linux", test))]
    BwrapMaskedTrees,
    /// macOS Seatbelt: allow non-system toolchain prefixes outside `SEATBELT_SYSTEM_RO_ROOTS`
    /// (such as `/Users/...`, `/Applications/...`, `/opt/local/...`, `/private/var/folders/...`).
    #[cfg(any(target_os = "macos", test))]
    SeatbeltNonSystem,
}

#[cfg(any(target_os = "linux", test))]
fn push_tmpfs(args: &mut Vec<OsString>, dest: &Path, size_bytes: u64, use_size: bool) {
    if use_size {
        args.push("--size".into());
        args.push(size_bytes.to_string().into());
    }
    args.push("--tmpfs".into());
    args.push(dest.as_os_str().to_os_string());
}

/// Emit hardened namespace, capability, and base filesystem mask flags for Linux `bwrap`.
#[cfg(any(target_os = "linux", test))]
pub(super) fn push_bwrap_base_args(
    args: &mut Vec<OsString>,
    network: NetworkPolicy,
    tmp_size_bytes: u64,
    use_size: bool,
) {
    if network == NetworkPolicy::Deny {
        args.push("--unshare-net".into());
    }
    for a in [
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--unshare-cgroup-try",
        "--die-with-parent",
        "--new-session",
        "--cap-drop",
        "ALL",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
    ] {
        args.push(a.into());
    }
    push_tmpfs(args, Path::new("/tmp"), tmp_size_bytes, use_size);
    push_tmpfs(args, Path::new("/var/tmp"), TMPFS_SCRATCH_BYTES, use_size);
    push_tmpfs(args, Path::new("/home"), TMPFS_MASK_BYTES, use_size);
    push_tmpfs(args, Path::new("/run"), TMPFS_MASK_BYTES, use_size);
    if Path::new("/root").is_dir() {
        push_tmpfs(args, Path::new("/root"), TMPFS_MASK_BYTES, use_size);
    }
    // Preserve NixOS `/run/current-system` binaries without exposing `/run/user/$UID/bus` or docker sockets.
    if Path::new("/run/current-system").exists() {
        args.push("--ro-bind".into());
        args.push("/run/current-system".into());
        args.push("/run/current-system".into());
    }
    // Mask `/var/run` only when it is a real directory (not a symlink to `/run`).
    if let Ok(md) = std::fs::symlink_metadata("/var/run")
        && md.is_dir()
        && !md.file_type().is_symlink()
    {
        push_tmpfs(args, Path::new("/var/run"), TMPFS_MASK_BYTES, use_size);
    }
}

#[cfg(any(target_os = "linux", test))]
fn is_under_default_masked_root(p: &Path) -> bool {
    p.starts_with("/home/")
        || p.starts_with("/root/")
        || p.starts_with("/tmp/")
        || p.starts_with("/var/tmp/")
}

#[cfg(any(target_os = "macos", test))]
fn is_under_seatbelt_system_root(p: &Path) -> bool {
    [
        "/System",
        "/usr",
        "/bin",
        "/sbin",
        "/Library",
        "/Applications",
        "/opt/homebrew",
        "/opt/local",
        "/nix/store",
        "/etc",
        "/private/etc",
        "/var/db",
        "/private/var/db",
        "/private/var/select",
        "/dev",
    ]
    .iter()
    .any(|root| p.starts_with(root))
}

fn is_explicit_env_prefix(dir: &Path) -> bool {
    dir.join("pyvenv.cfg").is_file() || dir.join("conda-meta").is_dir()
}

fn has_python_or_sage_lib_layout(dir: &Path) -> bool {
    if is_explicit_env_prefix(dir) {
        return true;
    }
    if let Ok(entries) = std::fs::read_dir(dir.join("lib")) {
        for entry in entries.flatten() {
            if let Some(name) = entry.file_name().to_str()
                && (name.starts_with("python") || name == "sage")
            {
                return true;
            }
        }
    }
    false
}

fn candidate_prefix_from_executable(exe: &Path) -> Option<PathBuf> {
    let parent = exe.parent()?;
    if parent.file_name().and_then(|n| n.to_str()) == Some("bin")
        && let Some(grand) = parent.parent()
        && has_python_or_sage_lib_layout(grand)
    {
        return Some(grand.to_path_buf());
    }
    Some(parent.to_path_buf())
}

fn is_forbidden_bind_root(canon: &Path, home_canon: Option<&Path>, mask_paths: &[PathBuf]) -> bool {
    if matches!(
        canon.to_str(),
        Some(
            "/" | "/home"
                | "/root"
                | "/tmp"
                | "/var/tmp"
                | "/Users"
                | "/private"
                | "/private/tmp"
                | "/private/var"
                | "/private/var/folders"
                | "/Applications"
        )
    ) {
        return true;
    }
    // Reject `$HOME` itself OR any ancestor of `$HOME` so binding a parent never re-exposes `$HOME`.
    if home_canon.is_some_and(|h| h == canon || h.starts_with(canon)) {
        return true;
    }
    // Reject any masked workspace root OR any ancestor of a masked workspace root so a toolchain
    // RO-bind mounted after `--tmpfs /home` can never unmask the workspace inside a blind sandbox.
    for mp in mask_paths {
        let mc = mp.canonicalize().unwrap_or_else(|_| mp.clone());
        if mc == canon || mc.starts_with(canon) {
            return true;
        }
    }
    false
}

/// Collect targeted read-only toolchain prefix directories so virtualenvs, pyenv/uv/conda/Sage
/// prefixes, and symlinked `TMPDIR` test shims keep working without exposing `$HOME` or workspace
/// cards/notes/evidence.
pub(crate) fn collect_toolchain_ro_binds(
    bin: &str,
    mask_paths: &[PathBuf],
    scope: ToolchainScope,
) -> Vec<PathBuf> {
    let home_canon = std::env::var_os("HOME")
        .map(PathBuf::from)
        .and_then(|p| p.canonicalize().ok());
    let mut raw_cands: Vec<PathBuf> = Vec::new();

    let bin_path = Path::new(bin);
    let resolved_exe = if bin_path.is_absolute() {
        Some(bin_path.to_path_buf())
    } else {
        crate::fsutil::find_executable(bin)
    };
    if let Some(exe) = resolved_exe {
        if let Some(pref) = candidate_prefix_from_executable(&exe) {
            raw_cands.push(pref);
        }
        if let Ok(canon_exe) = exe.canonicalize()
            && canon_exe != exe
            && let Some(pref) = candidate_prefix_from_executable(&canon_exe)
        {
            raw_cands.push(pref);
        }
    }
    for env_key in [
        "VIRTUAL_ENV",
        "CONDA_PREFIX",
        "SAGE_ROOT",
        "SAGE_LOCAL",
        "SAGE_VENV",
    ] {
        if let Some(val) = std::env::var_os(env_key)
            && !val.is_empty()
        {
            raw_cands.push(PathBuf::from(val));
        }
    }

    let mask_canons: Vec<PathBuf> = mask_paths
        .iter()
        .map(|m| m.canonicalize().unwrap_or_else(|_| m.clone()))
        .collect();
    let mut out: Vec<PathBuf> = Vec::new();
    for raw in raw_cands {
        if !raw.is_dir() {
            continue;
        }
        let canon = raw.canonicalize().unwrap_or_else(|_| raw.clone());
        let inside_mask = mask_paths
            .iter()
            .chain(mask_canons.iter())
            .any(|m| canon.starts_with(m) || raw.starts_with(m));
        for cand in [raw, canon] {
            let needs_bind = match scope {
                #[cfg(any(target_os = "linux", test))]
                ToolchainScope::BwrapMaskedTrees => {
                    is_under_default_masked_root(&cand) || inside_mask
                }
                #[cfg(any(target_os = "macos", test))]
                ToolchainScope::SeatbeltNonSystem => !is_under_seatbelt_system_root(&cand),
            };
            if !needs_bind {
                continue;
            }
            let cand_canon = cand.canonicalize().unwrap_or_else(|_| cand.clone());
            if is_forbidden_bind_root(&cand_canon, home_canon.as_deref(), &mask_canons) {
                continue;
            }
            // Inside a masked workspace root, permit ONLY explicit venv/conda prefixes so
            // blind referees never gain read access to workspace scripts or cards.
            if inside_mask && !is_explicit_env_prefix(&cand_canon) {
                continue;
            }
            if !out.contains(&cand) {
                out.push(cand);
            }
        }
    }
    out
}

/// Build the full `bwrap` argv for `spec` and target command `(bin, args)`.
/// Kept pure and cross-platform under `#[cfg(any(target_os = "linux", test))]` so argument
/// ordering and mount isolation are unit-tested on all OSes without macOS `-D warnings` dead code.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn build_bwrap_args(
    spec: &SandboxSpec,
    bin: &str,
    args: &[String],
    use_size: bool,
) -> Vec<OsString> {
    let mut bwrap_args: Vec<OsString> = Vec::new();
    // When `work_tmpfs` lives inside `/tmp` (e.g. `/tmp/work`), size `/tmp` to accommodate it
    // instead of attempting to create a new mountpoint on read-only `/`.
    let tmp_size = match spec.work_tmpfs {
        Some((ref work_dir, size_bytes, _)) if work_dir.starts_with("/tmp/") => {
            let cap = if size_bytes == 0 {
                TMPFS_WORK_DEFAULT_BYTES
            } else {
                size_bytes
            };
            cap.max(TMPFS_SCRATCH_BYTES)
        }
        _ => TMPFS_SCRATCH_BYTES,
    };
    push_bwrap_base_args(&mut bwrap_args, spec.network, tmp_size, use_size);

    // Mask workspace roots (and linked-worktree main checkouts) living outside `/home`/`/tmp`/`/root`
    // BEFORE re-binding any targeted toolchain venv prefixes.
    for mp in &spec.mask_paths {
        if !is_under_default_masked_root(mp) && mp.is_dir() {
            push_tmpfs(&mut bwrap_args, mp, TMPFS_MASK_BYTES, use_size);
        }
    }

    for dir in collect_toolchain_ro_binds(bin, &spec.mask_paths, ToolchainScope::BwrapMaskedTrees) {
        bwrap_args.push("--ro-bind".into());
        bwrap_args.push(dir.clone().into_os_string());
        bwrap_args.push(dir.into_os_string());
    }

    for ro in &spec.ro_paths {
        bwrap_args.push("--ro-bind".into());
        bwrap_args.push(ro.clone().into_os_string());
        bwrap_args.push(ro.clone().into_os_string());
    }

    for rw in &spec.rw_paths {
        bwrap_args.push("--bind".into());
        bwrap_args.push(rw.clone().into_os_string());
        bwrap_args.push(rw.clone().into_os_string());
    }

    if let Some((ref work_dir, size_bytes, ref subdirs)) = spec.work_tmpfs {
        if work_dir.starts_with("/tmp/") {
            // `/tmp` is already a size-capped writable tmpfs; create `work_dir` inside it via `--dir`.
            bwrap_args.push("--dir".into());
            bwrap_args.push(work_dir.clone().into_os_string());
        } else {
            let cap = if size_bytes == 0 {
                TMPFS_WORK_DEFAULT_BYTES
            } else {
                size_bytes
            };
            push_tmpfs(&mut bwrap_args, work_dir, cap, use_size);
        }
        for sub in subdirs {
            bwrap_args.push("--dir".into());
            bwrap_args.push(work_dir.join(sub).into_os_string());
        }
    }

    for (host_src, sandbox_dst) in &spec.ro_file_mounts {
        bwrap_args.push("--ro-bind".into());
        bwrap_args.push(host_src.clone().into_os_string());
        bwrap_args.push(sandbox_dst.clone().into_os_string());
    }

    bwrap_args.push("--chdir".into());
    bwrap_args.push(spec.chdir.clone().into_os_string());
    bwrap_args.push("--".into());
    bwrap_args.push(bin.into());
    for a in args {
        bwrap_args.push(a.into());
    }
    bwrap_args
}

#[cfg(target_os = "linux")]
fn probe_bwrap_once(use_size: bool) -> bool {
    use std::os::unix::process::CommandExt;
    let mut bwrap_args = Vec::new();
    push_bwrap_base_args(
        &mut bwrap_args,
        NetworkPolicy::Deny,
        TMPFS_SCRATCH_BYTES,
        use_size,
    );
    bwrap_args.push("--".into());
    bwrap_args.push("/bin/sh".into());
    bwrap_args.push("-c".into());
    bwrap_args.push(":".into());
    let mut cmd = std::process::Command::new("bwrap");
    cmd.args(&bwrap_args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .process_group(0);
    cmd.status().is_ok_and(|s| s.success())
}

/// Probe Linux `bwrap` once with the exact hardened runtime flags and process-group setup.
pub(super) fn detect_bwrap_support() -> BwrapSupport {
    #[cfg(target_os = "linux")]
    {
        static SUPPORT: std::sync::OnceLock<BwrapSupport> = std::sync::OnceLock::new();
        *SUPPORT.get_or_init(|| {
            if probe_bwrap_once(true) {
                BwrapSupport::WithSize
            } else if probe_bwrap_once(false) {
                BwrapSupport::Basic
            } else {
                BwrapSupport::Unavailable
            }
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        BwrapSupport::Unavailable
    }
}
