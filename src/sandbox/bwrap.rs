#[cfg(any(target_os = "linux", test))]
use super::{NetworkPolicy, SandboxSpec};
#[cfg(any(target_os = "linux", test))]
use std::ffi::OsString;
use std::path::{Path, PathBuf};

#[cfg(any(target_os = "linux", test))]
const TMPFS_WORK_DEFAULT_BYTES: u64 = 128 * 1024 * 1024;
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

#[cfg(any(target_os = "linux", target_os = "macos", test))]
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
    // When network is explicitly enabled, re-bind the resolved target of `/etc/resolv.conf`
    // if it lives under `/run` or `/var/run` (systemd-resolved / NetworkManager) so DNS works.
    if network == NetworkPolicy::AllowAll
        && let Ok(resolv_canon) = std::fs::canonicalize("/etc/resolv.conf")
        && resolv_canon.is_file()
        && (resolv_canon.starts_with("/run/") || resolv_canon.starts_with("/var/run/"))
    {
        args.push("--ro-bind".into());
        args.push(resolv_canon.clone().into_os_string());
        args.push(resolv_canon.into_os_string());
    }
}

#[cfg(any(target_os = "linux", test))]
fn is_under_default_masked_root(p: &Path) -> bool {
    p.starts_with("/home/")
        || p.starts_with("/root/")
        || p.starts_with("/tmp/")
        || p.starts_with("/var/tmp/")
}

#[cfg(any(target_os = "linux", test))]
fn is_system_root_for_home_mask(p: &Path) -> bool {
    matches!(
        p.to_str(),
        Some(
            "/" | "/etc"
                | "/usr"
                | "/var"
                | "/nix"
                | "/opt"
                | "/bin"
                | "/sbin"
                | "/lib"
                | "/lib64"
                | "/dev"
                | "/proc"
                | "/sys"
        )
    )
}

#[cfg(any(target_os = "linux", test))]
fn is_safe_custom_home_mask_dir(p: &Path) -> bool {
    p.is_dir()
        && !is_under_default_masked_root(p)
        && !p.starts_with("/run")
        && !p.starts_with("/var/run")
        && !is_system_root_for_home_mask(p)
}

/// Compute additional `tmpfs` mask mountpoints for non-standard `$HOME` directories living
/// outside Linux `bwrap`'s default masked roots (`/home`, `/root`, `/tmp`, `/var/tmp`).
/// Never emits a `tmpfs` over `/` or top-level system roots (`/var`, `/usr`, `/etc`, `/nix`, ...);
/// if `$HOME` points to such a root, falls back to masking existing `HOME_SECRET_SUBPATHS` inside it.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn custom_home_mask_paths(home_env: Option<&Path>) -> Vec<PathBuf> {
    let Some(raw_home) = home_env.filter(|p| !p.as_os_str().is_empty()) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let canon_home = raw_home.canonicalize().ok();
    if let Some(ref canon) = canon_home {
        if is_safe_custom_home_mask_dir(canon) {
            out.push(canon.clone());
        } else if is_system_root_for_home_mask(canon) {
            for rel in super::config::HOME_SECRET_SUBPATHS {
                let sec = canon.join(rel);
                if let Ok(md) = std::fs::symlink_metadata(&sec)
                    && md.is_dir()
                    && !md.file_type().is_symlink()
                    && !out.contains(&sec)
                {
                    out.push(sec);
                }
            }
        }
    }
    if let Ok(md) = std::fs::symlink_metadata(raw_home)
        && md.is_dir()
        && !md.file_type().is_symlink()
        && is_safe_custom_home_mask_dir(raw_home)
        && !out.contains(&raw_home.to_path_buf())
    {
        out.push(raw_home.to_path_buf());
    }
    out
}

#[cfg(any(target_os = "linux", test))]
fn is_under_bwrap_masked_root(p: &Path, extra_masked_roots: &[PathBuf]) -> bool {
    is_under_default_masked_root(p) || extra_masked_roots.iter().any(|m| p.starts_with(m))
}

#[cfg(any(target_os = "macos", test))]
fn is_under_seatbelt_system_root(p: &Path) -> bool {
    super::seatbelt::SEATBELT_SYSTEM_RO_ROOTS
        .iter()
        .any(|root| p.starts_with(root))
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn is_explicit_env_prefix(dir: &Path) -> bool {
    dir.join("pyvenv.cfg").is_file() || dir.join("conda-meta").is_dir()
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn has_toolchain_prefix_layout(dir: &Path) -> bool {
    if is_explicit_env_prefix(dir)
        || dir.join("texmf-dist").is_dir()
        || dir.join("texmf.cnf").is_file()
        || dir.join("Cellar").is_dir()
    {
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

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn candidate_prefix_from_executable(exe: &Path) -> Option<PathBuf> {
    let parent = exe.parent()?;
    if parent.file_name().and_then(|n| n.to_str()) == Some("bin")
        && let Some(grand) = parent.parent()
        && has_toolchain_prefix_layout(grand)
    {
        return Some(grand.to_path_buf());
    }
    // User-local TeX Live / TinyTeX layout: `<root>/bin/<arch>/pdflatex`.
    if let Some(bin_dir) = parent.parent()
        && bin_dir.file_name().and_then(|n| n.to_str()) == Some("bin")
        && let Some(tex_root) = bin_dir.parent()
        && (tex_root.join("texmf-dist").is_dir() || tex_root.join("texmf.cnf").is_file())
    {
        return Some(tex_root.to_path_buf());
    }
    Some(parent.to_path_buf())
}

fn is_forbidden_bind_root(
    canon: &Path,
    home_canon: Option<&Path>,
    config_root_canon: Option<&Path>,
    mask_paths: &[PathBuf],
) -> bool {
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
    // Reject `$HOME` itself, any ancestor of `$HOME`, or any sensitive `$HOME` secret subtree.
    if let Some(h) = home_canon {
        if h == canon || h.starts_with(canon) {
            return true;
        }
        for rel in super::config::HOME_SECRET_SUBPATHS {
            let secret = h.join(rel);
            let secret_canon = secret.canonicalize().unwrap_or(secret);
            if canon == secret_canon
                || canon.starts_with(&secret_canon)
                || secret_canon.starts_with(canon)
            {
                return true;
            }
        }
    }
    if let Some(cfg_root) = config_root_canon
        && (canon == cfg_root || canon.starts_with(cfg_root) || cfg_root.starts_with(canon))
    {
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

/// Collect existing read-only user TeX, font, and Typst `@preview` package cache directories so
/// offline builds keep working when `$HOME` and `$XDG_CACHE_HOME` are redirected to scratch.
pub(crate) fn collect_compiler_cache_dirs(mask_paths: &[PathBuf]) -> super::env::CompilerCacheDirs {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let home_canon = home.as_deref().and_then(|h| h.canonicalize().ok());
    let config_root_canon = crate::fsutil::autocrank_config_root()
        .map(|p| p.canonicalize().unwrap_or_else(|_| p.clone()));
    let validate = |cand: &Path| -> Option<PathBuf> {
        if !cand.is_dir() {
            return None;
        }
        let canon = cand.canonicalize().ok()?;
        if is_forbidden_bind_root(
            &canon,
            home_canon.as_deref(),
            config_root_canon.as_deref(),
            mask_paths,
        ) {
            return None;
        }
        Some(canon)
    };

    let mut out = super::env::CompilerCacheDirs::default();
    let mut record_ro = |p: &Path| {
        if !out.ro_binds.iter().any(|b| b == p) {
            out.ro_binds.push(p.to_path_buf());
        }
    };

    // Include host-configured compiler cache/font env dirs so paths inside `$HOME` remain bound.
    for key in [
        "TEXMFHOME",
        "TYPST_PACKAGE_CACHE_PATH",
        "TYPST_PACKAGE_PATH",
        "TYPST_FONT_PATHS",
        "OSFONTDIR",
    ] {
        if let Some(raw) = std::env::var_os(key) {
            for entry in std::env::split_paths(&raw) {
                if let Some(canon) = validate(&entry) {
                    record_ro(&canon);
                }
            }
        }
    }

    let xdg_cache = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let xdg_data = std::env::var_os("XDG_DATA_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);

    let mut texmf_cands: Vec<PathBuf> = Vec::new();
    let mut typst_cache_cands: Vec<PathBuf> = Vec::new();
    let mut typst_pkg_cands: Vec<PathBuf> = Vec::new();
    let mut font_cands: Vec<PathBuf> = Vec::new();

    if let Some(ref xc) = xdg_cache {
        typst_cache_cands.push(xc.join("typst/packages"));
    }
    if let Some(ref xd) = xdg_data {
        typst_pkg_cands.push(xd.join("typst/packages"));
        font_cands.push(xd.join("fonts"));
    }
    if let Some(ref h) = home {
        texmf_cands.push(h.join("texmf"));
        texmf_cands.push(h.join("Library/texmf"));
        typst_cache_cands.push(h.join(".cache/typst/packages"));
        typst_cache_cands.push(h.join("Library/Caches/typst/packages"));
        typst_pkg_cands.push(h.join(".local/share/typst/packages"));
        typst_pkg_cands.push(h.join("Library/Application Support/typst/packages"));
        font_cands.push(h.join(".local/share/fonts"));
        font_cands.push(h.join("Library/Fonts"));
    }

    for cand in texmf_cands {
        if let Some(canon) = validate(&cand) {
            record_ro(&canon);
            if out.texmf_home.is_none() {
                out.texmf_home = Some(canon);
            }
        }
    }
    for cand in typst_cache_cands {
        if let Some(canon) = validate(&cand) {
            record_ro(&canon);
            if out.typst_package_cache.is_none() {
                out.typst_package_cache = Some(canon);
            }
        }
    }
    for cand in typst_pkg_cands {
        if let Some(canon) = validate(&cand) {
            record_ro(&canon);
            if out.typst_package_path.is_none() {
                out.typst_package_path = Some(canon);
            }
        }
    }
    for cand in font_cands {
        if let Some(canon) = validate(&cand) {
            record_ro(&canon);
            if !out.font_dirs.contains(&canon) {
                out.font_dirs.push(canon);
            }
        }
    }
    out
}

/// Discover validated canonical read-only Lean/elan toolchain directories (`ELAN_HOME` / `$HOME/.elan`
/// and `LAKE_CACHE_DIR` / `$XDG_CACHE_HOME/lake` / `$HOME/.cache/lake`) strictly for
/// `RunnerEnvProfile::LeanFormal`, never exposing them to `RefereeEval` or `PdfParsers`.
pub(crate) fn collect_lean_toolchain_dirs(mask_paths: &[PathBuf]) -> super::env::CompilerCacheDirs {
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let home_canon = home.as_deref().and_then(|p| p.canonicalize().ok());
    let config_root_canon = crate::fsutil::autocrank_config_root()
        .map(|p| p.canonicalize().unwrap_or_else(|_| p.clone()));
    let validate = |raw: &Path| -> Option<PathBuf> {
        if !raw.is_dir() {
            return None;
        }
        let canon = raw.canonicalize().ok()?;
        if is_forbidden_bind_root(
            &canon,
            home_canon.as_deref(),
            config_root_canon.as_deref(),
            mask_paths,
        ) {
            return None;
        }
        Some(canon)
    };

    let mut out = super::env::CompilerCacheDirs::default();
    let mut record_ro = |p: &Path| {
        if !out.ro_binds.iter().any(|b| b == p) {
            out.ro_binds.push(p.to_path_buf());
        }
    };

    let elan_env = std::env::var_os("ELAN_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    if let Some(ref dir) = elan_env
        && let Some(canon) = validate(dir)
    {
        record_ro(&canon);
        out.elan_home = Some(canon);
    } else if let Some(ref h) = home
        && let Some(canon) = validate(&h.join(".elan"))
    {
        record_ro(&canon);
        out.elan_home = Some(canon);
    }

    let lake_env = std::env::var_os("LAKE_CACHE_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let xdg_cache = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let mut lake_cands: Vec<PathBuf> = Vec::new();
    if let Some(dir) = lake_env {
        lake_cands.push(dir);
    }
    if let Some(xc) = xdg_cache {
        lake_cands.push(xc.join("lake"));
    }
    if let Some(ref h) = home {
        lake_cands.push(h.join(".cache/lake"));
    }
    for cand in lake_cands {
        if let Some(canon) = validate(&cand) {
            record_ro(&canon);
            if out.lake_cache_dir.is_none() {
                out.lake_cache_dir = Some(canon);
            }
        }
    }
    out
}

/// Collect targeted read-only toolchain prefix directories so virtualenvs, pyenv/uv/conda/Sage,
/// user-local TeX Live/TinyTeX, and symlinked `TMPDIR` test shims keep working without exposing
/// `$HOME` or workspace cards/notes/evidence.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn collect_toolchain_ro_binds(
    bin: &str,
    mask_paths: &[PathBuf],
    scope: ToolchainScope,
) -> Vec<PathBuf> {
    let home_env = std::env::var_os("HOME").map(PathBuf::from);
    collect_toolchain_ro_binds_with_home(bin, mask_paths, scope, home_env.as_deref(), &[])
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn collect_toolchain_ro_binds_with_home(
    bin: &str,
    mask_paths: &[PathBuf],
    scope: ToolchainScope,
    home_env: Option<&Path>,
    extra_masked_roots: &[PathBuf],
) -> Vec<PathBuf> {
    #[cfg(not(any(target_os = "linux", test)))]
    let _ = extra_masked_roots;
    let home_canon = home_env.and_then(|p| p.canonicalize().ok());
    let config_root_canon = crate::fsutil::autocrank_config_root()
        .map(|p| p.canonicalize().unwrap_or_else(|_| p.clone()));
    let mut raw_cands: Vec<PathBuf> = Vec::new();

    let bin_path = Path::new(bin);
    let resolved_exe = if bin_path.is_absolute() {
        Some(bin_path.to_path_buf())
    } else {
        crate::fsutil::find_executable(bin)
    };
    if let Some(ref exe) = resolved_exe {
        if let Some(pref) = candidate_prefix_from_executable(exe) {
            raw_cands.push(pref);
        }
        if let Ok(canon_exe) = exe.canonicalize()
            && canon_exe != *exe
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
                    is_under_bwrap_masked_root(&cand, extra_masked_roots) || inside_mask
                }
                #[cfg(any(target_os = "macos", test))]
                ToolchainScope::SeatbeltNonSystem => !is_under_seatbelt_system_root(&cand),
            };
            if !needs_bind {
                continue;
            }
            let cand_canon = cand.canonicalize().unwrap_or_else(|_| cand.clone());
            if is_forbidden_bind_root(
                &cand_canon,
                home_canon.as_deref(),
                config_root_canon.as_deref(),
                &mask_canons,
            ) {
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
    if let Some(exe) = resolved_exe {
        let ctx = StandaloneExeBindCtx {
            home_canon: home_canon.as_deref(),
            config_root_canon: config_root_canon.as_deref(),
            mask_paths,
            mask_canons: &mask_canons,
            #[cfg(any(target_os = "linux", test))]
            extra_masked_roots,
            scope,
        };
        maybe_push_standalone_exe_bind(&exe, &ctx, &mut out);
    }
    out
}

#[cfg(any(target_os = "linux", target_os = "macos", test))]
struct StandaloneExeBindCtx<'a> {
    home_canon: Option<&'a Path>,
    config_root_canon: Option<&'a Path>,
    mask_paths: &'a [PathBuf],
    mask_canons: &'a [PathBuf],
    #[cfg(any(target_os = "linux", test))]
    extra_masked_roots: &'a [PathBuf],
    scope: ToolchainScope,
}

/// When a configured executable lives directly inside a forbidden directory bind root (for example
/// `$HOME/my-pdflatex.sh` or a parent directory above `$HOME`), bind ONLY that single executable
/// file read-only so it runs without exposing sibling files in `$HOME` or `/tmp`.
#[cfg(any(target_os = "linux", target_os = "macos", test))]
fn maybe_push_standalone_exe_bind(
    exe: &Path,
    ctx: &StandaloneExeBindCtx<'_>,
    out: &mut Vec<PathBuf>,
) {
    if !ctx.mask_paths.is_empty() || !exe.is_file() {
        return;
    }
    let exe_canon = exe.canonicalize().unwrap_or_else(|_| exe.to_path_buf());
    if is_forbidden_bind_root(
        &exe_canon,
        ctx.home_canon,
        ctx.config_root_canon,
        ctx.mask_canons,
    ) {
        return;
    }
    for cand in [exe.to_path_buf(), exe_canon] {
        let needs_bind = match ctx.scope {
            #[cfg(any(target_os = "linux", test))]
            ToolchainScope::BwrapMaskedTrees => {
                is_under_bwrap_masked_root(&cand, ctx.extra_masked_roots)
            }
            #[cfg(any(target_os = "macos", test))]
            ToolchainScope::SeatbeltNonSystem => !is_under_seatbelt_system_root(&cand),
        };
        if !needs_bind {
            continue;
        }
        let already_covered = out.iter().any(|bound| cand.starts_with(bound));
        if !already_covered && !out.contains(&cand) {
            out.push(cand);
        }
    }
}

/// Build the full `bwrap` argv for `spec` and target command `(bin, args)`.
/// Kept pure and cross-platform under `#[cfg(any(target_os = "linux", test))]` so argument
/// ordering and mount isolation are unit-tested on all OSes without macOS `-D warnings` dead code.
#[cfg(any(target_os = "linux", test))]
pub(crate) fn build_bwrap_args(
    spec: &SandboxSpec,
    extra_ro: &[(PathBuf, PathBuf)],
    extra_rw: &[(PathBuf, PathBuf)],
    bin: &str,
    args: &[String],
    use_size: bool,
) -> Vec<OsString> {
    let home_env = std::env::var_os("HOME").map(PathBuf::from);
    build_bwrap_args_with_home(
        spec,
        extra_ro,
        extra_rw,
        bin,
        args,
        use_size,
        home_env.as_deref(),
    )
}

#[cfg(any(target_os = "linux", test))]
pub(crate) fn build_bwrap_args_with_home(
    spec: &SandboxSpec,
    extra_ro: &[(PathBuf, PathBuf)],
    extra_rw: &[(PathBuf, PathBuf)],
    bin: &str,
    args: &[String],
    use_size: bool,
    home_env: Option<&Path>,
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
    // Mask non-standard `$HOME` directories located outside `/home`/`/root`/`/tmp`/`/var/tmp`
    // (such as `/users/alice` or `/srv/home/alice`), without ever masking system roots.
    let custom_home_masks = custom_home_mask_paths(home_env);
    for hm in &custom_home_masks {
        push_tmpfs(&mut bwrap_args, hm, TMPFS_MASK_BYTES, use_size);
    }
    // Mask an explicitly relocated `AUTOCRANK_CONFIG_DIR` / `XDG_CONFIG_HOME` if it sits outside
    // already-masked roots (`/home`, `/root`, `/tmp`, `/var/tmp`, or custom `$HOME`).
    if let Some(cfg_root) = crate::fsutil::autocrank_config_root()
        && let Ok(cfg_canon) = cfg_root.canonicalize()
        && cfg_canon.is_dir()
        && !is_under_bwrap_masked_root(&cfg_canon, &custom_home_masks)
        && !cfg_canon.starts_with("/run")
        && !cfg_canon.starts_with("/var/run")
    {
        push_tmpfs(&mut bwrap_args, &cfg_canon, TMPFS_MASK_BYTES, use_size);
    }

    for dir in collect_toolchain_ro_binds_with_home(
        bin,
        &spec.mask_paths,
        ToolchainScope::BwrapMaskedTrees,
        home_env,
        &custom_home_masks,
    ) {
        bwrap_args.push("--ro-bind".into());
        bwrap_args.push(dir.clone().into_os_string());
        bwrap_args.push(dir.into_os_string());
    }

    for ro in &spec.ro_paths {
        bwrap_args.push("--ro-bind".into());
        bwrap_args.push(ro.clone().into_os_string());
        bwrap_args.push(ro.clone().into_os_string());
    }
    // Re-mask strict child mask paths (e.g. `.evidence/`, `.ledger/`, `notes/`, sibling threads)
    // that fall inside a mounted `ro_paths` root (such as a workspace-root Lean project).
    for mp in &spec.mask_paths {
        if mp.is_dir()
            && spec
                .ro_paths
                .iter()
                .any(|ro| mp.starts_with(ro) && mp != ro)
        {
            push_tmpfs(&mut bwrap_args, mp, TMPFS_MASK_BYTES, use_size);
        }
    }
    for (host_src, sandbox_dst) in extra_ro {
        bwrap_args.push("--ro-bind".into());
        bwrap_args.push(host_src.clone().into_os_string());
        bwrap_args.push(sandbox_dst.clone().into_os_string());
    }

    for rw in &spec.rw_paths {
        bwrap_args.push("--bind".into());
        bwrap_args.push(rw.clone().into_os_string());
        bwrap_args.push(rw.clone().into_os_string());
    }
    for (host_src, sandbox_dst) in extra_rw {
        bwrap_args.push("--bind".into());
        bwrap_args.push(host_src.clone().into_os_string());
        bwrap_args.push(sandbox_dst.clone().into_os_string());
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

    if !spec.ro_paths.iter().any(|p| spec.chdir.starts_with(p))
        && !spec.rw_paths.iter().any(|p| spec.chdir.starts_with(p))
    {
        bwrap_args.push("--dir".into());
        bwrap_args.push(spec.chdir.clone().into_os_string());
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::{RunnerEnvProfile, SandboxSurface};

    #[test]
    fn bwrap_remasks_sensitive_children_after_ro_bind_and_creates_chdir() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().canonicalize().unwrap();
        let t1 = ws.join("threads/t1");
        let evidence = ws.join(".evidence");
        let notes = t1.join("notes");
        let sibling = ws.join("threads/t2");
        std::fs::create_dir_all(&evidence).unwrap();
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::create_dir_all(&sibling).unwrap();

        let spec = SandboxSpec {
            surface: SandboxSurface::WorkerCheck,
            network: NetworkPolicy::Deny,
            chdir: t1.clone(),
            ws_root_canon: Some(ws.clone()),
            ro_paths: vec![ws.clone()],
            rw_paths: Vec::new(),
            ro_file_mounts: Vec::new(),
            mask_paths: vec![ws.clone(), evidence.clone(), notes.clone(), sibling.clone()],
            work_tmpfs: None,
            env_profile: RunnerEnvProfile::LeanFormal,
            env_root: None,
        };
        let args: Vec<String> =
            build_bwrap_args_with_home(&spec, &[], &[], "/bin/true", &[], false, None)
                .into_iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect();
        let ro_ws_idx = args
            .windows(2)
            .position(|w| w[0] == "--ro-bind" && w[1] == ws.to_string_lossy())
            .expect("must ro-bind workspace root");
        for hidden in [&evidence, &notes, &sibling] {
            let mask_idx = args
                .windows(2)
                .rposition(|w| w[0] == "--tmpfs" && w[1] == hidden.to_string_lossy())
                .unwrap_or_else(|| panic!("must re-mask {} after ro-bind", hidden.display()));
            assert!(
                mask_idx > ro_ws_idx,
                "mask for {} must appear after --ro-bind of ws root",
                hidden.display()
            );
        }

        // When `ro_paths` only mounts subdirs (e.g. `checks/`) and not `chdir` itself,
        // `bwrap` must emit `--dir <chdir>` before `--chdir <chdir>`.
        let checks = t1.join("checks");
        std::fs::create_dir_all(&checks).unwrap();
        let scoped_spec = SandboxSpec {
            ro_paths: vec![checks],
            ..spec
        };
        let scoped_args: Vec<String> =
            build_bwrap_args_with_home(&scoped_spec, &[], &[], "/bin/true", &[], false, None)
                .into_iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect();
        let dir_idx = scoped_args
            .windows(2)
            .position(|w| w[0] == "--dir" && w[1] == t1.to_string_lossy())
            .expect("must emit --dir for chdir when unmounted");
        let chdir_idx = scoped_args
            .windows(2)
            .position(|w| w[0] == "--chdir" && w[1] == t1.to_string_lossy())
            .expect("must emit --chdir");
        assert!(dir_idx < chdir_idx, "--dir must precede --chdir");
    }
}
