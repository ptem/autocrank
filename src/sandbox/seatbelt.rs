#[cfg(any(target_os = "macos", test))]
use super::SandboxSpec;
#[cfg(any(target_os = "macos", test))]
use anyhow::{Result, bail};
#[cfg(any(target_os = "macos", test))]
use std::path::{Path, PathBuf};

#[cfg(any(target_os = "macos", test))]
const SEATBELT_SYSTEM_RO_ROOTS: &[&str] = &[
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
];

#[cfg(any(target_os = "macos", test))]
const SEATBELT_HOME_SECRET_SUBPATHS: &[&str] = &[
    ".ssh",
    ".aws",
    ".gnupg",
    ".kube",
    ".config/autocrank",
    "Library/Keychains",
];

/// Escape a canonical path for an SBPL string literal, rejecting NUL or ASCII control bytes.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn escape_sbpl_path(path: &Path) -> Result<String> {
    let raw = path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("sandbox path is not valid UTF-8: {}", path.display()))?;
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        if (ch as u32) < 0x20 || ch as u32 == 0x7f {
            bail!(
                "sandbox path contains disallowed control character: {}",
                path.display()
            );
        }
        if ch == '\\' || ch == '"' {
            out.push('\\');
        }
        out.push(ch);
    }
    Ok(out)
}

#[cfg(any(target_os = "macos", test))]
fn canonical_or_owned(p: &Path) -> PathBuf {
    p.canonicalize().unwrap_or_else(|_| p.to_path_buf())
}

/// Render a macOS Seatbelt (SBPL) profile for `spec`.
/// Rule order follows SBPL last-match-wins semantics:
/// 1. `(deny default)` + process/mach/sysctl/dyld/metadata primitives
/// 2. Broad system roots, toolchain prefixes, and `ro_paths`
/// 3. Explicit `(deny file-read* ...)` on `mask_paths` and sensitive `$HOME` subtrees
/// 4. Explicit `(allow file-read* ...)` for permitted workspace venvs and `(allow file-read* file-write* ...)`
///    strictly on canonicalized `rw_paths`, `/dev/null`, and `/dev/tty`
#[cfg(any(target_os = "macos", test))]
pub(crate) fn build_seatbelt_profile(
    spec: &SandboxSpec,
    home_canon: Option<&Path>,
    toolchain_ro_binds: &[PathBuf],
) -> Result<String> {
    let mut out = String::new();
    out.push_str("(version 1)\n");
    out.push_str("(deny default)\n");
    out.push_str("(allow process-exec)\n");
    out.push_str("(allow process-fork)\n");
    out.push_str("(allow process-info* (target same-sandbox))\n");
    out.push_str("(allow signal (target same-sandbox))\n");
    out.push_str("(allow mach-priv-task-port (target same-sandbox))\n");
    out.push_str("(allow sysctl-read)\n");
    out.push_str("(allow sysctl-write (sysctl-name \"kern.grade_cputype\") (sysctl-name \"kern.tcsm_enable\"))\n");
    out.push_str("(allow mach-lookup)\n");
    out.push_str("(allow user-preference-read)\n");
    out.push_str("(allow ipc-posix-sem)\n");
    out.push_str("(allow ipc-posix-shm)\n");
    out.push_str("(allow iokit-open (iokit-registry-entry-class \"RootDomainUserClient\"))\n");
    out.push_str("(allow iokit-get-properties)\n");
    out.push_str("(allow system-mac-syscall (mac-policy-name \"vnguard\"))\n");
    out.push_str("(allow system-mac-syscall (require-all (mac-policy-name \"Sandbox\") (mac-syscall-number 67)))\n");
    out.push_str("(allow system-fsctl (fsctl-command FSIOC_CAS_BSDFLAGS))\n");
    out.push_str("(allow file-read-metadata)\n");
    out.push_str("(allow file-test-existence)\n");
    out.push_str("(allow file-map-executable)\n");
    out.push_str("(allow file-read* (literal \"/\"))\n");
    out.push_str("(allow file-ioctl (literal \"/dev/null\") (literal \"/dev/zero\") (literal \"/dev/random\") (literal \"/dev/urandom\") (literal \"/dev/dtracehelper\") (literal \"/dev/tty\"))\n");

    for root in SEATBELT_SYSTEM_RO_ROOTS {
        let esc = escape_sbpl_path(Path::new(root))?;
        out.push_str(&format!("(allow file-read* (subpath \"{esc}\"))\n"));
    }

    let mut seen_ro: Vec<PathBuf> = Vec::new();
    for p in toolchain_ro_binds.iter().chain(spec.ro_paths.iter()) {
        let canon = canonical_or_owned(p);
        if !seen_ro.contains(&canon) {
            let esc = escape_sbpl_path(&canon)?;
            out.push_str(&format!("(allow file-read* (subpath \"{esc}\"))\n"));
            seen_ro.push(canon);
        }
    }

    for mp in &spec.mask_paths {
        let canon = canonical_or_owned(mp);
        let esc = escape_sbpl_path(&canon)?;
        out.push_str(&format!(
            "(deny file-read* file-read-data file-read-metadata file-test-existence (subpath \"{esc}\"))\n"
        ));
    }

    if let Some(home) = home_canon {
        for rel in SEATBELT_HOME_SECRET_SUBPATHS {
            let secret = home.join(rel);
            let esc = escape_sbpl_path(&secret)?;
            out.push_str(&format!(
                "(deny file-read* file-read-data file-read-metadata file-test-existence (subpath \"{esc}\"))\n"
            ));
        }
    }

    // Re-allow explicit workspace venv prefixes after workspace masks (matching bwrap order).
    for dir in toolchain_ro_binds {
        let canon = canonical_or_owned(dir);
        let under_mask = spec
            .mask_paths
            .iter()
            .any(|mp| canon.starts_with(canonical_or_owned(mp)));
        if under_mask {
            let esc = escape_sbpl_path(&canon)?;
            out.push_str(&format!(
                "(allow file-read* file-read-data file-read-metadata file-test-existence (subpath \"{esc}\"))\n"
            ));
        }
    }

    for rw in &spec.rw_paths {
        let canon = canonical_or_owned(rw);
        let esc = escape_sbpl_path(&canon)?;
        out.push_str(&format!(
            "(allow file-read* file-write* (subpath \"{esc}\"))\n"
        ));
    }

    out.push_str("(allow file-read* file-write* (literal \"/dev/null\"))\n");
    out.push_str("(allow file-read* file-write* (literal \"/dev/zero\"))\n");
    out.push_str("(allow file-read* file-write* (literal \"/dev/tty\"))\n");
    out.push_str("(allow file-read-data file-write-data (subpath \"/dev/fd\"))\n");

    // Seatbelt denies network by default and operates on host `rw_paths` directly (no tmpfs/ro-file binds).
    let _ = (&spec.network, &spec.ro_file_mounts, &spec.work_tmpfs);

    Ok(out)
}

/// Probe macOS `/usr/bin/sandbox-exec` once (handling nested Nix Darwin build sandboxes cleanly).
pub(super) fn seatbelt_available() -> bool {
    #[cfg(target_os = "macos")]
    {
        static AVAILABLE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *AVAILABLE.get_or_init(|| {
            std::process::Command::new("/usr/bin/sandbox-exec")
                .args(["-p", "(version 1)(allow default)", "/usr/bin/true"])
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .is_ok_and(|s| s.success())
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        false
    }
}
