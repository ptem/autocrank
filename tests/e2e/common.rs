use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Output};

pub(super) const AGENT_ENV_VARS: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CODEX_CI",
    "CODEX_SANDBOX",
    "GEMINI_CLI",
    "ANTIGRAVITY_AGENT",
    "CURSOR_AGENT",
    "OPENCODE",
    "AUTOCRANK_COOK_WORKER",
];

pub(super) fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_autocrank")
}

/// Build an isolated `autocrank` command with scrubbed agent env vars and temp `HOME`/`XDG_CONFIG_HOME`.
pub(super) fn ac_raw_cmd(root: &Path) -> Command {
    let mut cmd = Command::new(bin_path());
    cmd.env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join(".xdg"))
        .env_remove("AUTOCRANK_CONFIG_DIR")
        .env_remove("XDG_DATA_HOME")
        .env_remove("XDG_STATE_HOME")
        .env_remove("AUTOCRANK_SPOOL_DIR")
        .env_remove("AUTOCRANK_STATE_DIR")
        .env("GIT_AUTHOR_NAME", "autocrank-test")
        .env("GIT_AUTHOR_EMAIL", "test@autocrank.local")
        .env("GIT_COMMITTER_NAME", "autocrank-test")
        .env("GIT_COMMITTER_EMAIL", "test@autocrank.local");
    for var in AGENT_ENV_VARS {
        cmd.env_remove(var);
    }
    cmd
}

pub(super) fn write_e2e_drivers(root: &Path, content: &str) {
    let dir = root.join(".xdg/autocrank");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("drivers.toml"), content).unwrap();
}

pub(super) fn ac_cmd(root: &Path) -> Command {
    let mut cmd = ac_raw_cmd(root);
    cmd.arg("--root").arg(root);
    cmd
}

pub(super) fn run_ac(root: &Path, args: &[&str]) -> Output {
    ac_cmd(root)
        .args(args)
        .output()
        .expect("failed to execute autocrank binary")
}

pub(super) fn run_ac_stdin(root: &Path, args: &[&str], stdin_data: &str) -> Output {
    let mut child = ac_cmd(root)
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("failed to spawn autocrank binary");
    if let Some(mut sin) = child.stdin.take() {
        sin.write_all(stdin_data.as_bytes()).unwrap();
    }
    child
        .wait_with_output()
        .expect("failed to wait for autocrank binary")
}

pub(super) fn run_ac_with_env(root: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    let mut cmd = ac_cmd(root);
    cmd.args(args);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().expect("failed to execute autocrank binary")
}

pub(super) fn git_stdout(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("HOME", dir)
        .env("GIT_AUTHOR_NAME", "autocrank-test")
        .env("GIT_AUTHOR_EMAIL", "test@autocrank.local")
        .env("GIT_COMMITTER_NAME", "autocrank-test")
        .env("GIT_COMMITTER_EMAIL", "test@autocrank.local")
        .output()
        .expect("failed to execute git");
    assert!(
        out.status.success(),
        "git {:?} failed:\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

pub(super) fn run_git(dir: &Path, args: &[&str]) {
    let _ = git_stdout(dir, args);
}

#[cfg(unix)]
pub(super) fn write_exec_script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

pub(super) struct ChildGuard(pub(super) Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub(super) fn http_request(addr: &str, raw_req: &str) -> String {
    let mut stream = TcpStream::connect(addr).expect("failed to connect to autocrank server");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    stream.write_all(raw_req.as_bytes()).unwrap();
    let mut buf = String::new();
    stream.read_to_string(&mut buf).unwrap();
    buf
}
