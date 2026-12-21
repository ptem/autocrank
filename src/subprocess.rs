use anyhow::{Context, Result};
use std::collections::VecDeque;
use std::process::{ExitStatus, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio::sync::watch;
use tokio::task::AbortHandle;

/// Grace window after a direct child exits before killing surviving pipe-holding grandchildren.
pub(crate) const POST_EXIT_PIPE_GRACE: Duration = Duration::from_secs(2);
/// Default per-pass upper bound for `pdflatex` / `typst compile`.
pub const DEFAULT_COMPILE_PDF_TIMEOUT: Duration = Duration::from_secs(180);
/// Default per-stream memory cap for `run_command_bounded` (8 MiB head + 8 MiB tail = 16 MiB).
pub(crate) const DEFAULT_BOUNDED_HEAD_BYTES: usize = 8 * 1024 * 1024;
pub(crate) const DEFAULT_BOUNDED_TAIL_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CapturePolicy {
    /// Keep up to `head` leading bytes and up to `tail` trailing bytes (draining the middle).
    HeadAndTail { head: usize, tail: usize },
    /// Keep only the first `max` bytes while draining excess bytes to EOF.
    HeadOnly { max: usize },
}

impl Default for CapturePolicy {
    fn default() -> Self {
        Self::HeadAndTail {
            head: DEFAULT_BOUNDED_HEAD_BYTES,
            tail: DEFAULT_BOUNDED_TAIL_BYTES,
        }
    }
}

async fn read_bounded_stream<R: AsyncRead + Unpin>(
    mut reader: R,
    policy: CapturePolicy,
) -> Vec<u8> {
    let mut chunk = vec![0u8; 16 * 1024];
    match policy {
        CapturePolicy::HeadOnly { max } => {
            let mut out = Vec::new();
            loop {
                match reader.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if out.len() < max {
                            let take = n.min(max - out.len());
                            out.extend_from_slice(&chunk[..take]);
                        }
                    }
                }
            }
            out
        }
        CapturePolicy::HeadAndTail { head, tail } => {
            let mut head_buf = Vec::new();
            let mut tail_buf: VecDeque<u8> = VecDeque::new();
            let mut dropped_middle = false;
            loop {
                match reader.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut slice = &chunk[..n];
                        if head_buf.len() < head {
                            let take = slice.len().min(head - head_buf.len());
                            head_buf.extend_from_slice(&slice[..take]);
                            slice = &slice[take..];
                        }
                        if !slice.is_empty() {
                            if tail == 0 {
                                dropped_middle = true;
                                continue;
                            }
                            if slice.len() >= tail {
                                if !tail_buf.is_empty() || slice.len() > tail {
                                    dropped_middle = true;
                                }
                                tail_buf.clear();
                                tail_buf.extend(&slice[slice.len() - tail..]);
                            } else {
                                let total = tail_buf.len() + slice.len();
                                if total > tail {
                                    let drop_n = total - tail;
                                    tail_buf.drain(0..drop_n);
                                    dropped_middle = true;
                                }
                                tail_buf.extend(slice);
                            }
                        }
                    }
                }
            }
            if dropped_middle {
                head_buf.extend_from_slice(b"\n[autocrank: output truncated]\n");
            }
            let (a, b) = tail_buf.as_slices();
            head_buf.extend_from_slice(a);
            head_buf.extend_from_slice(b);
            head_buf
        }
    }
}

/// Retry `Command::spawn` briefly on Linux's transient multi-threaded `ETXTBSY` race
/// (another thread forked while a freshly written script's writable fd was briefly open).
pub(crate) async fn spawn_tokio_command(cmd: &mut Command) -> std::io::Result<Child> {
    let mut backoff_ms = 2u64;
    for attempt in 0..6 {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 5 => {
                tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                backoff_ms = (backoff_ms * 2).min(32);
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!()
}

fn spawn_std_command(cmd: &mut std::process::Command) -> std::io::Result<std::process::Child> {
    let mut backoff_ms = 2u64;
    for attempt in 0..6 {
        match cmd.spawn() {
            Ok(child) => return Ok(child),
            Err(err) if err.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 5 => {
                std::thread::sleep(Duration::from_millis(backoff_ms));
                backoff_ms = (backoff_ms * 2).min(32);
            }
            Err(err) => return Err(err),
        }
    }
    unreachable!()
}

/// Synchronous bounded subprocess runner for short utility probes (e.g. `pdfinfo`).
/// Captures up to `max_stdout_bytes` while draining excess output on a helper thread so the child
/// never deadlocks on a full pipe or dies from `SIGPIPE`, and kills the child's process group on timeout.
pub(crate) fn run_command_bounded_sync(
    mut cmd: std::process::Command,
    timeout: Duration,
    max_stdout_bytes: usize,
) -> Result<Option<(ExitStatus, Vec<u8>)>> {
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = spawn_std_command(&mut cmd).context("failed to spawn sync subprocess")?;
    let pgid = child.id();
    let stdout = child.stdout.take();
    let (tx, rx) = std::sync::mpsc::sync_channel::<Vec<u8>>(1);
    let reader_handle = std::thread::spawn(move || {
        use std::io::Read;
        let Some(mut out) = stdout else {
            let _ = tx.send(Vec::new());
            return;
        };
        let mut buf = Vec::new();
        let mut scratch = vec![0u8; 8 * 1024];
        loop {
            match out.read(&mut scratch) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if buf.len() < max_stdout_bytes {
                        let take = n.min(max_stdout_bytes - buf.len());
                        buf.extend_from_slice(&scratch[..take]);
                    }
                }
            }
        }
        let _ = tx.send(buf);
    });

    let deadline = Instant::now() + timeout;
    let mut poll_ms = 5u64;
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    break None;
                }
                let rem = deadline.saturating_duration_since(now);
                std::thread::sleep(Duration::from_millis(poll_ms).min(rem));
                poll_ms = (poll_ms * 2).min(25);
            }
            Err(_) => break None,
        }
    };

    match status {
        Some(st) => {
            let grace = deadline
                .saturating_duration_since(Instant::now())
                .min(Duration::from_millis(250));
            let captured = match rx.recv_timeout(grace) {
                Ok(bytes) => {
                    let _ = reader_handle.join();
                    bytes
                }
                Err(_) => {
                    // A surviving grandchild kept stdout open after direct child exit; kill its
                    // process group so the pipe closes promptly and collect whatever was buffered.
                    kill_process_group_id(pgid);
                    let bytes = rx
                        .recv_timeout(Duration::from_millis(250))
                        .unwrap_or_default();
                    let _ = reader_handle.join();
                    bytes
                }
            };
            Ok(Some((st, captured)))
        }
        None => {
            kill_process_group_id(pgid);
            let _ = child.kill();
            let _ = child.wait();
            let _ = rx.recv_timeout(Duration::from_millis(250));
            let _ = reader_handle.join();
            Ok(None)
        }
    }
}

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

/// Race-free counter for active background tasks owned by a server instance.
/// Uses `watch::channel(0usize)` so `wait_zero` never hits a `Notify` lost-wakeup window.
#[derive(Clone)]
pub(crate) struct ActiveTaskTracker {
    tx: watch::Sender<usize>,
}

/// RAII token decrementing an `ActiveTaskTracker` on drop.
pub(crate) struct BgTaskGuard {
    tx: watch::Sender<usize>,
}

impl Drop for BgTaskGuard {
    fn drop(&mut self) {
        self.tx.send_modify(|n| {
            *n = n.saturating_sub(1);
        });
    }
}

impl ActiveTaskTracker {
    pub(crate) fn new() -> Self {
        let (tx, _) = watch::channel(0usize);
        Self { tx }
    }

    pub(crate) fn track(&self) -> BgTaskGuard {
        self.tx.send_modify(|n| {
            *n = n.saturating_add(1);
        });
        BgTaskGuard {
            tx: self.tx.clone(),
        }
    }

    #[cfg(test)]
    pub(crate) fn active_count(&self) -> usize {
        *self.tx.borrow()
    }

    /// Wait up to `timeout` for all tracked background tasks to finish.
    pub(crate) async fn wait_zero(&self, timeout: Duration) -> bool {
        let mut rx = self.tx.subscribe();
        tokio::time::timeout(timeout, rx.wait_for(|&n| n == 0))
            .await
            .is_ok_and(|res| res.is_ok())
    }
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
/// optional wall-clock timeout, optional `cancel_rx`, bounded stream capture (16 MiB default),
/// and bounded post-exit pipe draining so orphaned grandchildren never wedge callers or leak descriptors.
pub(crate) async fn run_command_bounded(
    cmd: Command,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Option<Duration>,
    cancel_rx: Option<watch::Receiver<bool>>,
) -> Result<RunOutcome> {
    run_command_bounded_with_policy(
        cmd,
        stdin_bytes,
        timeout,
        cancel_rx,
        CapturePolicy::default(),
    )
    .await
}

/// Controls whether `run_command_bounded*` tears down the child's process group immediately on
/// clean exit (reaping detached grandchildren like `sage-cleaner` that closed stdio pipes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PostExitTeardown {
    GraceOnly,
    KillGroup,
}

pub(crate) async fn run_command_bounded_with_policy(
    cmd: Command,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Option<Duration>,
    cancel_rx: Option<watch::Receiver<bool>>,
    capture_policy: CapturePolicy,
) -> Result<RunOutcome> {
    run_command_bounded_with_teardown(
        cmd,
        stdin_bytes,
        timeout,
        cancel_rx,
        capture_policy,
        PostExitTeardown::GraceOnly,
    )
    .await
}

pub(crate) async fn run_command_bounded_with_teardown(
    cmd: Command,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Option<Duration>,
    cancel_rx: Option<watch::Receiver<bool>>,
    capture_policy: CapturePolicy,
    teardown: PostExitTeardown,
) -> Result<RunOutcome> {
    run_command_bounded_with_grace(
        cmd,
        stdin_bytes,
        timeout,
        cancel_rx,
        POST_EXIT_PIPE_GRACE,
        capture_policy,
        teardown,
    )
    .await
}

async fn run_command_bounded_with_grace(
    mut cmd: Command,
    stdin_bytes: Option<Vec<u8>>,
    timeout: Option<Duration>,
    mut cancel_rx: Option<watch::Receiver<bool>>,
    pipe_grace: Duration,
    capture_policy: CapturePolicy,
    teardown: PostExitTeardown,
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

    let mut child = spawn_tokio_command(&mut cmd)
        .await
        .context("failed to spawn subprocess")?;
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

    let stdout_task = child.stdout.take().map(|stdout| {
        let h = tokio::spawn(read_bounded_stream(stdout, capture_policy));
        guard.track_task(h.abort_handle());
        h
    });

    let stderr_task = child.stderr.take().map(|stderr| {
        let h = tokio::spawn(read_bounded_stream(stderr, capture_policy));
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
            if teardown == PostExitTeardown::KillGroup {
                guard.kill_group_only();
            }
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

/// Default byte caps for live-streamed exploratory Lab scripts.
#[derive(Debug, Clone, Copy)]
pub(crate) struct StreamCaps {
    pub(crate) max_stdout_bytes: usize,
    pub(crate) max_stderr_bytes: usize,
    pub(crate) max_line_bytes: usize,
}

impl Default for StreamCaps {
    fn default() -> Self {
        Self {
            max_stdout_bytes: 2 * 1024 * 1024,
            max_stderr_bytes: 512 * 1024,
            max_line_bytes: 4 * 1024,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StreamKind {
    Stdout,
    Stderr,
}

#[derive(Debug)]
pub(crate) enum StreamOutcome {
    Completed(ExitStatus),
    OutputLimitExceeded {
        stream: StreamKind,
        limit_bytes: usize,
    },
    Cancelled,
    TimedOut,
}

enum StreamingWaitResult {
    Exited(ExitStatus),
    Cancelled,
    TimedOut,
    LimitExceeded(StreamKind, usize),
}

fn emit_stream_line<F>(on_line: &F, kind: StreamKind, line_buf: &mut Vec<u8>, truncated: &mut bool)
where
    F: Fn(StreamKind, String) + Send + Sync + 'static,
{
    if line_buf.last() == Some(&b'\r') {
        line_buf.pop();
    }
    let mut line = String::from_utf8_lossy(line_buf).into_owned();
    if *truncated {
        line.push_str(" ... [line truncated]");
    }
    on_line(kind, line);
    line_buf.clear();
    *truncated = false;
}

async fn drain_stream_chunks<R, F>(
    mut reader: R,
    kind: StreamKind,
    max_bytes: usize,
    max_line_bytes: usize,
    limit_tx: watch::Sender<Option<(StreamKind, usize)>>,
    on_line: Arc<F>,
) -> usize
where
    R: AsyncRead + Unpin,
    F: Fn(StreamKind, String) + Send + Sync + 'static,
{
    let mut chunk = [0u8; 8192];
    let mut line_buf = Vec::new();
    let mut line_truncated = false;
    let mut total_bytes = 0usize;

    while let Ok(n) = reader.read(&mut chunk).await {
        if n == 0 {
            break;
        }
        total_bytes = total_bytes.saturating_add(n);
        if total_bytes > max_bytes {
            let _ = limit_tx.send(Some((kind, max_bytes)));
            return total_bytes;
        }
        for &b in &chunk[..n] {
            if b == b'\n' {
                emit_stream_line(on_line.as_ref(), kind, &mut line_buf, &mut line_truncated);
            } else if line_buf.len() < max_line_bytes {
                line_buf.push(b);
            } else {
                line_truncated = true;
            }
        }
    }
    if !line_buf.is_empty() {
        emit_stream_line(on_line.as_ref(), kind, &mut line_buf, &mut line_truncated);
    }
    total_bytes
}

async fn wait_for_limit(
    rx: &mut watch::Receiver<Option<(StreamKind, usize)>>,
) -> (StreamKind, usize) {
    if let Some(hit) = *rx.borrow() {
        return hit;
    }
    while rx.changed().await.is_ok() {
        if let Some(hit) = *rx.borrow() {
            return hit;
        }
    }
    std::future::pending().await
}

async fn wait_streaming_child(
    child: &mut Child,
    timeout: Duration,
    cancel_rx: &mut Option<watch::Receiver<bool>>,
    limit_rx: &mut watch::Receiver<Option<(StreamKind, usize)>>,
) -> Result<StreamingWaitResult> {
    if let Some(crx) = cancel_rx.as_mut() {
        tokio::select! {
            res = child.wait() => Ok(StreamingWaitResult::Exited(res?)),
            _ = tokio::time::sleep(timeout) => Ok(StreamingWaitResult::TimedOut),
            _ = wait_for_cancel(crx) => Ok(StreamingWaitResult::Cancelled),
            (stream, limit) = wait_for_limit(limit_rx) => {
                Ok(StreamingWaitResult::LimitExceeded(stream, limit))
            }
        }
    } else {
        tokio::select! {
            res = child.wait() => Ok(StreamingWaitResult::Exited(res?)),
            _ = tokio::time::sleep(timeout) => Ok(StreamingWaitResult::TimedOut),
            (stream, limit) = wait_for_limit(limit_rx) => {
                Ok(StreamingWaitResult::LimitExceeded(stream, limit))
            }
        }
    }
}

async fn await_stream_tasks(
    stdout_task: Option<tokio::task::JoinHandle<usize>>,
    stderr_task: Option<tokio::task::JoinHandle<usize>>,
) {
    if let Some(t) = stdout_task {
        let _ = t.await;
    }
    if let Some(t) = stderr_task {
        let _ = t.await;
    }
}

async fn teardown_streaming_child(
    guard: &mut ProcessGroupGuard,
    child: &mut Child,
    stdout_task: Option<tokio::task::JoinHandle<usize>>,
    stderr_task: Option<tokio::task::JoinHandle<usize>>,
) {
    guard.kill_group_and_abort();
    let _ = child.kill().await;
    let _ = child.wait().await;
    await_stream_tasks(stdout_task, stderr_task).await;
    guard.disarm();
}

/// Spawn a headless child in its own process group with fixed-chunk bounded stdout/stderr
/// streaming, live line callback, wall-clock timeout, cancellation, and immediate termination
/// on output-cap breach.
pub(crate) async fn run_command_streaming<F>(
    mut cmd: Command,
    timeout: Duration,
    mut cancel_rx: Option<watch::Receiver<bool>>,
    caps: StreamCaps,
    on_line: F,
) -> Result<StreamOutcome>
where
    F: Fn(StreamKind, String) + Send + Sync + 'static,
{
    if cancel_rx.as_ref().is_some_and(|rx| *rx.borrow()) {
        return Ok(StreamOutcome::Cancelled);
    }

    configure_process_group(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = spawn_tokio_command(&mut cmd)
        .await
        .context("failed to spawn subprocess")?;
    let mut guard = ProcessGroupGuard::new(&child);
    let on_line = Arc::new(on_line);
    let (limit_tx, mut limit_rx) = watch::channel::<Option<(StreamKind, usize)>>(None);

    let mut stdout_task = child.stdout.take().map(|stdout| {
        let h = tokio::spawn(drain_stream_chunks(
            stdout,
            StreamKind::Stdout,
            caps.max_stdout_bytes,
            caps.max_line_bytes,
            limit_tx.clone(),
            Arc::clone(&on_line),
        ));
        guard.track_task(h.abort_handle());
        h
    });
    let mut stderr_task = child.stderr.take().map(|stderr| {
        let h = tokio::spawn(drain_stream_chunks(
            stderr,
            StreamKind::Stderr,
            caps.max_stderr_bytes,
            caps.max_line_bytes,
            limit_tx,
            on_line,
        ));
        guard.track_task(h.abort_handle());
        h
    });

    let status =
        match wait_streaming_child(&mut child, timeout, &mut cancel_rx, &mut limit_rx).await? {
            StreamingWaitResult::Exited(st) => st,
            StreamingWaitResult::Cancelled => {
                teardown_streaming_child(&mut guard, &mut child, stdout_task, stderr_task).await;
                return Ok(StreamOutcome::Cancelled);
            }
            StreamingWaitResult::TimedOut => {
                teardown_streaming_child(&mut guard, &mut child, stdout_task, stderr_task).await;
                return Ok(StreamOutcome::TimedOut);
            }
            StreamingWaitResult::LimitExceeded(stream, limit_bytes) => {
                teardown_streaming_child(&mut guard, &mut child, stdout_task, stderr_task).await;
                return Ok(StreamOutcome::OutputLimitExceeded {
                    stream,
                    limit_bytes,
                });
            }
        };

    // Drain pipes bounded by `POST_EXIT_PIPE_GRACE` and `cancel_rx`, keeping task handles
    // accessible so aborted tasks are always awaited before returning.
    let mut cancelled_in_drain = false;
    if stdout_task.is_some() || stderr_task.is_some() {
        let grace = tokio::time::sleep(POST_EXIT_PIPE_GRACE);
        tokio::pin!(grace);
        let drain_step = async {
            if let Some(t) = stdout_task.as_mut() {
                let _ = t.await;
                stdout_task = None;
            }
            if let Some(t) = stderr_task.as_mut() {
                let _ = t.await;
                stderr_task = None;
            }
        };
        if let Some(crx) = cancel_rx.as_mut() {
            tokio::select! {
                () = drain_step => {}
                () = &mut grace => {}
                () = wait_for_cancel(crx) => {
                    cancelled_in_drain = true;
                }
            }
        } else {
            tokio::select! {
                () = drain_step => {}
                () = &mut grace => {}
            }
        }
    }

    if cancelled_in_drain {
        guard.kill_group_and_abort();
        await_stream_tasks(stdout_task, stderr_task).await;
        guard.disarm();
        return Ok(StreamOutcome::Cancelled);
    }

    if stdout_task.is_some() || stderr_task.is_some() {
        guard.kill_group_only();
        let _ = tokio::time::timeout(Duration::from_millis(250), async {
            if let Some(t) = stdout_task.as_mut() {
                let _ = t.await;
                stdout_task = None;
            }
            if let Some(t) = stderr_task.as_mut() {
                let _ = t.await;
                stderr_task = None;
            }
        })
        .await;
        guard.kill_group_and_abort();
        await_stream_tasks(stdout_task, stderr_task).await;
    }
    guard.disarm();

    if let Some((stream, limit_bytes)) = *limit_rx.borrow() {
        return Ok(StreamOutcome::OutputLimitExceeded {
            stream,
            limit_bytes,
        });
    }

    Ok(StreamOutcome::Completed(status))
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
            CapturePolicy::default(),
            PostExitTeardown::GraceOnly,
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
            CapturePolicy::default(),
            PostExitTeardown::GraceOnly,
        ));
        let gc_drain_pid = wait_for_pid_file(&gc_drain).await;
        let parent_pid = wait_for_pid_file(&parent_file).await;
        wait_until_dead(&parent_pid).await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        tx.send(true).unwrap();
        let drain_outcome = handle.await.unwrap().unwrap();
        assert!(matches!(drain_outcome, RunOutcome::Cancelled));
        wait_until_dead(&gc_drain_pid).await;

        // 3. `PostExitTeardown::KillGroup` immediately reaps detached grandchildren that closed
        //    stdio (matching `sage-cleaner >/dev/null 2>&1 &`).
        let gc_detached = dir.path().join("detached_gc.pid");
        let mut detached_cmd = Command::new("/bin/sh");
        detached_cmd.args([
            "-c",
            "printf 'clean-ok'; sleep 30 </dev/null >/dev/null 2>&1 & echo $! > \"$1\"",
            "_",
            gc_detached.to_str().unwrap(),
        ]);
        let detached_out = run_command_bounded_with_teardown(
            detached_cmd,
            None,
            Some(Duration::from_secs(10)),
            None,
            CapturePolicy::default(),
            PostExitTeardown::KillGroup,
        )
        .await
        .unwrap();
        match detached_out {
            RunOutcome::Completed { status, stdout, .. } => {
                assert!(status.success());
                assert_eq!(stdout, b"clean-ok");
            }
            other => panic!("expected Completed, got {other:?}"),
        }
        let gc_det_pid = wait_for_pid_file(&gc_detached).await;
        wait_until_dead(&gc_det_pid).await;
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

    #[cfg(unix)]
    #[tokio::test]
    async fn streaming_enforces_non_newline_output_cap_and_cancel() {
        // 1. Non-newline noisy stream hits 16 KiB cap quickly without waiting for 10s timeout.
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            "while true; do printf 'xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx'; done",
        ]);
        let caps = StreamCaps {
            max_stdout_bytes: 16 * 1024,
            max_stderr_bytes: 8 * 1024,
            max_line_bytes: 256,
        };
        let t0 = std::time::Instant::now();
        let out = run_command_streaming(cmd, Duration::from_secs(10), None, caps, |_, _| {})
            .await
            .unwrap();
        assert!(
            matches!(
                out,
                StreamOutcome::OutputLimitExceeded {
                    stream: StreamKind::Stdout,
                    limit_bytes: 16384
                }
            ),
            "expected stdout cap breach, got {out:?}"
        );
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "cap breach took too long: {:?}",
            t0.elapsed()
        );

        // 2. Cancellation immediately kills a sleeping child.
        let (tx, rx) = watch::channel(false);
        let mut cmd2 = Command::new("/bin/sh");
        cmd2.args(["-c", "echo started; sleep 20"]);
        let handle = tokio::spawn(async move {
            run_command_streaming(
                cmd2,
                Duration::from_secs(10),
                Some(rx),
                StreamCaps::default(),
                |_, _| {},
            )
            .await
            .unwrap()
        });
        tokio::time::sleep(Duration::from_millis(120)).await;
        let _ = tx.send(true);
        let res = handle.await.unwrap();
        assert!(matches!(res, StreamOutcome::Cancelled), "got {res:?}");
    }

    #[tokio::test]
    async fn active_task_tracker_waits_without_lost_wakeup() {
        let tracker = ActiveTaskTracker::new();
        assert_eq!(tracker.active_count(), 0);
        assert!(tracker.wait_zero(Duration::from_millis(50)).await);

        let g1 = tracker.track();
        let g2 = tracker.track();
        assert_eq!(tracker.active_count(), 2);
        assert!(!tracker.wait_zero(Duration::from_millis(20)).await);

        let t_bg = tracker.clone();
        let waiter = tokio::spawn(async move { t_bg.wait_zero(Duration::from_secs(2)).await });
        drop(g1);
        tokio::time::sleep(Duration::from_millis(15)).await;
        assert_eq!(tracker.active_count(), 1);
        drop(g2);
        assert!(waiter.await.unwrap());
        assert_eq!(tracker.active_count(), 0);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn bounded_capture_policies_and_sync_probe_respect_caps_and_timeouts() {
        // 1. HeadAndTail truncates oversized middle with newline-framed marker while preserving sentinel.
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            "printf 'HEAD-LINE\\n'; i=0; while [ $i -lt 500 ]; do printf '0123456789abcdef'; i=$((i+1)); done; printf '\\nTAIL-SENTINEL\\n'",
        ]);
        let outcome = run_command_bounded_with_policy(
            cmd,
            None,
            Some(Duration::from_secs(5)),
            None,
            CapturePolicy::HeadAndTail { head: 64, tail: 64 },
        )
        .await
        .unwrap();
        let RunOutcome::Completed { status, stdout, .. } = outcome else {
            panic!("expected Completed");
        };
        assert!(status.success());
        let text = String::from_utf8_lossy(&stdout);
        assert!(text.starts_with("HEAD-LINE\n"), "got: {text:?}");
        assert!(
            text.contains("\n[autocrank: output truncated]\n"),
            "missing newline-framed truncation seam: {text:?}"
        );
        assert!(
            text.lines().any(|l| l.trim() == "TAIL-SENTINEL"),
            "trailing sentinel line must stay intact: {text:?}"
        );

        // 2. HeadOnly keeps exact leading bytes and drains excess without pipe stall.
        let mut cmd_head = Command::new("/bin/sh");
        cmd_head.args([
            "-c",
            "printf 'PAGE1\\fPAGE2\\f'; i=0; while [ $i -lt 1000 ]; do printf 'zzzzzzzzzzzzzzzz'; i=$((i+1)); done",
        ]);
        let head_out = run_command_bounded_with_policy(
            cmd_head,
            None,
            Some(Duration::from_secs(5)),
            None,
            CapturePolicy::HeadOnly { max: 32 },
        )
        .await
        .unwrap();
        let RunOutcome::Completed { status, stdout, .. } = head_out else {
            panic!("expected Completed");
        };
        assert!(status.success());
        assert_eq!(stdout.len(), 32);
        assert!(stdout.starts_with(b"PAGE1\x0cPAGE2\x0c"));

        // 3. Sync helper captures bounded prefix while draining >cap output without SIGPIPE, and kills hung children.
        let mut big_sync = std::process::Command::new("/bin/sh");
        big_sync.args([
            "-c",
            "printf 'Pages:          42\\n'; dd if=/dev/zero bs=4096 count=64 2>/dev/null | tr '\\0' 'x'",
        ]);
        let (st_big, bytes_big) = run_command_bounded_sync(big_sync, Duration::from_secs(5), 256)
            .unwrap()
            .expect("should finish before timeout");
        assert!(
            st_big.success(),
            "draining reader must avoid SIGPIPE failure"
        );
        assert_eq!(bytes_big.len(), 256);
        assert!(String::from_utf8_lossy(&bytes_big).starts_with("Pages:          42\n"));

        let mut hung_sync = std::process::Command::new("/bin/sh");
        hung_sync.args(["-c", "sleep 20"]);
        let t0 = Instant::now();
        let timed = run_command_bounded_sync(hung_sync, Duration::from_millis(150), 256).unwrap();
        assert!(
            timed.is_none(),
            "hung sync child must return None on timeout"
        );
        assert!(t0.elapsed() < Duration::from_secs(3));

        // 4. Direct child exiting while a background grandchild holds stdout open must still
        // terminate promptly via process-group kill and preserve captured output.
        let mut gc_sync = std::process::Command::new("/bin/sh");
        gc_sync.args(["-c", "printf 'Pages: 7\\n'; sleep 30 &"]);
        let t1 = Instant::now();
        let (st_gc, bytes_gc) = run_command_bounded_sync(gc_sync, Duration::from_secs(3), 256)
            .unwrap()
            .expect("child exited cleanly");
        assert!(st_gc.success());
        assert!(
            t1.elapsed() < Duration::from_secs(2),
            "grandchild holding stdout stalled sync helper for {:?}",
            t1.elapsed()
        );
        assert!(String::from_utf8_lossy(&bytes_gc).contains("Pages: 7"));
    }
}
