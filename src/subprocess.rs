use anyhow::{Context, Result};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tokio::task::AbortHandle;

/// Grace window after a direct child exits before killing surviving pipe-holding grandchildren.
pub(crate) const POST_EXIT_PIPE_GRACE: Duration = Duration::from_secs(2);
/// Default per-pass upper bound for `pdflatex` / `typst compile`.
pub const DEFAULT_COMPILE_PDF_TIMEOUT: Duration = Duration::from_secs(180);

/// Configure a headless child `Command` so it runs in its own Unix process group and is killed
/// if its future is dropped (do NOT use on mutating `git` commands).
pub(crate) fn configure_process_group(cmd: &mut Command) {
    cmd.kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
}

/// Best-effort termination of an entire Unix process group (`kill -KILL -<pgid>`), using zero
/// `unsafe` code and zero extra crates.
pub(crate) fn kill_process_group_id(pgid: u32) {
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("kill")
            .args(["-s", "KILL", "--", &format!("-{pgid}")])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    #[cfg(not(unix))]
    {
        let _ = pgid;
    }
}

/// Wait until a cancellation watch channel transitions to `true`.
pub(crate) async fn wait_for_cancel(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    while rx.changed().await.is_ok() {
        if *rx.borrow() {
            return;
        }
    }
    std::future::pending::<()>().await;
}

/// RAII teardown guard for a spawned process group and its auxiliary I/O tasks.
/// If dropped while still armed (for example, on outer `tokio::time::timeout` cancellation),
/// it aborts all tracked reader/writer tasks (releasing any `broadcast::Sender` clones so
/// `log_pump.await` never deadlocks) and sends `SIGKILL` to `-pgid`.
pub(crate) struct ProcessGroupGuard {
    pgid: Option<u32>,
    tasks: Vec<AbortHandle>,
}

impl ProcessGroupGuard {
    pub(crate) fn new(child: &Child) -> Self {
        Self {
            pgid: child.id(),
            tasks: Vec::new(),
        }
    }

    pub(crate) fn track_task(&mut self, handle: AbortHandle) {
        self.tasks.push(handle);
    }

    pub(crate) fn kill_group_only(&self) {
        if let Some(pgid) = self.pgid {
            kill_process_group_id(pgid);
        }
    }

    pub(crate) fn kill_group_and_abort(&mut self) {
        for h in &self.tasks {
            h.abort();
        }
        self.kill_group_only();
    }

    /// Disarm after the child and its pipes have finished cleanly so OS PID reuse cannot be hit.
    pub(crate) fn disarm(&mut self) {
        self.pgid = None;
        self.tasks.clear();
    }
}

impl Drop for ProcessGroupGuard {
    fn drop(&mut self) {
        if self.pgid.is_some() {
            self.kill_group_and_abort();
        }
    }
}

#[derive(Debug)]
pub(crate) enum RunOutcome {
    Completed {
        status: ExitStatus,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    Cancelled,
    TimedOut,
}

/// Spawn a headless child in its own process group with concurrent stdin/stdout/stderr piping,
/// optional wall-clock timeout, optional `cancel_rx`, and bounded post-exit pipe draining so
/// orphaned grandchildren never wedge callers or leak descriptors.
pub(crate) async fn run_command_bounded(
    cmd: Command,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Option<Duration>,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<RunOutcome> {
    run_command_bounded_with_grace(cmd, stdin_bytes, timeout, cancel_rx, POST_EXIT_PIPE_GRACE).await
}

async fn run_command_bounded_with_grace(
    mut cmd: Command,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Option<Duration>,
    mut cancel_rx: Option<watch::Receiver<bool>>,
    pipe_grace: Duration,
) -> Result<RunOutcome> {
    if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
        return Ok(RunOutcome::Cancelled);
    }

    configure_process_group(&mut cmd);
    if stdin_bytes.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    let mut child = cmd.spawn().context("failed to spawn subprocess")?;
    let mut guard = ProcessGroupGuard::new(&child);

    let stdin_task = if let Some(payload) = stdin_bytes {
        child.stdin.take().map(|mut stdin| {
            let h = tokio::spawn(async move {
                let res = stdin.write_all(&payload).await;
                let _ = stdin.shutdown().await;
                res
            });
            guard.track_task(h.abort_handle());
            h
        })
    } else {
        None
    };

    let stdout_task = child.stdout.take().map(|mut stdout| {
        let h = tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = stdout.read_to_end(&mut buf).await;
            buf
        });
        guard.track_task(h.abort_handle());
        h
    });

    let stderr_task = child.stderr.take().map(|mut stderr| {
        let h = tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = stderr.read_to_end(&mut buf).await;
            buf
        });
        guard.track_task(h.abort_handle());
        h
    });

    let wait_outcome = match (timeout, cancel_rx.as_mut()) {
        (Some(dur), Some(crx)) => {
            tokio::select! {
                res = child.wait() => Ok(res?),
                _ = tokio::time::sleep(dur) => Err(false),
                _ = wait_for_cancel(crx) => Err(true),
            }
        }
        (Some(dur), None) => {
            tokio::select! {
                res = child.wait() => Ok(res?),
                _ = tokio::time::sleep(dur) => Err(false),
            }
        }
        (None, Some(crx)) => {
            tokio::select! {
                res = child.wait() => Ok(res?),
                _ = wait_for_cancel(crx) => Err(true),
            }
        }
        (None, None) => Ok(child.wait().await?),
    };

    let status = match wait_outcome {
        Ok(st) => st,
        Err(was_cancelled) => {
            guard.kill_group_and_abort();
            let _ = child.kill().await;
            let _ = child.wait().await;
            guard.disarm();
            return Ok(if was_cancelled {
                RunOutcome::Cancelled
            } else {
                RunOutcome::TimedOut
            });
        }
    };

    // Drain pipes bounded by `POST_EXIT_PIPE_GRACE` and `cancel_rx` so a surviving grandchild
    // that inherited stdout/stderr cannot hang post-exit collection.
    let mut drain_fut = Box::pin(async {
        if let Some(st) = stdin_task {
            let _ = st.await;
        }
        let out = match stdout_task {
            Some(t) => t.await.unwrap_or_default(),
            None => Vec::new(),
        };
        let err = match stderr_task {
            Some(t) => t.await.unwrap_or_default(),
            None => Vec::new(),
        };
        (out, err)
    });

    let drained = if let Some(crx) = cancel_rx.as_mut() {
        tokio::select! {
            pair = &mut drain_fut => Some(pair),
            _ = tokio::time::sleep(pipe_grace) => None,
            _ = wait_for_cancel(crx) => {
                guard.kill_group_and_abort();
                guard.disarm();
                return Ok(RunOutcome::Cancelled);
            }
        }
    } else {
        tokio::time::timeout(pipe_grace, &mut drain_fut).await.ok()
    };

    match drained {
        Some((stdout, stderr)) => {
            guard.disarm();
            Ok(RunOutcome::Completed {
                status,
                stdout,
                stderr,
            })
        }
        None => {
            // A detached grandchild kept stdout/stderr open past the grace window; kill the
            // process group first so the pipe write-ends close and we still collect buffered bytes.
            guard.kill_group_only();
            let (stdout, stderr) = tokio::time::timeout(Duration::from_millis(250), &mut drain_fut)
                .await
                .unwrap_or_default();
            guard.kill_group_and_abort();
            guard.disarm();
            Ok(RunOutcome::Completed {
                status,
                stdout,
                stderr,
            })
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;
    #[cfg(unix)]
    use std::fs;
    #[cfg(unix)]
    use std::path::{Path, PathBuf};

    #[cfg(unix)]
    fn pid_alive(pid: &str) -> bool {
        let exists = std::process::Command::new("kill")
            .args(["-0", pid])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success());
        if !exists {
            return false;
        }
        // In Linux containers/sandboxes without a reaping PID 1, killed orphans remain as
        // zombies (`Z`/`X`) for which `kill -0` still returns 0.
        if let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat"))
            && let Some((_, rest)) = stat.rsplit_once(") ")
            && rest.starts_with(['Z', 'X'])
        {
            return false;
        }
        true
    }

    #[cfg(unix)]
    async fn wait_for_pid_file(path: &Path) -> String {
        for _ in 0..80 {
            if let Ok(s) = fs::read_to_string(path)
                && !s.trim().is_empty()
            {
                return s.trim().to_string();
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("timed out waiting for pid file {}", path.display());
    }

    #[cfg(unix)]
    async fn wait_until_dead(pid: &str) {
        for _ in 0..80 {
            if !pid_alive(pid) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("process {pid} remained alive after process-group teardown");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_command_bounded_pipes_stdin_stdout_stderr_and_exit_code() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", "cat; printf 'err-msg\\n' >&2"]);
        let out = run_command_bounded(cmd, Some(b"hello stdin\n".to_vec()), None, None)
            .await
            .unwrap();
        match out {
            RunOutcome::Completed {
                status,
                stdout,
                stderr,
            } => {
                assert!(status.success());
                assert_eq!(stdout, b"hello stdin\n");
                assert_eq!(stderr, b"err-msg\n");
            }
            other => panic!("expected Completed, got {other:?}"),
        }

        let mut fail_cmd = Command::new("/bin/sh");
        fail_cmd.args(["-c", "exit 7"]);
        let fail_out = run_command_bounded(fail_cmd, None, None, None)
            .await
            .unwrap();
        match fail_out {
            RunOutcome::Completed { status, .. } => assert_eq!(status.code(), Some(7)),
            other => panic!("expected Completed with code 7, got {other:?}"),
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_command_bounded_times_out_and_kills_grandchild_group() {
        let dir = tempfile::tempdir().unwrap();
        let gc_file = dir.path().join("gc.pid");
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            "sleep 30 & echo $! > \"$1\"; wait",
            "_",
            gc_file.to_str().unwrap(),
        ]);

        let outcome = run_command_bounded(cmd, None, Some(Duration::from_millis(250)), None)
            .await
            .unwrap();
        assert!(matches!(outcome, RunOutcome::TimedOut));
        if let Ok(pid) = fs::read_to_string(&gc_file)
            && !pid.trim().is_empty()
        {
            wait_until_dead(pid.trim()).await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_command_bounded_honors_prespawn_and_midrun_cancellation() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Pre-spawn cancellation must return Cancelled without spawning the child.
        let marker = dir.path().join("should_not_exist");
        let (tx_pre, rx_pre) = watch::channel(true);
        let mut pre_cmd = Command::new("/bin/sh");
        pre_cmd.args(["-c", "echo ran > \"$1\"", "_", marker.to_str().unwrap()]);
        let pre_out = run_command_bounded(pre_cmd, None, None, Some(rx_pre))
            .await
            .unwrap();
        assert!(matches!(pre_out, RunOutcome::Cancelled));
        assert!(!marker.exists());
        drop(tx_pre);

        // 2. Mid-run cancellation using a PID-file readiness barrier (no fixed sleep).
        let gc_file: PathBuf = dir.path().join("midrun_gc.pid");
        let (tx, rx) = watch::channel(false);
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            "sleep 30 & echo $! > \"$1\"; wait",
            "_",
            gc_file.to_str().unwrap(),
        ]);
        let handle = tokio::spawn(run_command_bounded(
            cmd,
            None,
            Some(Duration::from_secs(10)),
            Some(rx),
        ));
        let gc_pid = wait_for_pid_file(&gc_file).await;
        assert!(
            pid_alive(&gc_pid),
            "grandchild should be running before cancel"
        );
        tx.send(true).unwrap();
        let outcome = handle.await.unwrap().unwrap();
        assert!(matches!(outcome, RunOutcome::Cancelled));
        wait_until_dead(&gc_pid).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn run_command_bounded_reaps_pipe_holding_grandchild_on_grace_and_drain_cancel() {
        let dir = tempfile::tempdir().unwrap();

        // 1. Grace timeout kills surviving pipe-holding grandchild while retaining stdout.
        let gc_grace = dir.path().join("grace_gc.pid");
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            "printf 'parent-out'; sleep 30 & echo $! > \"$1\"",
            "_",
            gc_grace.to_str().unwrap(),
        ]);
        let started = std::time::Instant::now();
        let outcome = run_command_bounded_with_grace(
            cmd,
            None,
            Some(Duration::from_secs(10)),
            None,
            Duration::from_millis(150),
        )
        .await
        .unwrap();
        assert!(started.elapsed() < Duration::from_secs(3));
        match outcome {
            RunOutcome::Completed { status, stdout, .. } => {
                assert!(status.success());
                assert_eq!(stdout, b"parent-out");
            }
            other => panic!("expected Completed after grace window, got {other:?}"),
        }
        let gc_pid = wait_for_pid_file(&gc_grace).await;
        wait_until_dead(&gc_pid).await;

        // 2. Cancellation during post-exit pipe drain kills surviving grandchild and returns Cancelled.
        let gc_drain = dir.path().join("drain_gc.pid");
        let parent_file = dir.path().join("drain_parent.pid");
        let (tx, rx) = watch::channel(false);
        let mut drain_cmd = Command::new("/bin/sh");
        drain_cmd.args([
            "-c",
            "sleep 30 & echo $! > \"$1\"; echo $$ > \"$2\"",
            "_",
            gc_drain.to_str().unwrap(),
            parent_file.to_str().unwrap(),
        ]);
        let handle = tokio::spawn(run_command_bounded_with_grace(
            drain_cmd,
            None,
            Some(Duration::from_secs(10)),
            Some(rx),
            Duration::from_secs(10),
        ));
        let gc_drain_pid = wait_for_pid_file(&gc_drain).await;
        let parent_pid = wait_for_pid_file(&parent_file).await;
        wait_until_dead(&parent_pid).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        tx.send(true).unwrap();
        let drain_outcome = handle.await.unwrap().unwrap();
        assert!(matches!(drain_outcome, RunOutcome::Cancelled));
        wait_until_dead(&gc_drain_pid).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn process_group_guard_drop_kills_child_and_grandchild() {
        let dir = tempfile::tempdir().unwrap();
        let gc_file = dir.path().join("drop_gc.pid");
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            "sleep 30 & echo $! > \"$1\"; wait",
            "_",
            gc_file.to_str().unwrap(),
        ]);
        configure_process_group(&mut cmd);
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        let mut child = cmd.spawn().unwrap();
        let guard = ProcessGroupGuard::new(&child);
        let gc_pid = wait_for_pid_file(&gc_file).await;
        assert!(pid_alive(&gc_pid));
        drop(guard);
        let _ = child.wait().await;
        wait_until_dead(&gc_pid).await;
    }
}
