use super::common::*;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use tempfile::tempdir;

#[test]
fn e2e_live_server_ephemeral_port_and_readonly_smoke() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "srv-e2e", "--thread", "main", "--mode", "hybrid",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    let state_dir = root.join(".test-state");
    let spawn_server = |read_only: bool| -> (ChildGuard, String) {
        let mut cmd = ac_cmd(root);
        cmd.env("AUTOCRANK_STATE_DIR", &state_dir)
            .args(["serve", "--host", "127.0.0.1", "--port", "0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if read_only {
            cmd.arg("--read-only");
        }
        let mut guard = ChildGuard(cmd.spawn().expect("failed to spawn autocrank serve"));
        let stdout = guard.0.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let res = reader.read_line(&mut line).map(|_| line);
            let _ = tx.send(res);
        });
        let line = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("timed out waiting for autocrank serve listening URL")
            .expect("failed reading autocrank serve stdout");
        let addr = line
            .split("http://")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .expect("missing listening URL in autocrank serve stdout")
            .to_string();
        (guard, addr)
    };

    // 1. LocalEdit server on ephemeral port 0 serves board + ledger + library + vendored assets,
    //    and redirects legacy /t/main and /t/main/routes -> /t/main/graph
    let (_edit_guard, edit_addr) = spawn_server(false);
    for path in [
        "/t/main/graph",
        "/t/main/ledger",
        "/library",
        "/assets/katex.min.js",
    ] {
        let resp = http_request(
            &edit_addr,
            &format!("GET {path} HTTP/1.1\r\nHost: {edit_addr}\r\nConnection: close\r\n\r\n"),
        );
        assert!(
            resp.starts_with("HTTP/1.1 200 OK"),
            "GET {path} failed:\n{}",
            resp.lines().next().unwrap_or("")
        );
    }
    for legacy_path in ["/t/main", "/t/main/routes"] {
        let legacy = http_request(
            &edit_addr,
            &format!(
                "GET {legacy_path} HTTP/1.1\r\nHost: {edit_addr}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert!(
            legacy.starts_with("HTTP/1.1 307 Temporary Redirect"),
            "GET {legacy_path} should redirect:\n{}",
            legacy.lines().next().unwrap_or("")
        );
    }

    // 2. ReadOnly server on ephemeral port 0 serves pages without write forms and omits POST routes
    let (_ro_guard, ro_addr) = spawn_server(true);
    let ok_resp = http_request(
        &ro_addr,
        &format!("GET /t/main/graph HTTP/1.1\r\nHost: {ro_addr}\r\nConnection: close\r\n\r\n"),
    );
    assert!(ok_resp.starts_with("HTTP/1.1 200 OK"));
    assert!(
        !ok_resp.contains("/cards/new") && !ok_resp.contains("name=\"csrf\""),
        "read-only GET /t/main/graph must omit write forms and CSRF tokens"
    );
    let post_resp = http_request(
        &ro_addr,
        &format!(
            "POST /t/main/cards/new HTTP/1.1\r\nHost: {ro_addr}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 14\r\nConnection: close\r\n\r\ncsrf=x&title=y"
        ),
    );
    assert!(
        post_resp.starts_with("HTTP/1.1 404") || post_resp.starts_with("HTTP/1.1 405"),
        "expected read-only router omission (404/405, not 403 CSRF), got: {}",
        post_resp.lines().next().unwrap_or("")
    );
}

#[test]
fn e2e_serve_lifecycle_background_replace_restart_stop_upgrade_and_init_hints() {
    let dir = tempdir().unwrap();
    let ws_a = dir.path().join("ws-a");
    let ws_b = dir.path().join("ws-b");
    let state_dir = dir.path().join("state");

    // 1. Initialize two workspaces and verify re-running `init` prints actionable open/refresh hints.
    for (ws, name) in [(&ws_a, "ws-a"), (&ws_b, "ws-b")] {
        let init = ac_raw_cmd(dir.path())
            .args(["init", "--no-nix", "--no-git", "--name", name])
            .arg(ws)
            .output()
            .unwrap();
        assert!(init.status.success());
    }
    let reinit = ac_raw_cmd(dir.path())
        .args(["init", "--no-nix", "--no-git"])
        .arg(&ws_a)
        .output()
        .unwrap();
    assert!(!reinit.status.success());
    let reinit_err = String::from_utf8_lossy(&reinit.stderr);
    assert!(reinit_err.contains("workspace already initialized at"));
    assert!(reinit_err.contains("autocrank serve"));
    assert!(reinit_err.contains("autocrank setup-harness --force"));

    // Safety guard ensuring any background servers in `state_dir` are stopped even on panic.
    struct BgCleanup(PathBuf, PathBuf);
    impl Drop for BgCleanup {
        fn drop(&mut self) {
            let _ = ac_raw_cmd(&self.0)
                .env("AUTOCRANK_STATE_DIR", &self.1)
                .args(["serve", "stop", "--all"])
                .output();
        }
    }
    let _cleanup = BgCleanup(dir.path().to_path_buf(), state_dir.clone());

    // Pick a free ephemeral port for deterministic background/replace/restart checks.
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let port_s = port.to_string();
    let addr = format!("127.0.0.1:{port}");

    let run_serve = |ws: Option<&Path>, args: &[&str]| -> std::process::Output {
        let mut cmd = ac_raw_cmd(dir.path());
        cmd.env("AUTOCRANK_STATE_DIR", &state_dir);
        if let Some(root) = ws {
            cmd.arg("--root").arg(root);
        }
        cmd.args(args).output().unwrap()
    };

    // 2. Start ws-a headless in the background.
    let start_a = run_serve(
        Some(&ws_a),
        &[
            "serve",
            "--host",
            "127.0.0.1",
            "--port",
            &port_s,
            "--background",
        ],
    );
    assert!(
        start_a.status.success(),
        "background serve failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&start_a.stdout),
        String::from_utf8_lossy(&start_a.stderr)
    );
    let start_out = String::from_utf8_lossy(&start_a.stdout);
    assert!(start_out.contains(&format!("http://{addr}")));
    assert!(start_out.contains("PID:"));
    assert!(start_out.contains("Log:"));

    // Verify the detached server answers HTTP immediately.
    let resp = http_request(
        &addr,
        &format!("GET /t/main/graph HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    );
    assert!(resp.starts_with("HTTP/1.1 200 OK"), "got: {resp}");

    // 3. `serve status --json` works outside any workspace and reports the running server.
    let st1 = run_serve(None, &["serve", "status", "--json"]);
    assert!(st1.status.success());
    let entries1: serde_json::Value = serde_json::from_slice(&st1.stdout).unwrap();
    let arr1 = entries1.as_array().unwrap();
    assert_eq!(arr1.len(), 1);
    let pid1 = arr1[0]["pid"].as_u64().unwrap();
    assert_eq!(arr1[0]["port"].as_u64().unwrap(), u64::from(port));
    assert_eq!(arr1[0]["background"].as_bool(), Some(true));

    // 4. Starting on the same port without `--replace` fails with an actionable hint.
    let conflict = run_serve(
        Some(&ws_b),
        &["serve", "--host", "127.0.0.1", "--port", &port_s],
    );
    assert!(!conflict.status.success());
    let conflict_err = String::from_utf8_lossy(&conflict.stderr);
    assert!(
        conflict_err.contains("autocrank serve status"),
        "got: {conflict_err}"
    );
    assert!(
        conflict_err.contains("autocrank serve --replace"),
        "got: {conflict_err}"
    );
    assert!(
        conflict_err.contains(&format!("--port {}", port + 1)),
        "got: {conflict_err}"
    );

    // 5. `--replace --background` takes over the port cleanly for ws-b.
    let repl = run_serve(
        Some(&ws_b),
        &[
            "serve",
            "--host",
            "127.0.0.1",
            "--port",
            &port_s,
            "--replace",
            "--background",
        ],
    );
    assert!(
        repl.status.success(),
        "serve --replace failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&repl.stdout),
        String::from_utf8_lossy(&repl.stderr)
    );
    let st2 = run_serve(None, &["serve", "status", "--json"]);
    let entries2: serde_json::Value = serde_json::from_slice(&st2.stdout).unwrap();
    let pid2 = entries2[0]["pid"].as_u64().unwrap();
    assert_ne!(pid1, pid2, "--replace should start a fresh process");
    assert_eq!(
        PathBuf::from(entries2[0]["workspace"].as_str().unwrap()),
        ws_b.canonicalize().unwrap()
    );

    // 6. `serve restart --port <port>` stops pid2 and starts pid3 with saved flags.
    let rest = run_serve(None, &["serve", "restart", "--port", &port_s]);
    assert!(
        rest.status.success(),
        "serve restart failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&rest.stdout),
        String::from_utf8_lossy(&rest.stderr)
    );
    let st3 = run_serve(None, &["serve", "status", "--json"]);
    let entries3: serde_json::Value = serde_json::from_slice(&st3.stdout).unwrap();
    let pid3 = entries3[0]["pid"].as_u64().unwrap();
    assert_ne!(pid2, pid3, "restart should start a new process");
    let resp3 = http_request(
        &addr,
        &format!("GET /t/main/graph HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    );
    assert!(resp3.starts_with("HTTP/1.1 200 OK"));

    // 7. `serve stop --port <port>` stops pid3 and clears status.
    let stop = run_serve(None, &["serve", "stop", "--port", &port_s]);
    assert!(
        stop.status.success(),
        "serve stop failed:\n{}",
        String::from_utf8_lossy(&stop.stderr)
    );
    let st4 = run_serve(None, &["serve", "status", "--json"]);
    let entries4: serde_json::Value = serde_json::from_slice(&st4.stdout).unwrap();
    assert!(entries4.as_array().unwrap().is_empty());

    // 8. `autocrank upgrade --check --version ...` on a local Cargo dev build prints source-update
    //    guidance without network access, while mutating `autocrank upgrade` is gated as human-only
    //    and blocked inside AUTOCRANK_COOK_WORKER=1.
    let upg_check = ac_raw_cmd(dir.path())
        .args(["upgrade", "--check", "--version", "v99.0.0"])
        .output()
        .unwrap();
    assert!(
        upg_check.status.success(),
        "upgrade --check on cargo dev build failed:\n{}",
        String::from_utf8_lossy(&upg_check.stderr)
    );
    let upg_out = String::from_utf8_lossy(&upg_check.stdout);
    assert!(upg_out.contains("local Cargo build"), "got: {upg_out}");
    assert!(upg_out.contains("cargo build --release"), "got: {upg_out}");

    let upg_non_tty = ac_raw_cmd(dir.path()).arg("upgrade").output().unwrap();
    assert!(!upg_non_tty.status.success());
    assert!(
        String::from_utf8_lossy(&upg_non_tty.stderr).contains("human-only"),
        "mutating upgrade without human TTY must fail closed: {}",
        String::from_utf8_lossy(&upg_non_tty.stderr)
    );

    let upg_worker = Command::new(env!("CARGO_BIN_EXE_autocrank"))
        .env("AUTOCRANK_COOK_WORKER", "1")
        .arg("upgrade")
        .output()
        .unwrap();
    assert!(!upg_worker.status.success());
    assert!(String::from_utf8_lossy(&upg_worker.stderr).contains("workers must not self-update"));
}

#[cfg(unix)]
#[test]
fn e2e_export_digest_setup_harness_and_claude_hooks() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("ws");
    fs::create_dir_all(&root).unwrap();
    let init = ac_raw_cmd(&root)
        .args([
            "init",
            "--name",
            "cli-smoke",
            "--thread",
            "main",
            "--mode",
            "informal",
            "--no-nix",
            "--no-git",
        ])
        .arg(&root)
        .output()
        .unwrap();
    assert!(init.status.success());

    fs::write(
        root.join("threads/main/cards/c1.md"),
        "+++\ntitle = \"Smoke Lemma\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying by $n > 0$ gives $n^2 \\ge n$.\n",
    )
    .unwrap();

    let export_dir = tmp.path().join("site");
    let exp = run_ac(&root, &["export", "--out", export_dir.to_str().unwrap()]);
    assert!(exp.status.success());
    assert!(String::from_utf8_lossy(&exp.stdout).contains("Exported static bundle"));
    assert!(export_dir.join("index.html").is_file());
    assert!(export_dir.join("t/main/c/c1/index.html").is_file());

    let dig = run_ac(&root, &["digest", "--thread", "main"]);
    assert!(dig.status.success());
    assert!(String::from_utf8_lossy(&dig.stdout).contains("Smoke Lemma"));

    let harness = run_ac(&root, &["setup-harness", "--force"]);
    assert!(harness.status.success());
    assert!(root.join("AGENTS.md").is_file());
    assert!(root.join(".claude/settings.json").is_file());
    assert!(root.join(".agents/hooks.json").is_file());

    let run_hook = |event: &str, payload: &str| {
        let mut child = ac_cmd(&root)
            .args(["hook", event])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let pre_edit_block = run_hook(
        "claude-pre-edit",
        &serde_json::json!({
            "cwd": root.display().to_string(),
            "tool_input": { "file_path": root.join(".evidence/main/c1.json").display().to_string() }
        })
        .to_string(),
    );
    assert_eq!(pre_edit_block.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&pre_edit_block.stderr).contains(".evidence/"));

    let pre_edit_unsimulatable = run_hook(
        "claude-pre-edit",
        &serde_json::json!({
            "cwd": root.display().to_string(),
            "tool_input": { "file_path": root.join("threads/main/cards/c1.md").display().to_string() }
        })
        .to_string(),
    );
    assert_eq!(pre_edit_unsimulatable.status.code(), Some(2));

    let pre_edit_ok = run_hook(
        "claude-pre-edit",
        &serde_json::json!({
            "cwd": root.display().to_string(),
            "tool_input": {
                "file_path": root.join("threads/main/cards/c1.md").display().to_string(),
                "old_string": "multiplying by $n > 0$ gives $n^2 \\ge n$.",
                "new_string": "multiplying both sides by $n > 0$ gives $n^2 \\ge n$."
            }
        })
        .to_string(),
    );
    assert!(
        pre_edit_ok.status.success(),
        "valid proof edit on unlocked card must pass: {}",
        String::from_utf8_lossy(&pre_edit_ok.stderr)
    );

    let pre_bash_block = run_hook(
        "claude-pre-bash",
        &serde_json::json!({
            "tool_input": { "command": "rm -rf .evidence" }
        })
        .to_string(),
    );
    assert_eq!(pre_bash_block.status.code(), Some(2));
}

#[cfg(unix)]
#[test]
fn e2e_sync_status_and_push_against_bare_origin() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("ws");
    let bare = tmp.path().join("origin.git");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&bare).unwrap();
    run_git(&bare, &["init", "--bare", "-b", "main"]);

    let init = ac_raw_cmd(&root)
        .args([
            "init",
            "--name",
            "sync-smoke",
            "--thread",
            "main",
            "--mode",
            "informal",
            "--no-nix",
        ])
        .arg(&root)
        .output()
        .unwrap();
    assert!(init.status.success());

    run_git(&root, &["config", "user.name", "autocrank-test"]);
    run_git(&root, &["config", "user.email", "test@autocrank.local"]);
    run_git(&root, &["remote", "add", "origin", bare.to_str().unwrap()]);
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "-m", "initial workspace"]);
    run_git(&root, &["push", "-u", "origin", "main"]);

    fs::write(
        root.join("threads/main/cards/c1.md"),
        "+++\ntitle = \"Synced Card\"\n+++\n\n## Statement\n\nS.\n\n## Proof\n\nP.\n",
    )
    .unwrap();

    let sync_status = run_ac(&root, &["sync", "--status"]);
    assert!(sync_status.status.success());
    assert!(String::from_utf8_lossy(&sync_status.stdout).contains("Branch: main"));

    let sync_run = run_ac(&root, &["sync", "--no-fetch-sources"]);
    assert!(
        sync_run.status.success(),
        "sync failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&sync_run.stdout),
        String::from_utf8_lossy(&sync_run.stderr)
    );
    let local_head = git_stdout(&root, &["rev-parse", "HEAD"]);
    let remote_head = git_stdout(&bare, &["rev-parse", "refs/heads/main"]);
    assert_eq!(local_head.trim(), remote_head.trim());
}
