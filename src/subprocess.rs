use anyhow::{Context, Result};
use std::process::{ExitStatus, Stdio};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tokio::task::AbortHandle;

/// Grace window after a direct child exits before killing surviving pipe-holding grandchildren.
pub(crate) const POST_EXIT_PIPE_GRACE: Duration = Duration::from_secs(2);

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
    mut cmd: Command,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Option<Duration>,
    mut cancel_rx: Option<watch::Receiver<bool>>,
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
            _ = tokio::time::sleep(POST_EXIT_PIPE_GRACE) => None,
            _ = wait_for_cancel(crx) => {
                guard.kill_group_and_abort();
                guard.disarm();
                return Ok(RunOutcome::Cancelled);
            }
        }
    } else {
        tokio::time::timeout(POST_EXIT_PIPE_GRACE, &mut drain_fut)
            .await
            .ok()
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
