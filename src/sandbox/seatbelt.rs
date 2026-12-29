#[cfg(any(target_os = "macos", test))]
use super::config::HOME_SECRET_SUBPATHS;
#[cfg(any(target_os = "macos", test))]
use super::{NetworkPolicy, SandboxSpec};
#[cfg(any(target_os = "macos", test))]
use anyhow::{Result, bail};
#[cfg(any(target_os = "macos", test))]
use std::path::{Path, PathBuf};

#[cfg(any(target_os = "macos", test))]
pub(super) const SEATBELT_SYSTEM_RO_ROOTS: &[&str] = &[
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

/// Escape a canonical path for an SBPL string literal, rejecting NUL or ASCII control bytes.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn escape_sbpl_path(path: &Path) -> Result<String> {
    let raw = path
        .to_str()
        .ok_or_else(|| anyhow::anyhow!("sandbox path is not valid UTF-8: {}", path.display()))?;
    let trimmed = if raw.len() > 1 {
        raw.trim_end_matches('/')
    } else {
        raw
    };
    let mut out = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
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

#[cfg(any(target_os = "macos", test))]
fn sbpl_path_predicate(canon: &Path) -> Result<String> {
    let esc = escape_sbpl_path(canon)?;
    if canon.is_file() {
        Ok(format!("(literal \"{esc}\")"))
    } else {
        Ok(format!("(subpath \"{esc}\")"))
    }
}

/// Render a macOS Seatbelt (SBPL) profile for `spec`.
/// Rule order follows SBPL last-match-wins semantics:
/// 1. `(deny default)` + macOS 15 process/mach/sysctl/ipc/iokit/dyld/metadata primitives + optional `(allow network*)`
/// 2. Broad system roots, toolchain prefixes, `ro_paths`, and validated `extra_ro` / `extra_rw`
/// 3. Explicit `(deny file-read* ... file-write* ...)` on `mask_paths` and sensitive `$HOME` subtrees
/// 4. Explicit re-allows for permitted workspace venvs, app-owned `rw_paths`, and device literals
#[cfg(any(target_os = "macos", test))]
pub(crate) fn build_seatbelt_profile(
    spec: &SandboxSpec,
    home_canon: Option<&Path>,
    config_root_canon: Option<&Path>,
    toolchain_ro_binds: &[PathBuf],
    extra_ro: &[(PathBuf, PathBuf)],
    extra_rw: &[(PathBuf, PathBuf)],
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
    out.push_str(
        "(allow mach-lookup\n\
         \x20 (global-name \"com.apple.system.logger\")\n\
         \x20 (global-name \"com.apple.system.notification_center\")\n\
         \x20 (global-name \"com.apple.system.opendirectoryd.libinfo\")\n\
         \x20 (global-name \"com.apple.CoreServices.coreservicesd\")\n\
         \x20 (global-name \"com.apple.FontObjectsServer\")\n\
         \x20 (global-name \"com.apple.fonts\")\n\
         \x20 (global-name \"com.apple.bsd.dirhelper\")\n\
         \x20 (global-name \"com.apple.cfprefsd.daemon\")\n\
         \x20 (global-name \"com.apple.cfprefsd.agent\"))\n",
    );
    out.push_str(
        "(allow user-preference-read\n\
         \x20 (preference-domain \"kCFPreferencesAnyApplication\")\n\
         \x20 (preference-domain \"com.apple.CoreFoundation\")\n\
         \x20 (preference-domain \".GlobalPreferences\"))\n",
    );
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

    if spec.network == NetworkPolicy::AllowAll {
        out.push_str("(allow network*)\n");
        out.push_str(
            "(allow mach-lookup\n\
             \x20 (global-name \"com.apple.mDNSResponder\")\n\
             \x20 (global-name \"com.apple.SystemConfiguration.configd\")\n\
             \x20 (global-name \"com.apple.SystemConfiguration.DNSConfiguration\")\n\
             \x20 (global-name \"com.apple.trustd\")\n\
             \x20 (global-name \"com.apple.trustd.agent\")\n\
             \x20 (global-name \"com.apple.SecurityServer\"))\n",
        );
    }

    for root in SEATBELT_SYSTEM_RO_ROOTS {
        let esc = escape_sbpl_path(Path::new(root))?;
        out.push_str(&format!("(allow file-read* (subpath \"{esc}\"))\n"));
    }

    let mut seen_ro: Vec<PathBuf> = Vec::new();
    for p in toolchain_ro_binds
        .iter()
        .chain(spec.ro_paths.iter())
        .chain(extra_ro.iter().map(|(src, _)| src))
    {
        let canon = canonical_or_owned(p);
        if !seen_ro.contains(&canon) {
            let pred = sbpl_path_predicate(&canon)?;
            out.push_str(&format!("(allow file-read* {pred})\n"));
            seen_ro.push(canon);
        }
    }

    // User-supplied `extra_rw` is emitted BEFORE secret and mask denies so SBPL last-match-wins
    // can never unmask `$HOME` credentials or masked workspaces even if a symlink shifts later.
    let mut seen_extra_rw: Vec<PathBuf> = Vec::new();
    for (rw, _) in extra_rw {
        let canon = canonical_or_owned(rw);
        if !seen_extra_rw.contains(&canon) {
            let pred = sbpl_path_predicate(&canon)?;
            out.push_str(&format!("(allow file-read* file-write* {pred})\n"));
            seen_extra_rw.push(canon);
        }
    }

    let mask_canons: Vec<PathBuf> = spec
        .mask_paths
        .iter()
        .map(|mp| canonical_or_owned(mp))
        .collect();
    for canon in &mask_canons {
        let esc = escape_sbpl_path(canon)?;
        out.push_str(&format!(
            "(deny file-read* file-read-data file-read-metadata file-test-existence file-write* (subpath \"{esc}\"))\n"
        ));
    }

    let mut denied_secrets: Vec<PathBuf> = Vec::new();
    if let Some(home) = home_canon {
        for rel in HOME_SECRET_SUBPATHS {
            let secret = home.join(rel);
            let secret_canon = canonical_or_owned(&secret);
            for path in [secret, secret_canon] {
                if !denied_secrets.contains(&path) {
                    let esc = escape_sbpl_path(&path)?;
                    out.push_str(&format!(
                        "(deny file-read* file-read-data file-read-metadata file-test-existence file-write* (subpath \"{esc}\"))\n"
                    ));
                    denied_secrets.push(path);
                }
            }
        }
    }
    if let Some(cfg_root) = config_root_canon {
        let canon = canonical_or_owned(cfg_root);
        if !denied_secrets.contains(&canon) {
            let esc = escape_sbpl_path(&canon)?;
            out.push_str(&format!(
                "(deny file-read* file-read-data file-read-metadata file-test-existence file-write* (subpath \"{esc}\"))\n"
            ));
        }
    }

    // Re-allow explicit workspace venv prefixes after workspace masks (matching bwrap order).
    for dir in toolchain_ro_binds {
        let canon = canonical_or_owned(dir);
        let under_mask = mask_canons.iter().any(|mp| canon.starts_with(mp));
        if under_mask && !denied_secrets.iter().any(|s| canon.starts_with(s)) {
            let esc = escape_sbpl_path(&canon)?;
            out.push_str(&format!(
                "(allow file-read* file-read-data file-read-metadata file-test-existence (subpath \"{esc}\"))\n"
            ));
        }
    }

    // Re-allow explicitly scoped `spec.ro_paths` (e.g. WorkerCheck `checks/` and `formal/`)
    // and `spec.ro_file_mounts` (e.g. target card `.md`) after broad workspace masks, then
    // re-deny any strict-child `mask_paths` (e.g. `.evidence/`, `.ledger/`, `notes/`, sibling
    // threads) nested inside a re-allowed root so SBPL matches Linux `bwrap` mount order.
    let ws_root_canon = spec.ws_root_canon.as_deref().map(canonical_or_owned);
    let mut reallowed_ro: Vec<PathBuf> = Vec::new();
    for ro in &spec.ro_paths {
        let canon = canonical_or_owned(ro);
        let under_mask = mask_canons.iter().any(|mp| canon.starts_with(mp));
        let exact_mask = mask_canons.contains(&canon);
        let is_ws_root = ws_root_canon.as_deref() == Some(canon.as_path());
        let under_secret = denied_secrets.iter().any(|s| canon.starts_with(s));
        if under_mask && !under_secret && (!exact_mask || is_ws_root) {
            // Re-allow `ro` even when `ro == ws_root` (e.g. root lakefile); strict-child
            // sensitive masks are re-denied immediately below.
            let pred = sbpl_path_predicate(&canon)?;
            out.push_str(&format!(
                "(allow file-read* file-read-data file-read-metadata file-test-existence {pred})\n"
            ));
            reallowed_ro.push(canon);
        }
    }
    for (host_src, _) in &spec.ro_file_mounts {
        let canon = canonical_or_owned(host_src);
        let under_secret = denied_secrets.iter().any(|s| canon.starts_with(s));
        if !under_secret {
            let esc = escape_sbpl_path(&canon)?;
            out.push_str(&format!(
                "(allow file-read* file-read-data file-read-metadata file-test-existence (literal \"{esc}\"))\n"
            ));
        }
    }
    let chdir_canon = canonical_or_owned(&spec.chdir);
    let chdir_under_mask = mask_canons.iter().any(|mp| chdir_canon.starts_with(mp));
    let chdir_under_secret = denied_secrets.iter().any(|s| chdir_canon.starts_with(s));
    if chdir_under_mask && !chdir_under_secret {
        let esc = escape_sbpl_path(&chdir_canon)?;
        out.push_str(&format!(
            "(allow file-read-metadata file-test-existence (literal \"{esc}\"))\n"
        ));
    }
    for mp_canon in &mask_canons {
        if reallowed_ro
            .iter()
            .any(|ro| mp_canon.starts_with(ro) && mp_canon != ro)
        {
            let esc = escape_sbpl_path(mp_canon)?;
            out.push_str(&format!(
                "(deny file-read* file-read-data file-read-metadata file-test-existence file-write* (subpath \"{esc}\"))\n"
            ));
        }
    }

    for rw in &spec.rw_paths {
        let canon = canonical_or_owned(rw);
        let pred = sbpl_path_predicate(&canon)?;
        out.push_str(&format!("(allow file-read* file-write* {pred})\n"));
    }

    out.push_str("(allow file-read* file-write* (literal \"/dev/null\"))\n");
    out.push_str("(allow file-read* file-write* (literal \"/dev/zero\"))\n");
    out.push_str("(allow file-read* file-write* (literal \"/dev/tty\"))\n");
    out.push_str("(allow file-read-data file-write-data (subpath \"/dev/fd\"))\n");

    // Seatbelt uses host tempdir `rw_paths` instead of Linux `bwrap` tmpfs; keep `work_tmpfs`
    // referenced so macOS non-test builds stay warning-free under `-D dead_code`.
    let _ = &spec.work_tmpfs;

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sandbox::{RunnerEnvProfile, SandboxSurface};

    #[test]
    fn seatbelt_worker_check_reallows_checks_and_card_after_workspace_mask() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().canonicalize().unwrap();
        let checks = ws.join("threads/t1/checks");
        let notes = ws.join("threads/t1/notes");
        let evidence = ws.join(".evidence");
        let card = ws.join("threads/t1/cards/c1.md");
        std::fs::create_dir_all(&checks).unwrap();
        std::fs::create_dir_all(&notes).unwrap();
        std::fs::create_dir_all(&evidence).unwrap();
        std::fs::create_dir_all(card.parent().unwrap()).unwrap();
        std::fs::write(&card, "+++\ntitle=\"x\"\n+++\n").unwrap();

        let spec = SandboxSpec {
            surface: SandboxSurface::WorkerCheck,
            network: NetworkPolicy::Deny,
            chdir: checks.clone(),
            ws_root_canon: Some(ws.clone()),
            ro_paths: vec![checks.clone()],
            rw_paths: Vec::new(),
            ro_file_mounts: vec![(card.clone(), card.clone())],
            mask_paths: vec![ws.clone(), evidence.clone(), notes.clone()],
            work_tmpfs: None,
            env_profile: RunnerEnvProfile::CheckScript,
            env_root: None,
        };
        let profile = build_seatbelt_profile(&spec, None, None, &[], &[], &[]).unwrap();
        let deny_ws_pos = profile
            .find(&format!("(deny file-read* file-read-data file-read-metadata file-test-existence file-write* (subpath \"{}\"))", ws.display()))
            .expect("must deny ws root");
        let allow_checks_pos = profile
            .rfind(&format!("(allow file-read* file-read-data file-read-metadata file-test-existence (subpath \"{}\"))", checks.display()))
            .expect("must re-allow checks dir after ws mask");
        let allow_card_pos = profile
            .rfind(&format!("(allow file-read* file-read-data file-read-metadata file-test-existence (literal \"{}\"))", card.display()))
            .expect("must re-allow target card literal after ws mask");
        assert!(allow_checks_pos > deny_ws_pos);
        assert!(allow_card_pos > deny_ws_pos);
        // Evidence and notes remain denied and are never re-allowed.
        assert!(!profile.contains(&format!("(allow file-read* file-read-data file-read-metadata file-test-existence (subpath \"{}\"))", evidence.display())));
        assert!(!profile.contains(&format!("(allow file-read* file-read-data file-read-metadata file-test-existence (subpath \"{}\"))", notes.display())));
    }
}
