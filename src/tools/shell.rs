//! Native `shell` tool: run one command under the platform shell in the
//! session directory, stream its stdout/stderr as text chunks, and return
//! a bounded head/tail rendering plus the exit status.
//!
//! The bounded-retention and incremental-decoding semantics follow the
//! Codex utilities evaluated in `docs/design/source-map.md`
//! (`codex-rs/utils/head-tail-buffer` and `codex-rs/utils/stream-parser`
//! at openai/codex 16dc7ef). This is an independent local implementation;
//! no upstream code is imported, so no import attribution applies.
//!
//! stdout and stderr are drained by concurrent tasks, so a process
//! filling both pipes cannot deadlock. Each stream is streamed in
//! bounded-size chunks (reassembled across split UTF-8 sequences) while
//! only a bounded head/tail of raw bytes is retained for the final
//! outcome. Streamed progress is capped per stream at the same budget,
//! so an output flood cannot grow the session without bound; draining
//! and retention continue past the cap.
//!
//! Cancellation and dropping the dispatch future both kill the child's
//! whole process group (Unix) and reap the leader: cancellation aborts
//! and awaits the drain tasks before returning, while a drop closes the
//! stream gate, aborts the drains, kills synchronously, and reaps from
//! a spawned task (signalled through [`ShellProcess::reaped`]). Once a
//! call ends, its gate is closed, so no detached drain task can deliver
//! stale chunks into a later call.

use std::collections::VecDeque;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::contracts::{Call, CancelToken, Outcome, Status};

/// Sink for streamed output chunks. `NativeTools` builds one per
/// dispatch from the installed report sink, capturing the call's
/// id/name/parent so each chunk is reported as a provisional report
/// attributed to its own call.
pub type StreamSink = Arc<dyn Fn(String) + Send + Sync>;

/// Per-stream byte budget: retained for the outcome and streamed as
/// progress (see the module docs).
pub const DEFAULT_OUTPUT_BUDGET: usize = 32 * 1024;
const READ_CHUNK: usize = 8 * 1024;

pub fn shell_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "command": {
                "type": "string",
                "description": "Shell command to run in the workspace root."
            }
        },
        "required": ["command"],
        "additionalProperties": false
    })
}

/// Validate and run a `shell` call dispatched through `NativeTools`.
pub async fn run(
    root: &Path,
    call: &Call,
    cancel: &CancelToken,
    sink: Option<StreamSink>,
) -> Outcome {
    let args = match super::files::validate_args(&shell_schema(), &call.args) {
        Ok(args) => args,
        Err(message) => return failed(&call.id, message),
    };
    let command = match super::files::string_arg(&args, "command") {
        Ok(command) if !command.is_empty() => command.to_string(),
        Ok(_) => {
            return failed(
                &call.id,
                "invalid arguments: `command` must not be empty".to_string(),
            );
        }
        Err(message) => return failed(&call.id, message),
    };
    // A token cancelled before dispatch must not spawn any side effect.
    if cancel.is_cancelled() {
        return cancelled(&call.id);
    }
    match spawn(root, &command, DEFAULT_OUTPUT_BUDGET, sink) {
        Ok(process) => execute(process, &call.id, cancel).await,
        Err(message) => failed(&call.id, message),
    }
}

/// Shared gate between the drain tasks and the progress sink: once
/// closed, readers stop delivering chunks, and each reader caps the
/// bytes it delivers at the stream budget.
struct StreamGate {
    live: AtomicBool,
    sink: Option<StreamSink>,
    cap: usize,
}

impl StreamGate {
    fn new(sink: Option<StreamSink>, cap: usize) -> StreamGate {
        StreamGate {
            live: AtomicBool::new(true),
            sink,
            cap,
        }
    }

    fn close(&self) {
        self.live.store(false, Ordering::SeqCst);
    }

    fn send(&self, sent: &mut usize, text: String) {
        if !self.live.load(Ordering::SeqCst) || *sent >= self.cap {
            return;
        }
        let Some(sink) = &self.sink else {
            return;
        };
        let allowed = (self.cap - *sent).min(text.len());
        let end = floor_char_boundary(&text, allowed);
        if end > 0 {
            *sent += end;
            sink(text[..end].to_string());
        }
    }
}

fn floor_char_boundary(text: &str, mut end: usize) -> usize {
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// A spawned shell process: the owned child plus its two drain tasks.
pub(crate) struct ShellProcess {
    child: OwnedChild,
    stdout: JoinHandle<HeadTailBuffer>,
    stderr: JoinHandle<HeadTailBuffer>,
    gate: Arc<StreamGate>,
}

impl ShellProcess {
    /// Signalled once the child leader has been reaped, on every path
    /// (normal exit, cancellation, or drop of the dispatch future).
    #[cfg(test)]
    pub(crate) fn reaped(&self) -> Arc<Notify> {
        Arc::clone(&self.child.reaped)
    }
}

impl Drop for ShellProcess {
    fn drop(&mut self) {
        self.gate.close();
        self.stdout.abort();
        self.stderr.abort();
    }
}

pub(crate) fn spawn(
    root: &Path,
    command: &str,
    budget: usize,
    sink: Option<StreamSink>,
) -> Result<ShellProcess, String> {
    let mut cmd = shell_command(command);
    cmd.current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    #[cfg(unix)]
    cmd.process_group(0);
    let mut child = cmd
        .spawn()
        .map_err(|err| format!("failed to run shell command `{command}`: {err}"))?;
    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");
    let gate = Arc::new(StreamGate::new(sink, budget));
    Ok(ShellProcess {
        stdout: spawn_reader(stdout, Arc::clone(&gate), budget),
        stderr: spawn_reader(stderr, Arc::clone(&gate), budget),
        gate,
        child: OwnedChild::new(child),
    })
}

#[cfg(unix)]
fn shell_command(command: &str) -> Command {
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(command);
    cmd
}

#[cfg(not(unix))]
fn shell_command(command: &str) -> Command {
    let mut cmd = Command::new("cmd.exe");
    cmd.arg("/C").arg(command);
    cmd
}

/// Run a spawned process to completion (or cancellation) and build the
/// outcome. Dropping the returned future kills and reaps the process
/// group via [`OwnedChild`]'s `Drop` and stops the drain tasks.
pub(crate) async fn execute(
    mut process: ShellProcess,
    call_id: &str,
    cancel: &CancelToken,
) -> Outcome {
    let status = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            process.child.kill_group();
            if reap(&mut process.child).await.is_ok() {
                // Already waited on: disarm so the drop below does not
                // kill or reap a second time.
                process.child.disarm();
            }
            stop_readers(&mut process).await;
            return cancelled(call_id);
        }
        waited = reap(&mut process.child) => match waited {
            Ok(status) => status,
            Err(err) => {
                // Leave the child armed: dropping `process` at return
                // kills the group, reaps in the background, and stops
                // the drain tasks.
                return failed(call_id, format!("failed to wait for shell process: {err}"));
            }
        },
    };
    // The leader exited; kill any remaining group members so pipes held
    // by grandchildren reach EOF instead of hanging the drain tasks.
    process.child.kill_group();
    process.child.disarm();
    // Pin the combined join future once. If cancellation wins the
    // select after a reader already completed, the same future is
    // awaited to completion (its internal state never re-polls a
    // completed handle); the readers are aborted via their abort
    // handles rather than by re-polling the JoinHandles directly.
    let gate = Arc::clone(&process.gate);
    let stdout_abort = process.stdout.abort_handle();
    let stderr_abort = process.stderr.abort_handle();
    let mut joined = Box::pin(async { tokio::join!(&mut process.stdout, &mut process.stderr) });
    let (stdout, stderr) = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            gate.close();
            stdout_abort.abort();
            stderr_abort.abort();
            let _ = (&mut joined).await;
            return cancelled(call_id);
        }
        result = &mut joined => result,
    };
    let (stdout, stderr) = match (stdout, stderr) {
        (Ok(stdout), Ok(stderr)) => (stdout, stderr),
        _ => return failed(call_id, "shell output task failed".to_string()),
    };
    render(call_id, &status, stdout, stderr)
}

/// Close the gate, abort the drain tasks, and await their termination,
/// so no chunk can be delivered after the call has ended.
async fn stop_readers(process: &mut ShellProcess) {
    process.gate.close();
    process.stdout.abort();
    process.stderr.abort();
    let _ = (&mut process.stdout).await;
    let _ = (&mut process.stderr).await;
}

async fn reap(child: &mut OwnedChild) -> std::io::Result<std::process::ExitStatus> {
    match child.child.as_mut() {
        Some(inner) => inner.wait().await,
        None => Err(std::io::Error::other("shell process already reaped")),
    }
}

/// Owns the child so that dropping it (future drop included) kills the
/// process group synchronously and reaps the leader from a spawned task.
struct OwnedChild {
    child: Option<Child>,
    #[cfg(unix)]
    pgid: Option<i32>,
    reaped: Arc<Notify>,
    armed: bool,
}

impl OwnedChild {
    fn new(child: Child) -> OwnedChild {
        #[cfg(unix)]
        let pgid = child.id().map(|id| id as i32);
        #[cfg(not(unix))]
        let _ = &child;
        OwnedChild {
            child: Some(child),
            #[cfg(unix)]
            pgid,
            reaped: Arc::new(Notify::new()),
            armed: true,
        }
    }

    fn kill_group(&mut self) {
        #[cfg(unix)]
        if let Some(pgid) = self.pgid {
            // SAFETY: pgid is our spawned leader's pid (a group of its
            // own via process_group(0)); signalling a numeric pid is
            // safe, and ESRCH (group already gone) is ignored.
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
        #[cfg(not(unix))]
        if let Some(child) = self.child.as_mut() {
            let _ = child.start_kill();
        }
    }

    /// The leader has been waited on: drop the handle and signal reapers.
    fn disarm(&mut self) {
        self.armed = false;
        self.child = None;
        self.reaped.notify_one();
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        self.armed = false;
        self.kill_group();
        let Some(mut child) = self.child.take() else {
            self.reaped.notify_one();
            return;
        };
        match tokio::runtime::Handle::try_current() {
            Ok(handle) => {
                let reaped = Arc::clone(&self.reaped);
                handle.spawn(async move {
                    let _ = child.wait().await;
                    reaped.notify_one();
                });
            }
            Err(_) => {
                let _ = child.start_kill();
                self.reaped.notify_one();
            }
        }
    }
}

fn spawn_reader<R>(reader: R, gate: Arc<StreamGate>, budget: usize) -> JoinHandle<HeadTailBuffer>
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut reader = reader;
        let mut retained = HeadTailBuffer::new(budget);
        let mut decoder = Utf8Decoder::default();
        let mut sent = 0usize;
        let mut chunk = [0u8; READ_CHUNK];
        loop {
            match reader.read(&mut chunk).await {
                Ok(0) => break,
                Ok(n) => {
                    let bytes = &chunk[..n];
                    retained.push(bytes);
                    let text = decoder.push(bytes);
                    if !text.is_empty() {
                        gate.send(&mut sent, text);
                    }
                }
                Err(_) => break,
            }
        }
        let rest = decoder.flush();
        if !rest.is_empty() {
            gate.send(&mut sent, rest);
        }
        retained
    })
}

fn render(
    call_id: &str,
    status: &std::process::ExitStatus,
    stdout: HeadTailBuffer,
    stderr: HeadTailBuffer,
) -> Outcome {
    let status_text = exit_status_text(status);
    let mut content = stdout.render();
    let stderr_text = stderr.render();
    if !stderr_text.is_empty() {
        if !content.is_empty() && !content.ends_with('\n') {
            content.push('\n');
        }
        content.push_str("[stderr]\n");
        content.push_str(&stderr_text);
        if !stderr_text.ends_with('\n') {
            content.push('\n');
        }
    }
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(&format!("exit status: {status_text}"));
    Outcome {
        children: Vec::new(),
        id: call_id.to_string(),
        status: if status.code() == Some(0) {
            Status::Succeeded
        } else {
            Status::Failed
        },
        content,
    }
}

fn exit_status_text(status: &std::process::ExitStatus) -> String {
    if let Some(code) = status.code() {
        return code.to_string();
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return format!("signal {signal}");
        }
    }
    "unknown".to_string()
}

fn failed(id: &str, content: String) -> Outcome {
    Outcome {
        children: Vec::new(),
        id: id.to_string(),
        status: Status::Failed,
        content,
    }
}

fn cancelled(id: &str) -> Outcome {
    Outcome {
        children: Vec::new(),
        id: id.to_string(),
        status: Status::Cancelled,
        content: "cancelled".to_string(),
    }
}

/// Bounded retention of one stream: the first and last bytes under a
/// total budget, with the dropped count reported when truncated.
struct HeadTailBuffer {
    budget: usize,
    head_cap: usize,
    tail_cap: usize,
    head: Vec<u8>,
    tail: VecDeque<u8>,
    total: usize,
}

impl HeadTailBuffer {
    fn new(budget: usize) -> HeadTailBuffer {
        let head_cap = budget / 2;
        HeadTailBuffer {
            budget,
            head_cap,
            tail_cap: budget - head_cap,
            head: Vec::new(),
            tail: VecDeque::new(),
            total: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.total += bytes.len();
        if self.head.len() < self.head_cap {
            let take = (self.head_cap - self.head.len()).min(bytes.len());
            self.head.extend_from_slice(&bytes[..take]);
        }
        self.tail.extend(bytes.iter().copied());
        while self.tail.len() > self.tail_cap {
            self.tail.pop_front();
        }
    }

    fn render(&self) -> String {
        if self.total <= self.budget {
            if self.head.len() >= self.total {
                return String::from_utf8_lossy(&self.head[..self.total]).into_owned();
            }
            // total exceeds the head but fits the budget: the tail
            // overlaps the head; append only the non-overlapping part.
            let tail_start = self.total - self.tail.len();
            let skip = self.head.len().saturating_sub(tail_start);
            let mut bytes = self.head.clone();
            bytes.extend(self.tail.iter().skip(skip));
            bytes.truncate(self.total);
            return String::from_utf8_lossy(&bytes).into_owned();
        }
        let head = String::from_utf8_lossy(&self.head);
        let tail_bytes: Vec<u8> = self.tail.iter().copied().collect();
        let tail = String::from_utf8_lossy(&tail_bytes);
        format!("{head}[truncated {} bytes]{tail}", self.total - self.budget)
    }
}

/// Incremental UTF-8 decoding: bytes of an incomplete trailing sequence
/// are held until the next chunk; invalid bytes become U+FFFD.
#[derive(Default)]
struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    fn push(&mut self, bytes: &[u8]) -> String {
        let mut data = std::mem::take(&mut self.pending);
        data.extend_from_slice(bytes);
        let mut out = String::new();
        let mut rest = &data[..];
        loop {
            match std::str::from_utf8(rest) {
                Ok(valid) => {
                    out.push_str(valid);
                    break;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    out.push_str(unsafe {
                        // Prefix up to valid_up_to is valid UTF-8 by
                        // the FromUtf8Error contract.
                        std::str::from_utf8_unchecked(&rest[..valid_up_to])
                    });
                    match err.error_len() {
                        Some(len) => {
                            out.push('\u{fffd}');
                            rest = &rest[valid_up_to + len..];
                        }
                        None => {
                            self.pending = rest[valid_up_to..].to_vec();
                            break;
                        }
                    }
                }
            }
        }
        out
    }

    fn flush(&mut self) -> String {
        let pending = std::mem::take(&mut self.pending);
        String::from_utf8_lossy(&pending).into_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contracts::{ToolContext, Tools};
    use crate::tools::NativeTools;
    use std::time::Duration;

    const DEADLOCK: Duration = Duration::from_secs(10);

    fn collect_sink() -> (StreamSink, Arc<std::sync::Mutex<Vec<String>>>) {
        let chunks = Arc::new(std::sync::Mutex::new(Vec::new()));
        let held = Arc::clone(&chunks);
        (
            Arc::new(move |chunk| held.lock().unwrap().push(chunk)),
            chunks,
        )
    }

    fn signalling_sink() -> (StreamSink, Arc<std::sync::Mutex<Vec<String>>>, Arc<Notify>) {
        let chunks = Arc::new(std::sync::Mutex::new(Vec::new()));
        let signalled = Arc::new(Notify::new());
        let held_chunks = Arc::clone(&chunks);
        let held_signal = Arc::clone(&signalled);
        (
            Arc::new(move |chunk: String| {
                held_chunks.lock().unwrap().push(chunk);
                held_signal.notify_one();
            }),
            chunks,
            signalled,
        )
    }

    async fn run_command(root: &Path, command: &str) -> Outcome {
        let (sink, _chunks) = collect_sink();
        let process = spawn(root, command, DEFAULT_OUTPUT_BUDGET, Some(sink)).unwrap();
        execute(process, "s1", &CancelToken::new()).await
    }

    async fn await_pid(chunks: &Arc<std::sync::Mutex<Vec<String>>>, notify: &Arc<Notify>) -> i32 {
        tokio::time::timeout(DEADLOCK, async {
            loop {
                let found = {
                    let held = chunks.lock().unwrap();
                    held.iter()
                        .find_map(|chunk| chunk.trim().parse::<i32>().ok())
                };
                if let Some(pid) = found {
                    return pid;
                }
                notify.notified().await;
            }
        })
        .await
        .expect("deadlock waiting for helper pid")
    }

    #[cfg(unix)]
    fn pid_gone(pid: i32) -> bool {
        // SAFETY: signalling pid 0 only probes existence.
        (unsafe { libc::kill(pid, 0) }) == -1
    }

    /// True when `/proc/<pid>/stat` reports state `Z`. Only probed on
    /// Linux; elsewhere always false.
    #[cfg(unix)]
    fn pid_is_zombie(pid: i32) -> bool {
        #[cfg(target_os = "linux")]
        {
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
                return false;
            };
            // Format: `pid (comm) state ...`; comm may contain spaces
            // and parentheses, so the state is the first field after
            // the parenthesised comm.
            let Some(close) = stat.rfind(')') else {
                return false;
            };
            stat.get(close + 2..)
                .is_some_and(|rest| rest.starts_with('Z'))
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = pid;
            false
        }
    }

    #[cfg(unix)]
    async fn wait_pid_dead(pid: i32, allow_zombie: bool) {
        tokio::time::timeout(DEADLOCK, async {
            loop {
                if pid_gone(pid) || (allow_zombie && pid_is_zombie(pid)) {
                    break;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("deadlock waiting for pid to die");
    }

    /// The process-group leader is our direct child: once reaped it
    /// must disappear entirely, zombie or not.
    #[cfg(unix)]
    async fn assert_pid_dead(pid: i32) {
        wait_pid_dead(pid, false).await;
        assert!(pid_gone(pid), "leader pid {pid} must disappear entirely");
    }

    /// A grandchild is orphaned when its parent (the group leader)
    /// dies. In a container without an init process nothing reaps
    /// the orphan, so `kill(pid, 0)` keeps succeeding for the zombie
    /// even though the process has terminated. Zombie state on Linux
    /// therefore counts as dead for the grandchild only — it proves
    /// the process exited; only its adoptive parent's reap is
    /// outstanding, which this test cannot force.
    #[cfg(unix)]
    async fn assert_grandchild_dead(pid: i32) {
        wait_pid_dead(pid, true).await;
        assert!(
            pid_gone(pid) || pid_is_zombie(pid),
            "grandchild pid {pid} is still running"
        );
    }

    #[test]
    fn head_tail_keeps_head_and_tail_under_budget() {
        let mut buffer = HeadTailBuffer::new(10);
        buffer.push(b"0123456789");
        buffer.push(b"ABCDEF");
        let rendered = buffer.render();
        assert!(rendered.starts_with("01234"), "{rendered}");
        assert!(rendered.ends_with("BCDEF"), "{rendered}");
        assert!(rendered.contains("[truncated 6 bytes]"), "{rendered}");

        let mut exact = HeadTailBuffer::new(10);
        exact.push(b"01234");
        exact.push(b"56789");
        assert_eq!(exact.render(), "0123456789");
    }

    #[test]
    fn utf8_decoder_holds_split_sequences_and_replaces_invalid() {
        let mut decoder = Utf8Decoder::default();
        let text = "héllo";
        let (first, second) = text.as_bytes().split_at(2);
        assert_eq!(decoder.push(first), "h");
        assert_eq!(decoder.push(second), "éllo");
        assert_eq!(decoder.push(&[0xff, 0xfe]), "\u{fffd}\u{fffd}");
        assert_eq!(decoder.push(&[0xc3]), "");
        assert_eq!(decoder.flush(), "\u{fffd}");
        assert_eq!(decoder.flush(), "");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_reports_stdout_stderr_and_exit_status() {
        let dir = tempfile::tempdir().unwrap();
        let outcome = run_command(dir.path(), "printf 'out\\n'; printf 'err\\n' >&2; exit 3").await;
        assert_eq!(outcome.id, "s1");
        assert_eq!(outcome.status, Status::Failed);
        assert_eq!(outcome.content, "out\n[stderr]\nerr\nexit status: 3");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_success_and_empty_output() {
        let dir = tempfile::tempdir().unwrap();
        let outcome = run_command(dir.path(), "printf 'héllo\\n'").await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(outcome.content, "héllo\nexit status: 0");

        let empty = run_command(dir.path(), "true").await;
        assert_eq!(empty.status, Status::Succeeded);
        assert_eq!(empty.content, "exit status: 0");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_flood_drains_both_streams_but_caps_progress_and_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let (sink, chunks) = collect_sink();
        let process = spawn(
            dir.path(),
            "i=0; while [ $i -lt 10000 ]; do printf '0123456789'; printf 'abcdefghij' >&2; \
             i=$((i+1)); done",
            DEFAULT_OUTPUT_BUDGET,
            Some(sink),
        )
        .unwrap();
        let outcome = tokio::time::timeout(DEADLOCK, execute(process, "s1", &CancelToken::new()))
            .await
            .expect("deadlock draining both streams");
        assert_eq!(outcome.status, Status::Succeeded);
        // Both pipes fully drained (no deadlock at 200 KB), but the
        // streamed progress stops at the per-stream budget: a flood
        // cannot grow the session without bound.
        let streamed: String = chunks.lock().unwrap().concat();
        assert_eq!(streamed.len(), 2 * DEFAULT_OUTPUT_BUDGET);
        assert!(outcome.content.contains("[truncated "), "{outcome:?}");
        assert!(
            outcome.content.len() < 80_000,
            "final outcome must stay bounded, was {}",
            outcome.content.len()
        );
        assert!(outcome.content.starts_with("0123456789"));
        assert!(outcome.content.ends_with("exit status: 0"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn shell_runs_in_the_session_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("note.txt"), "here").unwrap();
        let outcome = run_command(dir.path(), "cat note.txt").await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert_eq!(outcome.content, "here\nexit status: 0");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn command_killed_by_a_signal_fails_and_names_it() {
        let dir = tempfile::tempdir().unwrap();
        let outcome = run_command(dir.path(), "printf partial; kill -9 $$").await;
        assert_eq!(outcome.status, Status::Failed);
        assert_eq!(outcome.content, "partial\nexit status: signal 9");
    }

    /// A job left in the background holds both output pipes. The call must
    /// still finish when the command does, and must not leave the job alive.
    #[cfg(unix)]
    #[tokio::test]
    async fn background_job_neither_hangs_the_call_nor_outlives_it() {
        let dir = tempfile::tempdir().unwrap();
        let (sink, chunks, signalled) = signalling_sink();
        let process = spawn(
            dir.path(),
            "sleep 30 & echo $!",
            DEFAULT_OUTPUT_BUDGET,
            Some(sink),
        )
        .unwrap();
        let outcome = tokio::time::timeout(DEADLOCK, execute(process, "s1", &CancelToken::new()))
            .await
            .expect("call must not wait for the background job");
        assert_eq!(outcome.status, Status::Succeeded, "{}", outcome.content);
        assert_grandchild_dead(await_pid(&chunks, &signalled).await).await;
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn truncation_inside_multibyte_output_stays_valid_text() {
        let dir = tempfile::tempdir().unwrap();
        // Three-byte characters never line up with the 16-byte halves.
        let (sink, chunks) = collect_sink();
        let process = spawn(
            dir.path(),
            "i=0; while [ $i -lt 40 ]; do printf '\u{65e5}'; i=$((i+1)); done",
            32,
            Some(sink),
        )
        .unwrap();
        let outcome = execute(process, "s1", &CancelToken::new()).await;
        assert_eq!(outcome.status, Status::Succeeded);
        assert!(
            outcome.content.contains("[truncated 88 bytes]"),
            "{}",
            outcome.content
        );
        assert!(
            outcome
                .content
                .starts_with("\u{65e5}\u{65e5}\u{65e5}\u{65e5}\u{65e5}")
        );
        let streamed = chunks.lock().unwrap().concat();
        assert!(streamed.chars().all(|c| c == '\u{65e5}'), "{streamed:?}");
        assert!(streamed.len() <= 32);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancellation_kills_group_reaps_and_delivers_no_stale_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let (sink, chunks, signalled) = signalling_sink();
        let process = spawn(
            dir.path(),
            "sleep 30 & echo $!; wait",
            DEFAULT_OUTPUT_BUDGET,
            Some(sink),
        )
        .unwrap();
        let reaped = process.reaped();
        let pid = await_pid(&chunks, &signalled).await;

        let cancel = CancelToken::new();
        cancel.cancel();
        let outcome = execute(process, "s1", &cancel).await;
        assert_eq!(outcome.status, Status::Cancelled);
        assert_eq!(outcome.content, "cancelled");
        tokio::time::timeout(DEADLOCK, reaped.notified())
            .await
            .expect("deadlock waiting for reap");
        assert_grandchild_dead(pid).await;
        // The drain tasks were aborted and awaited before execute
        // returned, so the collected chunks are frozen.
        let frozen = chunks.lock().unwrap().len();
        tokio::task::yield_now().await;
        assert_eq!(chunks.lock().unwrap().len(), frozen);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn dropping_the_future_kills_reaps_and_delivers_no_stale_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let (sink, chunks, signalled) = signalling_sink();
        let process = spawn(
            dir.path(),
            "echo $$; exec sleep 30",
            DEFAULT_OUTPUT_BUDGET,
            Some(sink),
        )
        .unwrap();
        let reaped = process.reaped();
        let pid = await_pid(&chunks, &signalled).await;

        let cancel = CancelToken::new();
        let future = Box::pin(execute(process, "s1", &cancel));
        drop(future);
        tokio::time::timeout(DEADLOCK, reaped.notified())
            .await
            .expect("deadlock waiting for reap after drop");
        assert_pid_dead(pid).await;
        // Drop closed the gate and aborted the drains; no further
        // chunk may arrive.
        let frozen = chunks.lock().unwrap().len();
        tokio::task::yield_now().await;
        assert_eq!(chunks.lock().unwrap().len(), frozen);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn native_tools_dispatch_shell_with_report_sink() {
        let dir = tempfile::tempdir().unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        let reports = Arc::new(std::sync::Mutex::new(
            Vec::<crate::contracts::CallReport>::new(),
        ));
        tools.set_report_sink(Some({
            let reports = Arc::clone(&reports);
            Arc::new(move |report| reports.lock().unwrap().push(report))
        }));
        let ctx = ToolContext {
            scope: crate::contracts::ToolScope::OutsideCodeMode,
            call_id: "s1".to_string(),
            generation: 0,
            cancel: CancelToken::new(),
            parent: Some("p1".to_string()),
        };
        let outcome = tools
            .run_ctx(
                Call {
                    id: "s1".to_string(),
                    name: "shell".to_string(),
                    args: r#"{"command":"printf streamed"}"#.to_string(),
                },
                ctx,
            )
            .await;
        assert_eq!(outcome.status, Status::Succeeded);
        let reports = reports.lock().unwrap();
        let streamed: Vec<String> = reports
            .iter()
            .filter_map(|report| match report {
                crate::contracts::CallReport::Provisional {
                    id,
                    name,
                    parent,
                    preview,
                } => {
                    assert_eq!(
                        (id.as_str(), name.as_str(), parent.as_deref()),
                        ("s1", "shell", Some("p1"))
                    );
                    Some(preview.clone())
                }
                _ => None,
            })
            .collect();
        assert_eq!(streamed.concat(), "streamed");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn invalid_shell_arguments_fail_without_running() {
        let dir = tempfile::tempdir().unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        for (id, args) in [
            ("empty", r#"{"command":""}"#),
            ("missing", "{}"),
            ("extra", r#"{"command":"true","extra":true}"#),
        ] {
            let outcome = tools
                .run(Call {
                    id: id.to_string(),
                    name: "shell".to_string(),
                    args: args.to_string(),
                })
                .await;
            assert_eq!(outcome.status, Status::Failed, "{id}");
        }
    }
}
