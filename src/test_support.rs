//! Shared unit-test helpers (`git` repo initialization, command runners, and executable scripts).

use std::fs;
use std::path::Path;
use std::process::Command;

/// Run `git` in `root`, asserting a zero exit status and returning stdout as UTF-8.
pub fn git_ok(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .unwrap_or_else(|e| panic!("failed spawning git {args:?}: {e}"));
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// Initialize a local Git repository on `main` with deterministic test author identity and signing disabled.
pub fn init_git_repo(root: &Path) {
    git_ok(root, &["init", "-b", "main"]);
    git_ok(root, &["config", "user.email", "test@example.com"]);
    git_ok(root, &["config", "user.name", "Autocrank Test"]);
    git_ok(root, &["config", "commit.gpgsign", "false"]);
}

/// Initialize a local Git repository on `main`, stage all files, and create an initial commit.
pub fn init_git_repo_and_commit(root: &Path, message: &str) {
    init_git_repo(root);
    git_ok(root, &["add", "-A"]);
    git_ok(root, &["commit", "-m", message]);
}

/// Write a script file (creating parent directories as needed) and mark it `0o755` on Unix.
pub fn write_exec_script(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, content).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// Write a per-repository `drivers.toml` into the out-of-repo machine config directory for `root`.
pub fn write_repo_drivers(root: &Path, content: &str) {
    let path = crate::drivers::repo_drivers_path(root).expect("repo drivers path");
    crate::fsutil::atomic_write_private_bytes(&path, content.as_bytes()).unwrap();
}

/// Approve all custom `[runners]` and `pdf_compiler` commands currently declared in `root`.
pub fn approve_workspace_trust(root: &Path) {
    let ws = crate::workspace::Workspace::load(root).unwrap();
    crate::settings::approve_workspace_commands(&ws).unwrap();
}
