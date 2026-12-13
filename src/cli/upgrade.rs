use crate::cli::serve::list_live_servers;
use crate::library::{SafePublicDnsResolver, bounded_gunzip, read_bounded_bytes};
use crate::workspace::Workspace;
use anyhow::{Context, Result, anyhow, bail};
use sha2::{Digest, Sha256};
use std::cmp::Ordering;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

const DEFAULT_REPO: &str = "ptem/autocrank";
const MAX_SUMS_BYTES: u64 = 1024 * 1024;
const MAX_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_UNPACKED_TAR_BYTES: u64 = 160 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum InstallKind {
    NixStore(PathBuf),
    CargoDevBuild(PathBuf),
    CargoInstalled(PathBuf),
    Prebuilt(PathBuf),
}

impl InstallKind {
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::NixStore(p)
            | Self::CargoDevBuild(p)
            | Self::CargoInstalled(p)
            | Self::Prebuilt(p) => p,
        }
    }

    pub(crate) fn label(&self) -> &'static str {
        match self {
            Self::NixStore(_) => "Nix store",
            Self::CargoDevBuild(_) => "local Cargo build",
            Self::CargoInstalled(_) => "Cargo install",
            Self::Prebuilt(_) => "prebuilt binary",
        }
    }

    pub(crate) fn update_hint(&self, has_flake_in_ws: bool, repo: &str) -> String {
        match self {
            Self::NixStore(_) => {
                if has_flake_in_ws {
                    "nix flake update autocrank".to_string()
                } else {
                    format!(
                        "nix profile upgrade autocrank (or `nix flake update autocrank` inside a Nix workspace, or `nix run github:{repo}`)"
                    )
                }
            }
            Self::CargoDevBuild(_) => "git pull && cargo build --release".to_string(),
            Self::CargoInstalled(_) => {
                format!("cargo install --git https://github.com/{repo} --locked")
            }
            Self::Prebuilt(_) => "autocrank upgrade".to_string(),
        }
    }
}

pub(crate) fn classify_install_path(raw_exe: &Path, canonical_exe: &Path) -> InstallKind {
    let is_nix = |p: &Path| {
        let s = p.to_string_lossy();
        s.starts_with("/nix/store/") || s.contains("/nix/store/")
    };
    if is_nix(canonical_exe) || is_nix(raw_exe) {
        return InstallKind::NixStore(canonical_exe.to_path_buf());
    }

    let comps: Vec<String> = canonical_exe
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    // Matches `.../target/{debug,release}/autocrank` or `.../target/<triple>/{debug,release}/autocrank`.
    if let Some(t_idx) = comps.iter().rposition(|c| c == "target") {
        let rest = &comps[t_idx + 1..];
        let is_direct = rest.len() == 2 && matches!(rest[0].as_str(), "debug" | "release");
        let is_triple = rest.len() == 3 && matches!(rest[1].as_str(), "debug" | "release");
        if is_direct || is_triple {
            return InstallKind::CargoDevBuild(canonical_exe.to_path_buf());
        }
    }

    let is_cargo_bin = |p: &Path| {
        if let Some(cargo_home) = std::env::var_os("CARGO_HOME")
            && !cargo_home.is_empty()
            && p.starts_with(PathBuf::from(cargo_home).join("bin"))
        {
            return true;
        }
        let c: Vec<String> = p
            .components()
            .map(|x| x.as_os_str().to_string_lossy().to_string())
            .collect();
        c.windows(2).any(|w| w[0] == ".cargo" && w[1] == "bin")
    };
    if is_cargo_bin(canonical_exe) || is_cargo_bin(raw_exe) {
        return InstallKind::CargoInstalled(canonical_exe.to_path_buf());
    }

    InstallKind::Prebuilt(canonical_exe.to_path_buf())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SemVer {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    pub pre: Option<String>,
}

impl Ord for SemVer {
    fn cmp(&self, other: &Self) -> Ordering {
        (self.major, self.minor, self.patch)
            .cmp(&(other.major, other.minor, other.patch))
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => a.cmp(b),
            })
    }
}

impl PartialOrd for SemVer {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

pub(crate) fn parse_version_tag(raw: &str) -> Result<(String, SemVer)> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.contains("..")
        || trimmed.contains('/')
        || trimmed.contains('\\')
    {
        bail!("invalid version tag `{raw}`");
    }
    let body = trimmed.strip_prefix('v').unwrap_or(trimmed);
    let (core, pre) = match body.split_once('-') {
        Some((c, p)) => {
            if p.is_empty()
                || !p
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
            {
                bail!("invalid prerelease tag in `{raw}`");
            }
            (c, Some(p.to_string()))
        }
        None => (body, None),
    };
    let mut parts = core.split('.');
    let major: u64 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow!("invalid semver `{raw}` (expected vMAJOR.MINOR.PATCH)"))?;
    let minor: u64 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow!("invalid semver `{raw}` (expected vMAJOR.MINOR.PATCH)"))?;
    let patch: u64 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| anyhow!("invalid semver `{raw}` (expected vMAJOR.MINOR.PATCH)"))?;
    if parts.next().is_some() {
        bail!("invalid semver `{raw}` (too many version components)");
    }
    let tag = match &pre {
        Some(p) => format!("v{major}.{minor}.{patch}-{p}"),
        None => format!("v{major}.{minor}.{patch}"),
    };
    Ok((
        tag,
        SemVer {
            major,
            minor,
            patch,
            pre,
        },
    ))
}

pub(crate) fn current_release_target() -> Option<&'static str> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Some("aarch64-apple-darwin")
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Some("x86_64-apple-darwin")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        Some("x86_64-unknown-linux-musl")
    } else if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("aarch64-unknown-linux-musl")
    } else {
        None
    }
}

fn resolve_repo() -> Result<String> {
    let raw = std::env::var("AUTOCRANK_REPO").unwrap_or_else(|_| DEFAULT_REPO.to_string());
    let trimmed = raw.trim();
    let Some((owner, name)) = trimmed.split_once('/') else {
        bail!("invalid AUTOCRANK_REPO `{trimmed}` (expected owner/repo)");
    };
    let valid_part = |s: &str| {
        !s.is_empty()
            && !s.contains("..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if !valid_part(owner) || !valid_part(name) || name.contains('/') {
        bail!("invalid AUTOCRANK_REPO `{trimmed}` (expected owner/repo)");
    }
    Ok(format!("{owner}/{name}"))
}

fn is_allowed_github_upgrade_url(u: &url::Url) -> bool {
    if u.scheme() != "https" {
        return false;
    }
    match u.host() {
        Some(url::Host::Domain(dom)) => {
            let low = dom.trim_end_matches('.').to_ascii_lowercase();
            low == "github.com"
                || low.ends_with(".github.com")
                || low.ends_with(".githubusercontent.com")
        }
        _ => false,
    }
}

fn build_upgrade_http_client(timeout_secs: u64, follow_redirects: bool) -> Result<reqwest::Client> {
    let redirect = if follow_redirects {
        reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.error("too many redirects")
            } else if !is_allowed_github_upgrade_url(attempt.url()) {
                attempt.error("blocked non-HTTPS or non-GitHub redirect target during upgrade")
            } else {
                attempt.follow()
            }
        })
    } else {
        reqwest::redirect::Policy::none()
    };
    Ok(reqwest::Client::builder()
        .user_agent(format!("autocrank/{}", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(timeout_secs))
        .dns_resolver(std::sync::Arc::new(SafePublicDnsResolver))
        .redirect(redirect)
        .build()?)
}

pub(crate) async fn resolve_latest_tag_from_url(
    client: &reqwest::Client,
    latest_url: &str,
) -> Result<(String, SemVer)> {
    let resp = client
        .get(latest_url)
        .send()
        .await
        .with_context(|| format!("failed querying latest release at {latest_url}"))?;
    let status = resp.status();
    let target_url = if status.is_redirection() {
        let loc = resp
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| {
                anyhow!("release redirect at {latest_url} was missing Location header")
            })?;
        let base = url::Url::parse(latest_url)?;
        base.join(loc)?.to_string()
    } else if status.is_success() {
        resp.url().to_string()
    } else {
        bail!("failed querying latest release at {latest_url} (HTTP {status})");
    };
    let raw_tag = target_url
        .rsplit_once("/releases/tag/")
        .map(|(_, t)| t.split(['?', '#']).next().unwrap_or(t))
        .ok_or_else(|| {
            anyhow!("no published release found at {latest_url} (resolved to `{target_url}`)")
        })?;
    parse_version_tag(raw_tag)
}

pub(crate) fn parse_sha256sums(text: &str, archive_name: &str) -> Result<String> {
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(digest) = parts.next() else {
            continue;
        };
        let Some(file_col) = parts.next() else {
            continue;
        };
        let clean_name = file_col.strip_prefix('*').unwrap_or(file_col);
        if clean_name == archive_name {
            if digest.len() != 64 || !digest.bytes().all(|b| b.is_ascii_hexdigit()) {
                bail!("malformed SHA-256 digest for `{archive_name}` in SHA256SUMS");
            }
            return Ok(digest.to_ascii_lowercase());
        }
    }
    bail!("SHA256SUMS does not contain an entry for `{archive_name}`")
}

fn parse_tar_octal(field: &[u8]) -> Option<u64> {
    if field.first().is_some_and(|&b| b & 0x80 != 0) {
        let mut v = u64::from(field[0] & 0x7f);
        for &b in &field[1..] {
            v = v.checked_shl(8)?.checked_add(u64::from(b))?;
        }
        return Some(v);
    }
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    let s = std::str::from_utf8(&field[..end]).ok()?.trim();
    if s.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(s, 8).ok()
}

fn verify_tar_header_checksum(hdr: &[u8; 512]) -> bool {
    let Some(expected) = parse_tar_octal(&hdr[148..156]) else {
        return false;
    };
    let mut unsigned_sum: u64 = 0;
    for (i, &b) in hdr.iter().enumerate() {
        let val = if (148..156).contains(&i) { b' ' } else { b };
        unsigned_sum += u64::from(val);
    }
    unsigned_sum == expected
}

fn parse_tar_cstr(field: &[u8]) -> String {
    let end = field.iter().position(|&b| b == 0).unwrap_or(field.len());
    String::from_utf8_lossy(&field[..end]).to_string()
}

fn parse_pax_path(payload: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(payload).ok()?;
    for line in text.lines() {
        if let Some((_, rest)) = line.split_once(' ')
            && let Some(path) = rest.strip_prefix("path=")
        {
            return Some(path.to_string());
        }
    }
    None
}

/// Extract a single exact regular file from an uncompressed tar buffer in memory.
/// Rejects symlinks, hardlinks, corrupt checksums, and path mismatches without touching disk.
pub(crate) fn extract_single_file_from_tar(
    tar_bytes: &[u8],
    expected_rel: &str,
) -> Result<Vec<u8>> {
    if tar_bytes.len() < 512 {
        bail!("release archive is not a valid tar file (too short)");
    }
    let mut offset = 0usize;
    let mut next_long_name: Option<String> = None;
    let mut next_pax_path: Option<String> = None;

    while offset + 512 <= tar_bytes.len() {
        let hdr: &[u8; 512] = tar_bytes[offset..offset + 512]
            .try_into()
            .map_err(|_| anyhow!("invalid tar header slice"))?;
        offset += 512;
        if hdr.iter().all(|&b| b == 0) {
            break;
        }
        if !verify_tar_header_checksum(hdr) {
            bail!("corrupt tar header checksum in release archive");
        }
        let size = parse_tar_octal(&hdr[124..136])
            .ok_or_else(|| anyhow!("invalid tar entry size in release archive"))?;
        let size_usize = usize::try_from(size)
            .map_err(|_| anyhow!("tar entry size overflows platform usize"))?;
        if offset.saturating_add(size_usize) > tar_bytes.len() {
            bail!("truncated tar entry in release archive");
        }
        let payload = &tar_bytes[offset..offset + size_usize];
        let padded = size_usize.div_ceil(512).saturating_mul(512);
        offset = offset.saturating_add(padded).min(tar_bytes.len());

        let typeflag = hdr[156];
        if typeflag == b'L' {
            next_long_name = Some(parse_tar_cstr(payload));
            continue;
        }
        if typeflag == b'x' {
            next_pax_path = parse_pax_path(payload);
            continue;
        }
        if typeflag == b'g' || typeflag == b'K' {
            continue;
        }

        let raw_name = if let Some(p) = next_pax_path.take() {
            next_long_name = None;
            p
        } else if let Some(l) = next_long_name.take() {
            l
        } else {
            let name = parse_tar_cstr(&hdr[0..100]);
            let prefix = if &hdr[257..262] == b"ustar" {
                parse_tar_cstr(&hdr[345..500])
            } else {
                String::new()
            };
            if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            }
        };

        let norm = raw_name.trim_start_matches("./");
        if (typeflag == b'0' || typeflag == 0) && norm == expected_rel {
            return Ok(payload.to_vec());
        }
    }

    bail!("release archive is missing expected binary `{expected_rel}`")
}

pub(crate) async fn download_and_verify_release_binary(
    client: &reqwest::Client,
    download_base_url: &str,
    tag: &str,
    target: &str,
) -> Result<Vec<u8>> {
    let base = download_base_url.trim_end_matches('/');
    let archive = format!("autocrank-{tag}-{target}.tar.gz");
    let sums_url = format!("{base}/SHA256SUMS");
    let archive_url = format!("{base}/{archive}");

    let sums_resp = client
        .get(&sums_url)
        .send()
        .await
        .with_context(|| format!("failed downloading {sums_url}"))?;
    if !sums_resp.status().is_success() {
        bail!(
            "failed downloading {sums_url} (HTTP {})",
            sums_resp.status()
        );
    }
    let sums_bytes = read_bounded_bytes(sums_resp, MAX_SUMS_BYTES, "SHA256SUMS").await?;
    let sums_text = String::from_utf8(sums_bytes).context("SHA256SUMS is not valid UTF-8")?;
    let expected_sha = parse_sha256sums(&sums_text, &archive)?;

    let arch_resp = client
        .get(&archive_url)
        .send()
        .await
        .with_context(|| format!("failed downloading {archive_url}"))?;
    if !arch_resp.status().is_success() {
        bail!(
            "failed downloading {archive_url} (HTTP {})",
            arch_resp.status()
        );
    }
    let archive_bytes = read_bounded_bytes(arch_resp, MAX_ARCHIVE_BYTES, &archive).await?;
    let actual_sha = hex::encode(Sha256::digest(&archive_bytes));
    if actual_sha != expected_sha {
        bail!(
            "SHA-256 mismatch for {archive}: expected {expected_sha}, got {actual_sha} (aborted without replacing binary)"
        );
    }

    let tar_bytes = bounded_gunzip(&archive_bytes, MAX_UNPACKED_TAR_BYTES)
        .await?
        .ok_or_else(|| anyhow!("downloaded release `{archive}` is not a valid gzip archive"))?;
    let expected_rel = format!("autocrank-{tag}-{target}/autocrank");
    extract_single_file_from_tar(&tar_bytes, &expected_rel)
}

pub(crate) fn atomic_replace_binary(
    target_path: &Path,
    binary_bytes: &[u8],
    verify_version_cmd: bool,
) -> Result<Option<String>> {
    let parent = target_path.parent().ok_or_else(|| {
        anyhow!(
            "cannot resolve install directory for {}",
            target_path.display()
        )
    })?;
    let mut tmp = tempfile::Builder::new()
        .prefix(".autocrank-upgrade-")
        .tempfile_in(parent)
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::PermissionDenied {
                anyhow!(
                    "cannot write to {} (permission denied); re-run with appropriate permissions or reinstall to ~/.local/bin",
                    parent.display()
                )
            } else {
                anyhow!("failed creating staging file in {}: {e}", parent.display())
            }
        })?;
    tmp.write_all(binary_bytes)
        .with_context(|| format!("failed writing staged binary in {}", parent.display()))?;
    tmp.as_file().sync_all()?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let perms = fs::Permissions::from_mode(0o755);
        fs::set_permissions(tmp.path(), perms)?;
    }

    // Close the writable file descriptor before executing on Linux to avoid ETXTBSY.
    let temp_path = tmp.into_temp_path();
    let reported_version = if verify_version_cmd {
        // Retry briefly on transient Linux ETXTBSY (can happen if another thread in a
        // multi-threaded process forked before `into_temp_path()` closed the write fd).
        let mut attempt = 0u32;
        let out = loop {
            match Command::new(&temp_path)
                .arg("--version")
                .stdin(Stdio::null())
                .output()
            {
                Ok(o) => break o,
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 6 => {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(10 * u64::from(attempt)));
                }
                Err(e) => {
                    return Err(e).with_context(|| {
                        format!("staged binary failed to execute ({})", temp_path.display())
                    });
                }
            }
        };
        if !out.status.success() {
            bail!(
                "staged binary `--version` failed (exit {:?}): {}",
                out.status.code(),
                String::from_utf8_lossy(&out.stderr).trim()
            );
        }
        let ver_line = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !ver_line.to_ascii_lowercase().contains("autocrank") {
            bail!("staged binary `--version` returned unexpected output: `{ver_line}`");
        }
        Some(ver_line)
    } else {
        None
    };

    temp_path
        .persist(target_path)
        .map_err(|e| anyhow!("failed replacing {}: {}", target_path.display(), e.error))?;
    Ok(reported_version)
}

fn detect_workspace_root(cli_root: Option<PathBuf>) -> Option<PathBuf> {
    if let Some(r) = cli_root {
        return r.join("project.toml").is_file().then_some(r);
    }
    let cwd = std::env::current_dir().ok()?;
    Workspace::find_root(&cwd).ok()
}

fn run_harness_refresh(exe: &Path, ws_root: &Path) -> Result<()> {
    let out = Command::new(exe)
        .arg("--root")
        .arg(ws_root)
        .args(["setup-harness", "--force"])
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("failed running `{} setup-harness --force`", exe.display()))?;
    if !out.status.success() {
        bail!(
            "harness refresh failed (exit {:?}): {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    if !stdout.trim().is_empty() {
        print!("{stdout}");
    }
    Ok(())
}

pub(crate) async fn run_upgrade_command(
    cli_root: Option<PathBuf>,
    check: bool,
    version: Option<String>,
    refresh_harness: bool,
) -> Result<()> {
    let repo = resolve_repo()?;
    let raw_exe = std::env::current_exe().context("cannot determine current autocrank binary")?;
    let canonical_exe = raw_exe.canonicalize().unwrap_or_else(|_| raw_exe.clone());
    let install_kind = classify_install_path(&raw_exe, &canonical_exe);

    let ws_root = detect_workspace_root(cli_root);
    let has_flake_in_ws = ws_root
        .as_ref()
        .is_some_and(|r| r.join("flake.nix").is_file())
        || std::env::current_dir()
            .ok()
            .is_some_and(|d| d.join("flake.nix").is_file());

    let (current_tag, current_ver) = parse_version_tag(env!("CARGO_PKG_VERSION"))?;

    if !matches!(install_kind, InstallKind::Prebuilt(_)) && !check {
        println!(
            "autocrank {current_tag} is managed by {} ({}).",
            install_kind.label(),
            install_kind.path().display()
        );
        println!(
            "Update with: {}",
            install_kind.update_hint(has_flake_in_ws, &repo)
        );
        if refresh_harness {
            if let Some(ref ws) = ws_root {
                run_harness_refresh(&canonical_exe, ws)?;
            } else {
                bail!(
                    "`--refresh-harness` requires running inside an autocrank workspace (or passing `--root <path>`)"
                );
            }
        }
        return Ok(());
    }

    let (target_tag, target_ver) = if let Some(ref explicit) = version {
        parse_version_tag(explicit)?
    } else {
        let client = build_upgrade_http_client(30, false)?;
        let latest_url = format!("https://github.com/{repo}/releases/latest");
        resolve_latest_tag_from_url(&client, &latest_url).await?
    };

    if check {
        println!(
            "Current: {current_tag} ({} at {})",
            install_kind.label(),
            install_kind.path().display()
        );
        match target_ver.cmp(&current_ver) {
            Ordering::Greater => {
                println!("Latest:  {target_tag} (update available)");
                println!(
                    "Update:  {}",
                    install_kind.update_hint(has_flake_in_ws, &repo)
                );
            }
            Ordering::Equal => {
                println!("Latest:  {target_tag} (up to date)");
            }
            Ordering::Less => {
                println!("Target:  {target_tag} (older than current {current_tag})");
            }
        }
        return Ok(());
    }

    let InstallKind::Prebuilt(target_path) = install_kind else {
        unreachable!("handled non-prebuilt install kinds above");
    };

    match target_ver.cmp(&current_ver) {
        Ordering::Equal => {
            println!("Already up to date ({current_tag}).");
            if refresh_harness {
                if let Some(ref ws) = ws_root {
                    run_harness_refresh(&target_path, ws)?;
                } else {
                    bail!(
                        "`--refresh-harness` requires running inside an autocrank workspace (or passing `--root <path>`)"
                    );
                }
            }
            return Ok(());
        }
        Ordering::Less if version.is_none() => {
            println!(
                "Current version {current_tag} is newer than latest release {target_tag} (pass `--version {target_tag}` to downgrade)."
            );
            return Ok(());
        }
        Ordering::Less => {
            println!("Downgrading autocrank {current_tag} -> {target_tag}...");
        }
        Ordering::Greater => {
            println!("Upgrading autocrank {current_tag} -> {target_tag}...");
        }
    }

    let target_triple = current_release_target().ok_or_else(|| {
        anyhow!(
            "no prebuilt release archive for this platform; install from source with: cargo install --git https://github.com/{repo} --locked"
        )
    })?;

    let download_client = build_upgrade_http_client(120, true)?;
    let download_base = format!("https://github.com/{repo}/releases/download/{target_tag}");
    let binary_bytes = download_and_verify_release_binary(
        &download_client,
        &download_base,
        &target_tag,
        target_triple,
    )
    .await?;

    let reported = atomic_replace_binary(&target_path, &binary_bytes, true)?;
    println!(
        "Installed {} at {}",
        reported.as_deref().unwrap_or(&target_tag),
        target_path.display()
    );

    if refresh_harness {
        if let Some(ref ws) = ws_root {
            run_harness_refresh(&target_path, ws)?;
        } else {
            println!(
                "Note: not inside an autocrank workspace; run `autocrank setup-harness --force` inside each workspace to refresh skills and hooks."
            );
        }
    } else if ws_root.is_some() {
        println!(
            "Tip: run `autocrank setup-harness --force` in this workspace to refresh AGENTS.md, skills, and hooks for {target_tag}."
        );
    } else {
        println!(
            "Tip: inside existing workspaces, run `autocrank setup-harness --force` to refresh AGENTS.md, skills, and hooks."
        );
    }

    let live = list_live_servers();
    if !live.is_empty() {
        println!(
            "Note: {} running autocrank server(s) detected; run `autocrank serve restart` to pick up {target_tag}.",
            live.len()
        );
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_ustar_entry(name: &str, typeflag: u8, data: &[u8]) -> Vec<u8> {
        let mut hdr = [0u8; 512];
        let nb = name.as_bytes();
        hdr[..nb.len()].copy_from_slice(nb);
        hdr[100..108].copy_from_slice(b"0000755\0");
        hdr[108..116].copy_from_slice(b"0000000\0");
        hdr[116..124].copy_from_slice(b"0000000\0");
        let sz = format!("{:011o}\0", data.len());
        hdr[124..136].copy_from_slice(sz.as_bytes());
        hdr[136..148].copy_from_slice(b"00000000000\0");
        hdr[148..156].copy_from_slice(b"        ");
        hdr[156] = typeflag;
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        let sum: u64 = hdr.iter().map(|&b| u64::from(b)).sum();
        let chk = format!("{sum:06o}\0 ");
        hdr[148..156].copy_from_slice(chk.as_bytes());

        let mut out = hdr.to_vec();
        out.extend_from_slice(data);
        let pad = (512 - (data.len() % 512)) % 512;
        out.extend(std::iter::repeat_n(0u8, pad));
        out
    }

    #[test]
    fn classify_install_path_detects_nix_cargo_dev_cargo_bin_and_prebuilt() {
        assert!(matches!(
            classify_install_path(
                Path::new("/home/u/.nix-profile/bin/autocrank"),
                Path::new("/nix/store/abc-autocrank-0.2.3/bin/autocrank")
            ),
            InstallKind::NixStore(_)
        ));
        assert!(matches!(
            classify_install_path(
                Path::new("/repo/target/debug/autocrank"),
                Path::new("/repo/target/debug/autocrank")
            ),
            InstallKind::CargoDevBuild(_)
        ));
        assert!(matches!(
            classify_install_path(
                Path::new("/repo/target/x86_64-unknown-linux-musl/release/autocrank"),
                Path::new("/repo/target/x86_64-unknown-linux-musl/release/autocrank")
            ),
            InstallKind::CargoDevBuild(_)
        ));
        assert!(matches!(
            classify_install_path(
                Path::new("/home/u/.cargo/bin/autocrank"),
                Path::new("/home/u/.cargo/bin/autocrank")
            ),
            InstallKind::CargoInstalled(_)
        ));
        assert!(matches!(
            classify_install_path(
                Path::new("/home/u/.local/bin/autocrank"),
                Path::new("/home/u/.local/bin/autocrank")
            ),
            InstallKind::Prebuilt(_)
        ));
    }

    #[test]
    fn semver_parsing_ordering_and_sha256sums_verification_work() {
        let (t1, v1) = parse_version_tag("0.2.3").unwrap();
        let (t2, v2) = parse_version_tag("v0.2.4").unwrap();
        let (t3, v3) = parse_version_tag("v0.2.4-rc1").unwrap();
        assert_eq!(t1, "v0.2.3");
        assert_eq!(t2, "v0.2.4");
        assert_eq!(t3, "v0.2.4-rc1");
        assert!(v1 < v3);
        assert!(v3 < v2);
        assert!(parse_version_tag("v0.2/evil").is_err());
        assert!(parse_version_tag("v0.2..3").is_err());

        let digest = "a".repeat(64);
        let sums = format!(
            "{digest}  autocrank-v0.2.4-x86_64-unknown-linux-musl.tar.gz\n\
             {} *autocrank-v0.2.4-aarch64-apple-darwin.tar.gz\n",
            "b".repeat(64)
        );
        assert_eq!(
            parse_sha256sums(&sums, "autocrank-v0.2.4-x86_64-unknown-linux-musl.tar.gz").unwrap(),
            digest
        );
        assert_eq!(
            parse_sha256sums(&sums, "autocrank-v0.2.4-aarch64-apple-darwin.tar.gz").unwrap(),
            "b".repeat(64)
        );
        assert!(parse_sha256sums(&sums, "missing.tar.gz").is_err());
        assert!(parse_sha256sums("nothex  foo.tar.gz\n", "foo.tar.gz").is_err());
    }

    #[test]
    fn extract_single_file_from_tar_ignores_symlinks_and_extracts_exact_regular_file() {
        let mut tar = Vec::new();
        tar.extend_from_slice(&make_ustar_entry(
            "autocrank-v0.2.4-test/autocrank",
            b'2', // symlink must be ignored
            b"",
        ));
        tar.extend_from_slice(&make_ustar_entry(
            "autocrank-v0.2.4-test/README.md",
            b'0',
            b"readme",
        ));
        tar.extend_from_slice(&make_ustar_entry(
            "./autocrank-v0.2.4-test/autocrank",
            b'0',
            b"FAKE_BIN_BYTES",
        ));
        tar.extend_from_slice(&[0u8; 1024]);

        let bytes = extract_single_file_from_tar(&tar, "autocrank-v0.2.4-test/autocrank").unwrap();
        assert_eq!(bytes, b"FAKE_BIN_BYTES");
        assert!(extract_single_file_from_tar(&tar, "other/autocrank").is_err());
    }

    #[tokio::test]
    async fn download_verify_and_atomic_swap_work_against_local_mock_release() {
        use axum::{Router, http::StatusCode, response::Redirect, routing::get};

        let tag = "v9.9.9";
        let target = "test-target";
        let rel = format!("autocrank-{tag}-{target}/autocrank");
        let fake_script = b"#!/bin/sh\necho 'autocrank 9.9.9'\n";

        let mut tar = make_ustar_entry(&rel, b'0', fake_script);
        tar.extend_from_slice(&[0u8; 1024]);

        // Gzip using `gzip -c` (same POSIX tool as bounded_gunzip).
        let mut gz_child = Command::new("gzip")
            .arg("-c")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        gz_child.stdin.take().unwrap().write_all(&tar).unwrap();
        let gz_bytes = gz_child.wait_with_output().unwrap().stdout;
        let archive_name = format!("autocrank-{tag}-{target}.tar.gz");
        let good_sha = hex::encode(Sha256::digest(&gz_bytes));
        let good_sums = format!("{good_sha}  {archive_name}\n");
        let bad_sums = format!("{}  {archive_name}\n", "0".repeat(64));

        let gz_clone = gz_bytes.clone();
        let good_sums_clone = good_sums.clone();
        let bad_sums_clone = bad_sums.clone();
        let archive_route = format!("/good/{archive_name}");
        let bad_archive_route = format!("/bad/{archive_name}");

        let app = Router::new()
            .route(
                "/releases/latest",
                get(|| async { Redirect::temporary("/releases/tag/v9.9.9") }),
            )
            .route(
                "/good/SHA256SUMS",
                get(move || {
                    let s = good_sums_clone.clone();
                    async move { (StatusCode::OK, s) }
                }),
            )
            .route(
                &archive_route,
                get(move || {
                    let b = gz_clone.clone();
                    async move { (StatusCode::OK, b) }
                }),
            )
            .route(
                "/bad/SHA256SUMS",
                get(move || {
                    let s = bad_sums_clone.clone();
                    async move { (StatusCode::OK, s) }
                }),
            )
            .route(
                &bad_archive_route,
                get(move || {
                    let b = gz_bytes.clone();
                    async move { (StatusCode::OK, b) }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let no_redir = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap();
        let (resolved_tag, resolved_ver) =
            resolve_latest_tag_from_url(&no_redir, &format!("http://{addr}/releases/latest"))
                .await
                .unwrap();
        assert_eq!(resolved_tag, "v9.9.9");
        assert_eq!(resolved_ver.major, 9);

        let client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap();
        // Bad checksum must fail closed!
        let bad_err =
            download_and_verify_release_binary(&client, &format!("http://{addr}/bad"), tag, target)
                .await
                .unwrap_err()
                .to_string();
        assert!(bad_err.contains("SHA-256 mismatch"), "got: {bad_err}");

        // Good checksum downloads, unpacks, and atomically replaces!
        let bin = download_and_verify_release_binary(
            &client,
            &format!("http://{addr}/good"),
            tag,
            target,
        )
        .await
        .unwrap();
        assert_eq!(bin, fake_script);

        let td = tempfile::tempdir().unwrap();
        let target_bin = td.path().join("autocrank");
        fs::write(&target_bin, b"old-binary").unwrap();
        let ver_out = atomic_replace_binary(&target_bin, &bin, true)
            .unwrap()
            .unwrap();
        assert_eq!(ver_out, "autocrank 9.9.9");
        assert_eq!(fs::read(&target_bin).unwrap(), fake_script);

        srv.abort();
    }
}
