use crate::cli::resolve_root;
use crate::web::types::AccessMode;
use crate::web::{serve_on_listener, validate_serve_bind_policy};
use crate::workspace::{Workspace, find_executable};
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use clap::Subcommand;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const ENV_STATE_DIR: &str = "AUTOCRANK_STATE_DIR";
const ENV_SERVE_BG: &str = "AUTOCRANK_SERVE_BG";
const ENV_SERVE_INSTANCE_ID: &str = "AUTOCRANK_SERVE_INSTANCE_ID";
const ENV_SERVE_LOG_PATH: &str = "AUTOCRANK_SERVE_LOG_PATH";

#[derive(Subcommand)]
pub(crate) enum ServeAction {
    /// List running autocrank serve instances and prune stale entries
    Status {
        /// Emit machine-readable JSON
        #[arg(long)]
        json: bool,
    },
    /// Stop a running autocrank serve instance (by --port, active workspace, or --all)
    Stop {
        /// Stop the server listening on this port
        #[arg(long, conflicts_with = "all")]
        port: Option<u16>,
        /// Stop all running autocrank serve instances
        #[arg(long, conflicts_with = "port")]
        all: bool,
    },
    /// Restart a running autocrank serve instance in the background with its saved flags
    Restart {
        /// Restart the server listening on this port
        #[arg(long)]
        port: Option<u16>,
    },
}

pub(crate) struct ServeCliArgs {
    pub action: Option<ServeAction>,
    pub host: String,
    pub port: u16,
    pub read_only: bool,
    pub allow_hosts: Vec<String>,
    pub replace: bool,
    pub background: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ServerEntry {
    pub pid: u32,
    pub port: u16,
    pub host: String,
    pub workspace: PathBuf,
    pub started_at: String,
    #[serde(default)]
    pub read_only: bool,
    #[serde(default)]
    pub allow_hosts: Vec<String>,
    #[serde(default)]
    pub background: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_path: Option<PathBuf>,
    #[serde(default)]
    pub instance_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_start_ticks: Option<u64>,
}

impl ServerEntry {
    pub(crate) fn url(&self) -> String {
        let bare = self
            .host
            .trim()
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(self.host.trim());
        let formatted = match bare.parse::<std::net::IpAddr>() {
            Ok(std::net::IpAddr::V6(v6)) => format!("[{v6}]"),
            _ => bare.to_string(),
        };
        format!("http://{formatted}:{}", self.port)
    }
}

#[cfg(unix)]
fn current_unix_uid() -> Option<u32> {
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(md) = fs::metadata("/proc/self") {
            return Some(md.uid());
        }
    }
    Command::new("id")
        .arg("-u")
        .stdin(Stdio::null())
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            String::from_utf8_lossy(&o.stdout)
                .trim()
                .parse::<u32>()
                .ok()
        })
}

fn server_registry_candidates() -> Vec<PathBuf> {
    if let Some(explicit) = std::env::var_os(ENV_STATE_DIR)
        && !explicit.is_empty()
    {
        return vec![PathBuf::from(explicit).join("servers")];
    }
    let mut cands = Vec::new();
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME")
        && !xdg.is_empty()
    {
        cands.push(PathBuf::from(xdg).join("autocrank").join("servers"));
    }
    if let Some(home) = std::env::var_os("HOME")
        && !home.is_empty()
    {
        cands.push(
            PathBuf::from(home)
                .join(".local")
                .join("state")
                .join("autocrank")
                .join("servers"),
        );
    }
    if let Some(runtime) = std::env::var_os("XDG_RUNTIME_DIR")
        && !runtime.is_empty()
    {
        cands.push(PathBuf::from(runtime).join("autocrank").join("servers"));
    }
    #[cfg(unix)]
    if let Some(uid) = current_unix_uid() {
        cands.push(std::env::temp_dir().join(format!("autocrank-servers-{uid}")));
    } else {
        cands.push(std::env::temp_dir().join("autocrank-servers"));
    }
    #[cfg(not(unix))]
    cands.push(std::env::temp_dir().join("autocrank-servers"));
    cands
}

fn is_owned_non_symlink_dir(dir: &Path) -> bool {
    let Ok(md) = fs::symlink_metadata(dir) else {
        return false;
    };
    if md.file_type().is_symlink() || !md.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let Some(uid) = current_unix_uid() else {
            return false;
        };
        if md.uid() != uid || (md.permissions().mode() & 0o022) != 0 {
            return false;
        }
        if let Some(parent) = dir.parent()
            && parent.file_name().is_some_and(|n| n == "autocrank")
            && let Ok(pmd) = fs::symlink_metadata(parent)
            && (pmd.file_type().is_symlink()
                || !pmd.is_dir()
                || pmd.uid() != uid
                || (pmd.permissions().mode() & 0o022) != 0)
        {
            return false;
        }
    }
    true
}

/// Scan all valid candidate registry directories for live servers (so read-only `$HOME` fallbacks
/// are always discovered by `serve status`, `serve stop`, and `serve restart`).
fn list_live_servers_across_dirs(dirs: &[PathBuf]) -> (Vec<(PathBuf, ServerEntry)>, usize) {
    let mut live: Vec<(PathBuf, ServerEntry)> = Vec::new();
    let mut seen: std::collections::BTreeSet<(u16, u32, String)> =
        std::collections::BTreeSet::new();
    let mut pruned = 0usize;
    for dir in dirs {
        if !is_owned_non_symlink_dir(dir) {
            continue;
        }
        let (dir_live, dir_pruned) = list_live_servers_in(dir);
        pruned += dir_pruned;
        for entry in dir_live {
            let key = (entry.port, entry.pid, entry.instance_id.clone());
            if seen.insert(key) {
                live.push((dir.clone(), entry));
            }
        }
    }
    live.sort_by_key(|(_, e)| e.port);
    (live, pruned)
}

fn ensure_writable_private_dir(dir: &Path) -> Result<()> {
    ensure_private_dir(dir)?;
    tempfile::Builder::new()
        .prefix(".autocrank-probe-")
        .tempfile_in(dir)
        .with_context(|| format!("verify writable state dir {}", dir.display()))?;
    Ok(())
}

fn resolve_writable_server_registry_dir() -> Result<PathBuf> {
    let cands = server_registry_candidates();
    let mut last_err = None;
    for cand in cands {
        match ensure_writable_private_dir(&cand) {
            Ok(()) => return Ok(cand),
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| anyhow!("no writable server registry directory available")))
}

fn ensure_private_dir(dir: &Path) -> Result<()> {
    if let Ok(md) = fs::symlink_metadata(dir)
        && (md.file_type().is_symlink() || !md.is_dir())
    {
        bail!(
            "refusing to use non-directory or symlink state path {}",
            dir.display()
        );
    }

    // Collect the chain of missing trailing components so every directory we create is born
    // with `0o700` atomically (no `0o755` umask race window), while checking ancestor safety.
    let mut to_create: Vec<PathBuf> = Vec::new();
    let mut cur = dir.to_path_buf();
    while fs::symlink_metadata(&cur).is_err() {
        to_create.push(cur.clone());
        let Some(parent) = cur.parent() else {
            break;
        };
        if parent.as_os_str().is_empty() || parent == cur {
            break;
        }
        cur = parent.to_path_buf();
    }

    #[cfg(unix)]
    let expected_uid = current_unix_uid()
        .ok_or_else(|| anyhow!("cannot determine current Unix UID for private state dir"))?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        if !cur.as_os_str().is_empty()
            && let Ok(anc_md) = fs::symlink_metadata(&cur)
        {
            let anc_mode = anc_md.permissions().mode();
            // Reject ancestors owned by another non-root user, or root-owned world-writable
            // directories missing the sticky bit (allowing `/tmp` sticky `1777`).
            if anc_md.uid() != expected_uid && anc_md.uid() != 0 {
                bail!(
                    "refusing to use state directory under ancestor {} owned by uid {} (expected {})",
                    cur.display(),
                    anc_md.uid(),
                    expected_uid
                );
            }
            if anc_md.uid() != expected_uid && (anc_mode & 0o002) != 0 && (anc_mode & 0o1000) == 0 {
                bail!(
                    "refusing to use state directory under world-writable non-sticky parent {}",
                    cur.display()
                );
            }
            if cur.file_name().is_some_and(|n| n == "autocrank") {
                if anc_md.file_type().is_symlink() || !anc_md.is_dir() {
                    bail!(
                        "refusing to use symlink or non-directory ancestor {}",
                        cur.display()
                    );
                }
                if anc_md.uid() != expected_uid {
                    bail!(
                        "refusing to use ancestor {} owned by uid {} (expected {})",
                        cur.display(),
                        anc_md.uid(),
                        expected_uid
                    );
                }
            }
        }
        let mut builder = fs::DirBuilder::new();
        builder.mode(0o700);
        for sub in to_create.into_iter().rev() {
            match builder.create(&sub) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e).with_context(|| format!("create {}", sub.display())),
            }
            let smd = fs::symlink_metadata(&sub)
                .with_context(|| format!("stat created {}", sub.display()))?;
            if smd.file_type().is_symlink() || !smd.is_dir() || smd.uid() != expected_uid {
                bail!("refusing unsafe newly created state path {}", sub.display());
            }
            fs::set_permissions(&sub, fs::Permissions::from_mode(0o700))
                .with_context(|| format!("chmod 0700 {}", sub.display()))?;
        }
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir).with_context(|| format!("create {}", dir.display()))?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        if let Some(parent) = dir.parent()
            && parent.file_name().is_some_and(|n| n == "autocrank")
        {
            let pmd = fs::symlink_metadata(parent)
                .with_context(|| format!("stat {}", parent.display()))?;
            if pmd.file_type().is_symlink() || !pmd.is_dir() || pmd.uid() != expected_uid {
                bail!(
                    "refusing unsafe state ancestor directory {}",
                    parent.display()
                );
            }
            if (pmd.permissions().mode() & 0o022) != 0 {
                fs::set_permissions(parent, fs::Permissions::from_mode(0o700))
                    .with_context(|| format!("chmod 0700 {}", parent.display()))?;
            }
        }
        let md = fs::symlink_metadata(dir).with_context(|| format!("stat {}", dir.display()))?;
        if md.file_type().is_symlink() || !md.is_dir() {
            bail!(
                "refusing to use non-directory or symlink state path {}",
                dir.display()
            );
        }
        if md.uid() != expected_uid {
            bail!(
                "refusing to use state directory {} owned by uid {} (expected {})",
                dir.display(),
                md.uid(),
                expected_uid
            );
        }
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("chmod 0700 {}", dir.display()))?;
        let after =
            fs::symlink_metadata(dir).with_context(|| format!("verify {}", dir.display()))?;
        if after.file_type().is_symlink()
            || !after.is_dir()
            || after.uid() != expected_uid
            || (after.mode() & 0o077) != 0
        {
            bail!(
                "state directory {} permissions {:o} are not private (expected 0700)",
                dir.display(),
                after.mode() & 0o777
            );
        }
    }
    Ok(())
}

fn open_private_server_log(log_path: &Path) -> Result<fs::File> {
    if let Ok(md) = fs::symlink_metadata(log_path) {
        if md.file_type().is_symlink() || !md.is_file() {
            bail!(
                "refusing to write server log to symlink or non-regular file {}",
                log_path.display()
            );
        }
        fs::remove_file(log_path)
            .with_context(|| format!("remove prior server log {}", log_path.display()))?;
    }
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let file = opts
        .open(log_path)
        .with_context(|| format!("failed opening server log {}", log_path.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .with_context(|| format!("chmod 0600 {}", log_path.display()))?;
    }
    Ok(file)
}

fn entry_file_path(state_dir: &Path, port: u16) -> PathBuf {
    state_dir.join(format!("port-{port}.json"))
}

fn generate_instance_id() -> String {
    let mut buf = [0u8; 8];
    if getrandom::fill(&mut buf).is_ok() {
        hex::encode(buf)
    } else {
        format!(
            "{:x}-{:x}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        )
    }
}

fn read_entry(path: &Path) -> Option<ServerEntry> {
    let raw = fs::read_to_string(path).ok()?;
    serde_json::from_str(&raw).ok()
}

fn remove_entry_if_matches(state_dir: &Path, port: u16, pid: u32, instance_id: &str) {
    let path = entry_file_path(state_dir, port);
    if let Some(existing) = read_entry(&path)
        && existing.pid == pid
        && existing.instance_id == instance_id
    {
        let _ = fs::remove_file(&path);
    }
}

struct ServerRegistrationGuard {
    state_dir: PathBuf,
    port: u16,
    pid: u32,
    instance_id: String,
}

impl Drop for ServerRegistrationGuard {
    fn drop(&mut self) {
        remove_entry_if_matches(&self.state_dir, self.port, self.pid, &self.instance_id);
    }
}

fn is_autocrank_exe_token(tok: &str) -> bool {
    let base = Path::new(tok)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(tok)
        .to_ascii_lowercase();
    base == "autocrank" || base.starts_with("autocrank-") || base.starts_with("autocrank.")
}

fn is_nohup_exe_token(tok: &str) -> bool {
    Path::new(tok)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or(tok)
        .eq_ignore_ascii_case("nohup")
}

/// Pure classifier for whether a process argv belongs to a running `autocrank serve` instance
/// (anchored strictly to `argv[0]`, or `argv[1]` under `nohup`, and explicitly excluding
/// `serve status`, `serve stop`, and `serve restart` helper commands).
pub(crate) fn cmdline_looks_like_autocrank_serve(argv: &[String]) -> bool {
    let Some(first) = argv.first() else {
        return false;
    };
    let start_idx = if is_autocrank_exe_token(first) {
        1
    } else if is_nohup_exe_token(first) && argv.get(1).is_some_and(|t| is_autocrank_exe_token(t)) {
        2
    } else {
        return false;
    };
    let mut i = start_idx;
    while i < argv.len() {
        let tok = argv[i].as_str();
        if tok == "--root" || tok == "-r" {
            i += 2;
            continue;
        }
        if tok.starts_with("--root=") {
            i += 1;
            continue;
        }
        if tok.starts_with('-') {
            i += 1;
            continue;
        }
        if tok != "serve" {
            return false;
        }
        let next_arg = argv.get(i + 1).map(String::as_str);
        return !matches!(next_arg, Some("status" | "stop" | "restart"));
    }
    false
}

fn resolve_argv_root_matches(val: &str, entry: &ServerEntry, proc_cwd: Option<&Path>) -> bool {
    let raw = PathBuf::from(val);
    let resolved = if raw.is_absolute() {
        raw
    } else if let Some(cwd) = proc_cwd {
        cwd.join(raw)
    } else {
        // Non-Linux platforms do not expose `/proc/<pid>/cwd`; avoid comparing a remote
        // relative `--root` against the caller's working directory and falsely pruning live servers.
        return true;
    };
    let cand = resolved.canonicalize().unwrap_or(resolved);
    let want = entry
        .workspace
        .canonicalize()
        .unwrap_or_else(|_| entry.workspace.clone());
    cand == want
}

fn cmdline_matches_entry(argv: &[String], entry: &ServerEntry, proc_cwd: Option<&Path>) -> bool {
    if !cmdline_looks_like_autocrank_serve(argv) {
        return false;
    }
    let mut i = 1usize;
    while i < argv.len() {
        let tok = argv[i].as_str();
        if tok == "--port" || tok == "-p" {
            let Some(val) = argv.get(i + 1) else {
                return false;
            };
            let Ok(p) = val.parse::<u16>() else {
                return false;
            };
            if p != 0 && p != entry.port {
                return false;
            }
            i += 2;
            continue;
        }
        if let Some(val) = tok.strip_prefix("--port=") {
            let Ok(p) = val.parse::<u16>() else {
                return false;
            };
            if p != 0 && p != entry.port {
                return false;
            }
        } else if tok == "--root" || tok == "-r" {
            let Some(val) = argv.get(i + 1) else {
                return false;
            };
            if !resolve_argv_root_matches(val, entry, proc_cwd) {
                return false;
            }
            i += 2;
            continue;
        } else if let Some(val) = tok.strip_prefix("--root=")
            && !resolve_argv_root_matches(val, entry, proc_cwd)
        {
            return false;
        }
        i += 1;
    }
    true
}

#[cfg(any(target_os = "linux", test))]
fn parse_linux_stat_start_ticks(stat: &str) -> Option<(char, u64)> {
    let (_, after_comm) = stat.rsplit_once(')')?;
    let fields: Vec<&str> = after_comm.split_whitespace().collect();
    let state = fields.first()?.chars().next()?;
    let start_ticks = fields.get(19)?.parse::<u64>().ok()?;
    Some((state, start_ticks))
}

#[cfg(target_os = "linux")]
fn read_linux_process_start_ticks(pid: u32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let (state, start_ticks) = parse_linux_stat_start_ticks(&stat)?;
    if matches!(state, 'Z' | 'X' | 'x') {
        return None;
    }
    Some(start_ticks)
}

#[cfg(not(target_os = "linux"))]
fn read_linux_process_start_ticks(_pid: u32) -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
fn inspect_process_cmdline(pid: u32) -> Option<Vec<String>> {
    use std::os::unix::fs::MetadataExt;
    let uid = current_unix_uid()?;
    let proc_md = fs::metadata(format!("/proc/{pid}")).ok()?;
    if proc_md.uid() != uid {
        return None;
    }
    // Reject zombie processes (`Z`) so exited servers waiting on reap are treated as dead.
    let _ = read_linux_process_start_ticks(pid)?;
    let raw = fs::read(format!("/proc/{pid}/cmdline")).ok()?;
    if raw.is_empty() {
        return None;
    }
    let argv: Vec<String> = raw
        .split(|&b| b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| String::from_utf8_lossy(part).to_string())
        .collect();
    if argv.is_empty() { None } else { Some(argv) }
}

#[cfg(all(unix, not(target_os = "linux")))]
fn inspect_process_cmdline(pid: u32) -> Option<Vec<String>> {
    let uid = current_unix_uid()?;
    let out = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "uid=,stat=,command="])
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let line = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if line.is_empty() {
        return None;
    }
    let mut parts = line.split_whitespace();
    let proc_uid = parts.next()?.parse::<u32>().ok()?;
    if proc_uid != uid {
        return None;
    }
    let stat = parts.next()?;
    if stat.starts_with('Z') || stat.starts_with('X') {
        return None;
    }
    let argv: Vec<String> = parts.map(ToString::to_string).collect();
    if argv.is_empty() { None } else { Some(argv) }
}

#[cfg(not(unix))]
fn inspect_process_cmdline(_pid: u32) -> Option<Vec<String>> {
    None
}

#[cfg(target_os = "linux")]
fn matches_expected_start_ticks(entry: &ServerEntry) -> bool {
    let Some(expected) = entry.process_start_ticks else {
        return false;
    };
    read_linux_process_start_ticks(entry.pid) == Some(expected)
}

#[cfg(not(target_os = "linux"))]
fn matches_expected_start_ticks(_entry: &ServerEntry) -> bool {
    true
}

#[cfg(target_os = "linux")]
fn read_linux_process_cwd(pid: u32) -> Option<PathBuf> {
    fs::read_link(format!("/proc/{pid}/cwd")).ok()
}

#[cfg(not(target_os = "linux"))]
fn read_linux_process_cwd(_pid: u32) -> Option<PathBuf> {
    None
}

fn is_live_server_entry(entry: &ServerEntry) -> bool {
    if entry.pid <= 1 {
        return false;
    }
    let proc_cwd = read_linux_process_cwd(entry.pid);
    matches_expected_start_ticks(entry)
        && inspect_process_cmdline(entry.pid)
            .is_some_and(|argv| cmdline_matches_entry(&argv, entry, proc_cwd.as_deref()))
}

fn send_unix_signal(pid: u32, sig: &str) -> bool {
    #[cfg(unix)]
    {
        if pid <= 1 || pid == std::process::id() {
            return false;
        }
        Command::new("kill")
            .args(["-s", sig, "--", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
    #[cfg(not(unix))]
    {
        let _ = (pid, sig);
        false
    }
}

/// Scan `state_dir`, prune dead or non-autocrank stale entries, and return live entries sorted by port.
pub(crate) fn list_live_servers_in(state_dir: &Path) -> (Vec<ServerEntry>, usize) {
    let mut live = Vec::new();
    let mut pruned = 0usize;
    let Ok(rd) = fs::read_dir(state_dir) else {
        return (live, 0);
    };
    for ent in rd.flatten() {
        let p = ent.path();
        let Some(name) = p.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !(name.starts_with("port-")
            && Path::new(name)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("json")))
        {
            continue;
        }
        match read_entry(&p) {
            Some(rec) if is_live_server_entry(&rec) => live.push(rec),
            _ => {
                if fs::remove_file(&p).is_ok() {
                    pruned += 1;
                }
            }
        }
    }
    live.sort_by_key(|e| e.port);
    (live, pruned)
}

pub(crate) fn list_live_servers() -> Vec<ServerEntry> {
    let cands = server_registry_candidates();
    list_live_servers_across_dirs(&cands)
        .0
        .into_iter()
        .map(|(_, e)| e)
        .collect()
}

async fn stop_server_entry(state_dir: &Path, entry: &ServerEntry) -> Result<bool> {
    if entry.pid == std::process::id() {
        bail!("refusing to signal current process (PID {})", entry.pid);
    }
    if !is_live_server_entry(entry) {
        remove_entry_if_matches(state_dir, entry.port, entry.pid, &entry.instance_id);
        return Ok(false);
    }

    let _ = send_unix_signal(entry.pid, "TERM");
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if !is_live_server_entry(entry) {
            remove_entry_if_matches(state_dir, entry.port, entry.pid, &entry.instance_id);
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }

    if is_live_server_entry(entry) {
        let _ = send_unix_signal(entry.pid, "KILL");
        let kill_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < kill_deadline {
            if !is_live_server_entry(entry) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
    }
    remove_entry_if_matches(state_dir, entry.port, entry.pid, &entry.instance_id);
    if is_live_server_entry(entry) {
        bail!(
            "timed out stopping autocrank server PID {} on port {}",
            entry.pid,
            entry.port
        );
    }
    Ok(true)
}

async fn bind_tcp_listener(host: &str, port: u16) -> std::io::Result<tokio::net::TcpListener> {
    let trimmed = host.trim();
    let bare = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if let Ok(ip) = bare.parse::<std::net::IpAddr>() {
        tokio::net::TcpListener::bind(std::net::SocketAddr::new(ip, port)).await
    } else {
        tokio::net::TcpListener::bind((bare, port)).await
    }
}

fn find_live_server_on_port(state_dir: &Path, port: u16) -> Option<(PathBuf, ServerEntry)> {
    let mut dirs = vec![state_dir.to_path_buf()];
    for cand in server_registry_candidates() {
        if !dirs.contains(&cand) {
            dirs.push(cand);
        }
    }
    for dir in dirs {
        if !is_owned_non_symlink_dir(&dir) {
            continue;
        }
        let p = entry_file_path(&dir, port);
        if let Some(entry) = read_entry(&p) {
            if is_live_server_entry(&entry) {
                return Some((dir, entry));
            }
            let _ = fs::remove_file(&p);
        }
    }
    None
}

async fn bind_with_replace_wait(
    state_dir: &Path,
    host: &str,
    port: u16,
    replace: bool,
) -> Result<tokio::net::TcpListener> {
    if replace && port != 0 {
        if let Some((entry_dir, entry)) = find_live_server_on_port(state_dir, port) {
            println!(
                "Stopping existing autocrank server on port {} (PID {}, workspace {})...",
                entry.port,
                entry.pid,
                entry.workspace.display()
            );
            let _ = stop_server_entry(&entry_dir, &entry).await?;
        }
        // Retry briefly for OS socket release after stopping the old process.
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match bind_tcp_listener(host, port).await {
                Ok(l) => return Ok(l),
                Err(e)
                    if e.kind() == std::io::ErrorKind::AddrInUse && Instant::now() < deadline =>
                {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                    return Err(format_addr_in_use_error(state_dir, port, true));
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    match bind_tcp_listener(host, port).await {
        Ok(l) => Ok(l),
        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
            Err(format_addr_in_use_error(state_dir, port, false))
        }
        Err(e) => Err(e.into()),
    }
}

pub(crate) fn format_addr_in_use_error(
    state_dir: &Path,
    port: u16,
    tried_replace: bool,
) -> anyhow::Error {
    let alt_port = if port == u16::MAX { 8766 } else { port + 1 };
    if let Some((_, entry)) = find_live_server_on_port(state_dir, port) {
        return anyhow!(
            "port {port} is already in use by an autocrank server (PID {}, workspace `{}`)\n\
             Try one of:\n\
               autocrank serve status            # list running servers\n\
               autocrank serve --replace         # stop the existing server and start here\n\
               autocrank serve --port {alt_port} # run alongside it on another port",
            entry.pid,
            entry.workspace.display()
        );
    }
    if tried_replace {
        return anyhow!(
            "port {port} is in use by a process not tracked by `autocrank serve` (cannot `--replace` an untracked process)\n\
             Try:\n\
               autocrank serve status            # check tracked autocrank servers\n\
               autocrank serve --port {alt_port} # pick an open port"
        );
    }
    anyhow!(
        "port {port} is already in use\n\
         Try:\n\
           autocrank serve status            # list running autocrank servers\n\
           autocrank serve --replace         # take over if owned by autocrank\n\
           autocrank serve --port {alt_port} # run on another port"
    )
}

fn resolve_target_server(
    live: &[ServerEntry],
    explicit_port: Option<u16>,
    cli_root: Option<PathBuf>,
    action_name: &str,
) -> Result<Option<ServerEntry>> {
    if let Some(port) = explicit_port {
        return Ok(live.iter().find(|e| e.port == port).cloned());
    }
    if live.is_empty() {
        return Ok(None);
    }
    let cwd_ws = if let Some(r) = cli_root {
        r.canonicalize().ok()
    } else {
        std::env::current_dir()
            .ok()
            .and_then(|d| Workspace::find_root(&d).ok())
            .and_then(|r| r.canonicalize().ok())
    };
    if let Some(ref ws) = cwd_ws {
        let matching: Vec<&ServerEntry> = live.iter().filter(|e| &e.workspace == ws).collect();
        if matching.len() == 1 {
            return Ok(Some(matching[0].clone()));
        }
    }
    if live.len() == 1 {
        return Ok(Some(live[0].clone()));
    }
    let mut msg = format!(
        "multiple autocrank servers are running; specify `--port <port>`{}:\n",
        if action_name == "stop" {
            " or `--all`"
        } else {
            ""
        }
    );
    for e in live {
        msg.push_str(&format!(
            "  port {}  PID {}  {}\n",
            e.port,
            e.pid,
            e.workspace.display()
        ));
    }
    bail!("{}", msg.trim_end());
}

struct BackgroundSpawnSpec<'a> {
    state_dir: &'a Path,
    workspace: &'a Path,
    host: &'a str,
    port: u16,
    read_only: bool,
    allow_hosts: &'a [String],
    replace: bool,
}

async fn spawn_background_server(spec: BackgroundSpawnSpec<'_>) -> Result<ServerEntry> {
    let mode = if spec.read_only {
        AccessMode::ReadOnly
    } else {
        AccessMode::LocalEdit
    };
    validate_serve_bind_policy(spec.host, mode)?;
    ensure_private_dir(spec.state_dir)?;

    if spec.port != 0 {
        // Handle --replace or fail fast on an occupied port before detaching.
        let probe =
            bind_with_replace_wait(spec.state_dir, spec.host, spec.port, spec.replace).await?;
        drop(probe);
    }

    let exe = std::env::current_exe().context("cannot determine current autocrank binary")?;
    let canonical_ws = spec
        .workspace
        .canonicalize()
        .unwrap_or_else(|_| spec.workspace.to_path_buf());
    let instance_id = generate_instance_id();
    let log_path = if spec.port != 0 {
        spec.state_dir.join(format!("port-{}.log", spec.port))
    } else {
        spec.state_dir.join(format!("server-{instance_id}.log"))
    };
    let log_out = open_private_server_log(&log_path)?;
    let log_err = log_out.try_clone()?;

    let mut args: Vec<std::ffi::OsString> = vec![
        "--root".into(),
        canonical_ws.as_os_str().to_os_string(),
        "serve".into(),
        "--host".into(),
        spec.host.into(),
        "--port".into(),
        spec.port.to_string().into(),
    ];
    if spec.read_only {
        args.push("--read-only".into());
    }
    for h in spec.allow_hosts {
        args.push("--allow-host".into());
        args.push(h.into());
    }

    let mut cmd = if let Some(nohup_bin) = find_executable("nohup") {
        let mut c = Command::new(nohup_bin);
        c.arg(&exe);
        c
    } else {
        Command::new(&exe)
    };
    cmd.args(&args)
        .env(ENV_SERVE_BG, "1")
        .env(ENV_SERVE_INSTANCE_ID, &instance_id)
        .env(ENV_SERVE_LOG_PATH, &log_path)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log_out))
        .stderr(Stdio::from(log_err));

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = cmd
        .spawn()
        .context("failed spawning background autocrank server")?;
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        if let Ok(rd) = fs::read_dir(spec.state_dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if let Some(rec) = read_entry(&p)
                    && rec.instance_id == instance_id
                    && is_live_server_entry(&rec)
                {
                    return Ok(rec);
                }
            }
        }
        if let Some(status) = child.try_wait()? {
            let log_tail = fs::read_to_string(&log_path).unwrap_or_default();
            let detail = log_tail.trim();
            if detail.is_empty() {
                bail!("background server exited immediately (status {status})");
            }
            bail!("background server exited immediately (status {status}):\n{detail}");
        }
        if Instant::now() >= deadline {
            let log_tail = fs::read_to_string(&log_path).unwrap_or_default();
            bail!(
                "timed out waiting for background server to start (see {}){}",
                log_path.display(),
                if log_tail.trim().is_empty() {
                    String::new()
                } else {
                    format!(":\n{}", log_tail.trim())
                }
            );
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
}

fn print_background_started(verb: &str, entry: &ServerEntry) {
    println!("autocrank server {verb} in background");
    println!("  URL:       {}", entry.url());
    println!("  PID:       {}", entry.pid);
    println!("  Workspace: {}", entry.workspace.display());
    if let Some(ref lp) = entry.log_path {
        println!("  Log:       {}", lp.display());
    }
    println!(
        "Manage with: autocrank serve status | autocrank serve stop --port {} | autocrank serve restart --port {}",
        entry.port, entry.port
    );
}

fn run_serve_status(cands: &[PathBuf], json: bool) -> Result<()> {
    let (live_pairs, pruned) = list_live_servers_across_dirs(cands);
    let live: Vec<ServerEntry> = live_pairs.into_iter().map(|(_, e)| e).collect();
    if json {
        println!("{}", serde_json::to_string_pretty(&live)?);
        return Ok(());
    }
    if live.is_empty() {
        println!("No running autocrank servers found.");
        if pruned > 0 {
            println!("(Pruned {pruned} stale server entry(ies).)");
        }
        return Ok(());
    }
    println!("Running autocrank servers ({}):", live.len());
    for e in &live {
        let mode = if e.read_only { "read-only" } else { "local" };
        let kind = if e.background { "bg" } else { "fg" };
        println!(
            "  {}  PID {:<7}  [{mode}/{kind}]  {}  (started {})",
            e.url(),
            e.pid,
            e.workspace.display(),
            e.started_at
        );
        if let Some(ref lp) = e.log_path {
            println!("    log: {}", lp.display());
        }
    }
    if pruned > 0 {
        println!("(Pruned {pruned} stale server entry(ies).)");
    }
    Ok(())
}

async fn run_serve_stop(
    cli_root: Option<PathBuf>,
    cands: &[PathBuf],
    port: Option<u16>,
    all: bool,
) -> Result<()> {
    let (live_pairs, _) = list_live_servers_across_dirs(cands);
    if all {
        if live_pairs.is_empty() {
            println!("No running autocrank servers found.");
            return Ok(());
        }
        for (entry_dir, e) in &live_pairs {
            if stop_server_entry(entry_dir, e).await? {
                println!(
                    "Stopped autocrank server on port {} (PID {}, workspace {}).",
                    e.port,
                    e.pid,
                    e.workspace.display()
                );
            }
        }
        return Ok(());
    }

    let live: Vec<ServerEntry> = live_pairs.iter().map(|(_, e)| e.clone()).collect();
    let Some(target) = resolve_target_server(&live, port, cli_root, "stop")? else {
        if let Some(p) = port {
            println!("No running autocrank server tracked on port {p}.");
        } else {
            println!("No running autocrank servers found.");
        }
        return Ok(());
    };
    let entry_dir = live_pairs
        .iter()
        .find(|(_, e)| {
            e.port == target.port && e.pid == target.pid && e.instance_id == target.instance_id
        })
        .map(|(d, _)| d.as_path())
        .unwrap_or_else(|| cands[0].as_path());
    if stop_server_entry(entry_dir, &target).await? {
        println!(
            "Stopped autocrank server on port {} (PID {}, workspace {}).",
            target.port,
            target.pid,
            target.workspace.display()
        );
    } else {
        println!("Server on port {} was already stopped.", target.port);
    }
    Ok(())
}

async fn run_serve_restart(
    cli_root: Option<PathBuf>,
    cands: &[PathBuf],
    port: Option<u16>,
) -> Result<()> {
    let (live_pairs, _) = list_live_servers_across_dirs(cands);
    let live: Vec<ServerEntry> = live_pairs.iter().map(|(_, e)| e.clone()).collect();
    let Some(target) = resolve_target_server(&live, port, cli_root, "restart")? else {
        if let Some(p) = port {
            bail!(
                "no running autocrank server tracked on port {p} (start one with `autocrank serve --port {p}`)"
            );
        }
        bail!(
            "no running autocrank server found (start one with `autocrank serve` or `autocrank serve --background`)"
        );
    };
    let entry_dir = live_pairs
        .iter()
        .find(|(_, e)| {
            e.port == target.port && e.pid == target.pid && e.instance_id == target.instance_id
        })
        .map(|(d, _)| d.as_path())
        .unwrap_or_else(|| cands[0].as_path());

    println!(
        "Stopping autocrank server on port {} (PID {}, workspace {})...",
        target.port,
        target.pid,
        target.workspace.display()
    );
    let _ = stop_server_entry(entry_dir, &target).await?;

    let writable_dir = resolve_writable_server_registry_dir()?;
    let restarted = spawn_background_server(BackgroundSpawnSpec {
        state_dir: &writable_dir,
        workspace: &target.workspace,
        host: &target.host,
        port: target.port,
        read_only: target.read_only,
        allow_hosts: &target.allow_hosts,
        replace: true,
    })
    .await?;
    print_background_started("restarted", &restarted);
    Ok(())
}

pub(crate) async fn run_serve_command(cli_root: Option<PathBuf>, args: ServeCliArgs) -> Result<()> {
    if let Some(action) = args.action {
        let cands = server_registry_candidates();
        return match action {
            ServeAction::Status { json } => run_serve_status(&cands, json),
            ServeAction::Stop { port, all } => run_serve_stop(cli_root, &cands, port, all).await,
            ServeAction::Restart { port } => run_serve_restart(cli_root, &cands, port).await,
        };
    }

    let root = resolve_root(cli_root)?;
    let canonical_root = root.canonicalize().unwrap_or_else(|_| root.clone());
    let mode = if args.read_only {
        AccessMode::ReadOnly
    } else {
        AccessMode::LocalEdit
    };
    validate_serve_bind_policy(&args.host, mode)?;
    let state_dir = resolve_writable_server_registry_dir()?;

    if args.background {
        let entry = spawn_background_server(BackgroundSpawnSpec {
            state_dir: &state_dir,
            workspace: &canonical_root,
            host: &args.host,
            port: args.port,
            read_only: args.read_only,
            allow_hosts: &args.allow_hosts,
            replace: args.replace,
        })
        .await?;
        print_background_started("started", &entry);
        return Ok(());
    }

    let listener = bind_with_replace_wait(&state_dir, &args.host, args.port, args.replace).await?;
    let actual_port = listener.local_addr()?.port();
    let is_bg = std::env::var_os(ENV_SERVE_BG).is_some_and(|v| v == "1");
    let instance_id = std::env::var(ENV_SERVE_INSTANCE_ID)
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(generate_instance_id);
    let log_path = std::env::var_os(ENV_SERVE_LOG_PATH)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let pid = std::process::id();

    let entry = ServerEntry {
        pid,
        port: actual_port,
        host: args.host.clone(),
        workspace: canonical_root.clone(),
        started_at: Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
        read_only: args.read_only,
        allow_hosts: args.allow_hosts.clone(),
        background: is_bg,
        log_path,
        instance_id: instance_id.clone(),
        process_start_ticks: read_linux_process_start_ticks(pid),
    };
    let entry_path = entry_file_path(&state_dir, actual_port);
    crate::fsutil::atomic_write_private_bytes(&entry_path, &serde_json::to_vec_pretty(&entry)?)?;
    let _guard = ServerRegistrationGuard {
        state_dir,
        port: actual_port,
        pid,
        instance_id,
    };

    serve_on_listener(
        canonical_root,
        listener,
        &args.host,
        mode,
        &args.allow_hosts,
        is_bg,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cmdline_classifier_identifies_real_serve_and_rejects_unrelated_or_control_subcommands() {
        let mk = |items: &[&str]| items.iter().map(|s| (*s).to_string()).collect::<Vec<_>>();
        assert!(cmdline_looks_like_autocrank_serve(&mk(&[
            "/home/u/.local/bin/autocrank",
            "serve",
            "--port",
            "8765"
        ])));
        assert!(cmdline_looks_like_autocrank_serve(&mk(&[
            "/nix/store/abc-autocrank/bin/autocrank",
            "--root",
            "/tmp/ws",
            "serve",
            "--read-only"
        ])));
        assert!(!cmdline_looks_like_autocrank_serve(&mk(&[
            "/usr/bin/python3",
            "-m",
            "http.server",
            "8765"
        ])));
        assert!(!cmdline_looks_like_autocrank_serve(&mk(&[
            "autocrank",
            "serve",
            "status"
        ])));
        assert!(!cmdline_looks_like_autocrank_serve(&mk(&[
            "autocrank",
            "serve",
            "stop",
            "--all"
        ])));
        assert!(!cmdline_looks_like_autocrank_serve(&mk(&[
            "autocrank",
            "serve",
            "restart"
        ])));
        assert!(!cmdline_looks_like_autocrank_serve(&mk(&[
            "autocrank",
            "check"
        ])));
        // Must stay anchored to argv[0] (or nohup + argv[1]): unrelated binaries mentioning
        // `autocrank` and `serve` in their arguments must be rejected.
        assert!(!cmdline_looks_like_autocrank_serve(&mk(&[
            "/usr/bin/python3",
            "script.py",
            "autocrank",
            "serve",
            "--port",
            "8765"
        ])));
        assert!(!cmdline_looks_like_autocrank_serve(&mk(&[
            "/usr/bin/vim",
            "/home/u/autocrank/notes.md",
            "serve"
        ])));
        assert!(cmdline_looks_like_autocrank_serve(&mk(&[
            "/usr/bin/nohup",
            "/home/u/.local/bin/autocrank",
            "serve",
            "--port",
            "8765"
        ])));
        // Missing process_start_ticks must fail closed on Linux.
        let missing_ticks = ServerEntry {
            pid: std::process::id(),
            port: 8765,
            host: "127.0.0.1".into(),
            workspace: PathBuf::from("/tmp/ws"),
            started_at: "2026-01-01T00:00:00Z".into(),
            read_only: false,
            allow_hosts: Vec::new(),
            background: false,
            log_path: None,
            instance_id: "x".into(),
            process_start_ticks: None,
        };
        #[cfg(target_os = "linux")]
        assert!(!matches_expected_start_ticks(&missing_ticks));
        // Port/workspace mismatch in argv must be rejected by cmdline_matches_entry.
        assert!(!cmdline_matches_entry(
            &mk(&["autocrank", "serve", "--port", "9999"]),
            &missing_ticks,
            None,
        ));
        assert!(cmdline_matches_entry(
            &mk(&["autocrank", "--root", "/tmp/ws", "serve", "--port", "8765"]),
            &missing_ticks,
            None,
        ));
        // Relative `--root` resolves against the server's CWD, not the caller's CWD.
        let rel_td = tempfile::tempdir().unwrap();
        let rel_ws = rel_td.path().join("my-ws");
        let other_dir = rel_td.path().join("elsewhere");
        fs::create_dir_all(&rel_ws).unwrap();
        fs::create_dir_all(&other_dir).unwrap();
        let rel_entry = ServerEntry {
            workspace: rel_ws.canonicalize().unwrap(),
            ..missing_ticks.clone()
        };
        assert!(cmdline_matches_entry(
            &mk(&["autocrank", "--root", "./my-ws", "serve", "--port", "8765"]),
            &rel_entry,
            Some(rel_td.path()),
        ));
        assert!(!cmdline_matches_entry(
            &mk(&["autocrank", "--root", "./my-ws", "serve", "--port", "8765"]),
            &rel_entry,
            Some(&other_dir),
        ));
        assert!(cmdline_matches_entry(
            &mk(&["autocrank", "--root", "./my-ws", "serve", "--port", "8765"]),
            &rel_entry,
            None,
        ));
    }

    #[test]
    fn list_live_servers_prunes_stale_entries_and_addr_in_use_hint_is_actionable() {
        let td = tempfile::tempdir().unwrap();
        let state_dir = td.path().join("servers");
        fs::create_dir_all(&state_dir).unwrap();

        // Entry pointing to an impossible/non-autocrank PID (PID 1 init is always rejected).
        let stale = ServerEntry {
            pid: 1,
            port: 9876,
            host: "127.0.0.1".into(),
            workspace: PathBuf::from("/tmp/fake-ws"),
            started_at: "2026-01-01T00:00:00Z".into(),
            read_only: false,
            allow_hosts: Vec::new(),
            background: true,
            log_path: None,
            instance_id: "stale-id".into(),
            process_start_ticks: None,
        };
        let p = entry_file_path(&state_dir, 9876);
        fs::write(&p, serde_json::to_vec(&stale).unwrap()).unwrap();
        // Also corrupt JSON entry should be pruned cleanly.
        let corrupt = entry_file_path(&state_dir, 9877);
        fs::write(&corrupt, b"{not valid json").unwrap();

        let (live, pruned) = list_live_servers_in(&state_dir);
        assert!(live.is_empty());
        assert_eq!(pruned, 2);
        assert!(!p.exists());
        assert!(!corrupt.exists());

        let err = format_addr_in_use_error(&state_dir, 8765, false).to_string();
        assert!(err.contains("autocrank serve status"));
        assert!(err.contains("autocrank serve --replace"));
        assert!(err.contains("--port 8766"));
    }

    #[test]
    fn registration_guard_does_not_delete_newer_replacement_entry() {
        let td = tempfile::tempdir().unwrap();
        let state_dir = td.path().join("servers");
        fs::create_dir_all(&state_dir).unwrap();
        let p = entry_file_path(&state_dir, 8765);

        let entry_b = ServerEntry {
            pid: 2222,
            port: 8765,
            host: "127.0.0.1".into(),
            workspace: PathBuf::from("/tmp/ws-b"),
            started_at: "2026-01-01T00:00:01Z".into(),
            read_only: false,
            allow_hosts: Vec::new(),
            background: false,
            log_path: None,
            instance_id: "instance-b".into(),
            process_start_ticks: None,
        };
        fs::write(&p, serde_json::to_vec(&entry_b).unwrap()).unwrap();

        // Guard for old server A drops; must NOT delete server B's entry!
        {
            let _old_guard = ServerRegistrationGuard {
                state_dir: state_dir.clone(),
                port: 8765,
                pid: 1111,
                instance_id: "instance-a".into(),
            };
        }
        assert!(p.exists());
        assert_eq!(read_entry(&p).unwrap().instance_id, "instance-b");

        // Guard for server B drops; DOES delete server B's entry!
        {
            let _new_guard = ServerRegistrationGuard {
                state_dir: state_dir.clone(),
                port: 8765,
                pid: 2222,
                instance_id: "instance-b".into(),
            };
        }
        assert!(!p.exists());
    }

    #[test]
    fn parse_linux_stat_start_ticks_handles_parens_and_spaces_in_comm() {
        let synthetic = "12345 (auto crank (serve)) S 1 12345 12345 0 -1 4194304 10 0 0 0 1 2 0 0 20 0 4 0 987654321 100 50";
        assert_eq!(
            parse_linux_stat_start_ticks(synthetic),
            Some(('S', 987654321))
        );
        #[cfg(target_os = "linux")]
        {
            let self_ticks = read_linux_process_start_ticks(std::process::id());
            assert!(self_ticks.is_some_and(|t| t > 0));
        }
    }

    #[cfg(unix)]
    #[test]
    fn ensure_private_dir_and_log_open_reject_symlinks_and_set_private_modes() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let td = tempfile::tempdir().unwrap();
        let real_dir = td.path().join("real");
        ensure_private_dir(&real_dir).unwrap();
        assert_eq!(
            fs::metadata(&real_dir).unwrap().permissions().mode() & 0o777,
            0o700
        );

        let sym_dir = td.path().join("sym-dir");
        symlink(&real_dir, &sym_dir).unwrap();
        assert!(ensure_private_dir(&sym_dir).is_err());

        let log_path = real_dir.join("port-8765.log");
        let f = open_private_server_log(&log_path).unwrap();
        drop(f);
        assert_eq!(
            fs::metadata(&log_path).unwrap().permissions().mode() & 0o777,
            0o600
        );

        let victim = td.path().join("victim.txt");
        fs::write(&victim, b"keep").unwrap();
        let sym_log = real_dir.join("sym.log");
        symlink(&victim, &sym_log).unwrap();
        assert!(open_private_server_log(&sym_log).is_err());
        assert_eq!(fs::read(&victim).unwrap(), b"keep");
    }
}
