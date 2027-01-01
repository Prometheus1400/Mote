//! Native `shell` tool: run one command under the platform shell in the
//! session directory, stream its stdout/stderr as text chunks, and return
//! a bounded head/tail rendering plus the exit status.
//!
//! The bounded-retention and incremental-decoding semantics follow the
//! Codex utilities evaluated in `experiments/04-rust-reuse`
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
//! a spawned task (signalled through `ShellProcess::reaped`). Once a
//! call ends, its gate is closed, so no detached drain task can deliver
//! stale chunks into a later call.
//!
//! On Unix, cancellation, a `timeout_seconds` expiry and a drop also kill
//! the command's descendants: processes found through parent links,
//! including ones that moved to their own process group or session. A
//! process that fully detached (double fork, re-parented to pid 1) cannot
//! be found and may keep running.

use anyhow::Context as _;
use std::collections::VecDeque;
use std::path::Path;
use std::process::{ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::contracts::{Call, CancelToken, Outcome, Status};

/// Sink for streamed output chunks. `NativeTools` builds one per
/// dispatch from the call's reporter, capturing the call's
/// id/name/parent so each chunk is reported as a provisional report
/// attributed to its own call.
pub type StreamSink = Arc<dyn Fn(String) + Send + Sync>;

/// Per-stream byte budget: retained for the outcome and streamed as
/// progress (see the module docs).
pub const DEFAULT_OUTPUT_BUDGET: usize = 32 * 1024;
const READ_CHUNK: usize = 8 * 1024;
/// How long a timed-out command's output readers may take to finish
/// once its processes are killed.
const READER_GRACE: Duration = Duration::from_secs(1);
/// Bound on the rounds that search for newly forked descendants.
#[cfg(unix)]
const MAX_TREE_ROUNDS: usize = 16;
/// Added to the output of a stopped command when that search gave up.
const MAY_BE_RUNNING: &str = "some processes the command started may still be running\n";

pub fn shell_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "command": {
                "type": "string",
                "description": "Shell command to run in the workspace root."
            },
            "timeout_seconds": {
                "type": "integer",
                "minimum": 1,
                "description": "Stop the command after this many whole seconds and report it failed, with the output so far. There is no time limit by default: omit this to let the command run until it exits or the turn is cancelled."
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
        Err(error) => return failed(&call.id, format!("{error:#}")),
    };
    let command = match super::files::string_arg(&args, "command") {
        Ok(command) if !command.is_empty() => command.to_string(),
        Ok(_) => {
            return failed(
                &call.id,
                "invalid arguments: `command` must not be empty".to_string(),
            );
        }
        Err(error) => return failed(&call.id, format!("{error:#}")),
    };
    let timeout = args
        .get("timeout_seconds")
        .and_then(Value::as_u64)
        .map(Duration::from_secs);
    // A token cancelled before dispatch must not spawn any side effect.
    if cancel.is_cancelled() {
        return cancelled(&call.id);
    }
    match spawn(root, &command, DEFAULT_OUTPUT_BUDGET, sink) {
        Ok(process) => execute(process, &call.id, cancel, timeout).await,
        Err(error) => failed(&call.id, format!("{error:#}")),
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

pub(crate) fn floor_char_boundary(text: &str, mut end: usize) -> usize {
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    end
}

/// A spawned shell process: the owned child plus its two drain tasks.
pub(crate) struct ShellProcess {
    child: OwnedChild,
    stdout: JoinHandle<()>,
    stderr: JoinHandle<()>,
    /// Retained output, shared with the drain tasks so that it can still
    /// be read after they are aborted.
    stdout_text: Arc<Mutex<HeadTailBuffer>>,
    stderr_text: Arc<Mutex<HeadTailBuffer>>,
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

/// Run a command the user typed (shell mode). It is not a tool call: there
/// are no arguments to check and there is no time limit. `sink` gets all the
/// output as it arrives, so the receiver bounds what it keeps. The returned
/// text has the same bounds and last line as a tool call, and cancelling
/// keeps what the command had printed.
pub async fn run_user(
    root: &Path,
    command: &str,
    cancel: &CancelToken,
    sink: Option<StreamSink>,
) -> (Status, String) {
    let stopped = "cancelled by the user";
    if cancel.is_cancelled() {
        return (Status::Cancelled, stopped.to_string());
    }
    let process = match spawn_streaming(root, command, DEFAULT_OUTPUT_BUDGET, usize::MAX, sink) {
        Ok(process) => process,
        Err(error) => return (Status::Failed, format!("{error:#}")),
    };
    match follow(process, cancel, None).await {
        // The user stopped it and watched it run: how far it got is theirs to
        // judge from the output.
        End::Cancelled(_, output) => (Status::Cancelled, format!("{output}{stopped}")),
        end => {
            let outcome = outcome("user-shell", end);
            (outcome.status, outcome.content)
        }
    }
}

pub(crate) fn spawn(
    root: &Path,
    command: &str,
    budget: usize,
    sink: Option<StreamSink>,
) -> anyhow::Result<ShellProcess> {
    spawn_streaming(root, command, budget, budget, sink)
}

/// [`spawn`] with a separate limit on the bytes of each stream that reach
/// the sink.
fn spawn_streaming(
    root: &Path,
    command: &str,
    budget: usize,
    stream_cap: usize,
    sink: Option<StreamSink>,
) -> anyhow::Result<ShellProcess> {
    let mut cmd = shell_command(command);
    cmd.current_dir(root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    // A session of its own: the command has no controlling terminal, so it
    // cannot draw over Mote or stop to wait for a password that nobody can
    // type. Its process group is its own as well.
    #[cfg(unix)]
    // SAFETY: `setsid` is async-signal-safe and touches no memory of ours.
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to run shell command `{command}`"))?;
    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");
    let gate = Arc::new(StreamGate::new(sink, stream_cap));
    let stdout_text = Arc::new(Mutex::new(HeadTailBuffer::new(budget)));
    let stderr_text = Arc::new(Mutex::new(HeadTailBuffer::new(budget)));
    Ok(ShellProcess {
        stdout: spawn_reader(stdout, Arc::clone(&gate), Arc::clone(&stdout_text)),
        stderr: spawn_reader(stderr, Arc::clone(&gate), Arc::clone(&stderr_text)),
        stdout_text,
        stderr_text,
        gate,
        child: OwnedChild::new(child),
    })
}

#[cfg(unix)]
pub(crate) fn shell_command(command: &str) -> Command {
    let mut cmd = Command::new("sh");
    cmd.arg("-c").arg(command);
    cmd
}

#[cfg(not(unix))]
pub(crate) fn shell_command(command: &str) -> Command {
    let mut cmd = Command::new("cmd.exe");
    cmd.arg("/C").arg(command);
    cmd
}

/// How [`follow`] left a process. Each carries the output so far.
enum End {
    Exited(ExitStatus, String),
    TimedOut(Duration, String),
    /// The status is there when the command had ended by itself.
    Cancelled(Option<ExitStatus>, String),
    Failed(String),
}

/// Run a spawned process to completion, cancellation or timeout and build
/// the outcome of a tool call.
pub(crate) async fn execute(
    process: ShellProcess,
    call_id: &str,
    cancel: &CancelToken,
    timeout: Option<Duration>,
) -> Outcome {
    outcome(call_id, follow(process, cancel, timeout).await)
}

fn outcome(call_id: &str, end: End) -> Outcome {
    match end {
        End::Exited(status, output) => render(call_id, &status, output),
        End::TimedOut(limit, output) => timed_out(call_id, limit, output),
        End::Cancelled(Some(status), mut output) => {
            output.push_str("cancelled: the output may be incomplete\n");
            render(call_id, &status, output)
        }
        End::Cancelled(None, output) => stopped_while_running(call_id, output),
        End::Failed(message) => failed(call_id, message),
    }
}

/// Run a spawned process to its end. Dropping the returned future kills and
/// reaps the process group via [`OwnedChild`]'s `Drop` and stops the drain
/// tasks.
///
/// A timeout stops the command exactly as a cancel does. It bounds the whole
/// call: after the leader exits, a background job that still holds a pipe is
/// cut off at the same deadline.
async fn follow(mut process: ShellProcess, cancel: &CancelToken, timeout: Option<Duration>) -> End {
    // A limit too large to add to the clock means no deadline.
    let deadline = timeout.and_then(|limit| tokio::time::Instant::now().checked_add(limit));
    let status = tokio::select! {
        biased;
        _ = cancel.cancelled() => match process.child.try_reap() {
            // It had ended before it could be stopped.
            Some(status) => status,
            None => {
                let all_found = process.child.kill_group();
                if reap(&mut process.child).await.is_ok() {
                    // Already waited on: disarm so the drop below does not
                    // kill or reap a second time.
                    process.child.disarm();
                }
                stop_readers(&mut process).await;
                let mut output = output_so_far(&process.stdout_text, &process.stderr_text);
                if !all_found {
                    output.push_str(MAY_BE_RUNNING);
                }
                return End::Cancelled(None, output);
            }
        },
        _ = tokio::time::sleep_until(deadline.unwrap_or_else(tokio::time::Instant::now)),
            if deadline.is_some() =>
        {
            let all_found = process.child.kill_group();
            if reap(&mut process.child).await.is_ok() {
                process.child.disarm();
            }
            let mut output = finish_readers(&mut process).await;
            if !all_found {
                output.push_str(MAY_BE_RUNNING);
            }
            return End::TimedOut(timeout.unwrap_or_default(), output);
        }
        waited = reap(&mut process.child) => match waited {
            Ok(status) => status,
            Err(err) => {
                // Leave the child armed: dropping `process` at return
                // kills the group, reaps in the background, and stops
                // the drain tasks.
                return End::Failed(format!("failed to wait for shell process: {err}"));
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
    let texts = (
        Arc::clone(&process.stdout_text),
        Arc::clone(&process.stderr_text),
    );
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
            return End::Cancelled(Some(status), output_so_far(&texts.0, &texts.1));
        }
        _ = tokio::time::sleep_until(deadline.unwrap_or_else(tokio::time::Instant::now)),
            if deadline.is_some() =>
        {
            gate.close();
            stdout_abort.abort();
            stderr_abort.abort();
            let _ = (&mut joined).await;
            return End::TimedOut(timeout.unwrap_or_default(), output_so_far(&texts.0, &texts.1));
        }
        result = &mut joined => result,
    };
    if stdout.is_err() || stderr.is_err() {
        return End::Failed("shell output task failed".to_string());
    }
    End::Exited(status, output_so_far(&texts.0, &texts.1))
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

/// After a timeout kill the drain tasks end once every pipe holder is
/// dead. Wait a bounded time for them; if something still holds a pipe,
/// abort them and keep what they retained.
async fn finish_readers(process: &mut ShellProcess) -> String {
    let gate = Arc::clone(&process.gate);
    let texts = (
        Arc::clone(&process.stdout_text),
        Arc::clone(&process.stderr_text),
    );
    let stdout_abort = process.stdout.abort_handle();
    let stderr_abort = process.stderr.abort_handle();
    let mut joined = Box::pin(async { tokio::join!(&mut process.stdout, &mut process.stderr) });
    if tokio::time::timeout(READER_GRACE, &mut joined)
        .await
        .is_err()
    {
        gate.close();
        stdout_abort.abort();
        stderr_abort.abort();
        let _ = (&mut joined).await;
    }
    output_so_far(&texts.0, &texts.1)
}

/// What the drains have retained so far, as text. Readable after the
/// drains are aborted, so a detached process holding a pipe cannot take
/// the output with it.
fn output_so_far(stdout: &Mutex<HeadTailBuffer>, stderr: &Mutex<HeadTailBuffer>) -> String {
    let stdout = stdout.lock().unwrap();
    let stderr = stderr.lock().unwrap();
    render_output(&stdout, &stderr)
}

async fn reap(child: &mut OwnedChild) -> std::io::Result<std::process::ExitStatus> {
    match child.child.as_mut() {
        Some(inner) => inner.wait().await.inspect(|_| child.exited = true),
        None => Err(std::io::Error::other("shell process already reaped")),
    }
}

/// Owns the child so that dropping it (future drop included) kills the
/// process group synchronously and reaps the leader from a spawned task.
pub(crate) struct OwnedChild {
    child: Option<Child>,
    #[cfg(unix)]
    pgid: Option<i32>,
    /// The leader has been waited on, so its pid may be reused and it
    /// no longer anchors the descendant search.
    exited: bool,
    /// See [`kill_tree`].
    #[cfg(unix)]
    search_rounds: usize,
    reaped: Arc<Notify>,
    armed: bool,
}

impl OwnedChild {
    pub(crate) fn new(child: Child) -> OwnedChild {
        #[cfg(unix)]
        let pgid = child.id().map(|id| id as i32);
        #[cfg(not(unix))]
        let _ = &child;
        OwnedChild {
            child: Some(child),
            #[cfg(unix)]
            pgid,
            exited: false,
            #[cfg(unix)]
            search_rounds: MAX_TREE_ROUNDS,
            reaped: Arc::new(Notify::new()),
            armed: true,
        }
    }

    /// Wait for the leader, once.
    pub(crate) async fn wait(&mut self) -> std::io::Result<std::process::ExitStatus> {
        reap(self).await
    }

    /// The leader's status if it has already ended, without waiting.
    fn try_reap(&mut self) -> Option<ExitStatus> {
        let status = self.child.as_mut()?.try_wait().ok()??;
        self.exited = true;
        Some(status)
    }

    /// Ask the process group to exit. Returns the leader's descendants as
    /// they are now, to be killed if they outlive it: once it is gone,
    /// those that left the group can no longer be found.
    pub(crate) fn terminate(&self) -> Descendants {
        #[cfg(unix)]
        if let Some(pgid) = self.pgid
            && !self.exited
        {
            let tree = Descendants(descendants(pgid));
            // SAFETY: numeric group id of an unreaped leader; ESRCH is ignored.
            unsafe {
                libc::kill(-pgid, libc::SIGTERM);
            }
            return tree;
        }
        Descendants::default()
    }

    /// Kill the process group and, while the leader is unreaped, the rest
    /// of its process tree. False when the search for that tree gave up, so
    /// processes that left the group may still be running.
    pub(crate) fn kill_group(&mut self) -> bool {
        #[cfg(unix)]
        if let Some(pgid) = self.pgid {
            if self.exited {
                // SAFETY: the group id is a numeric pid; ESRCH (group
                // already gone) is ignored.
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            } else {
                return kill_tree(pgid, self.search_rounds);
            }
        }
        #[cfg(not(unix))]
        if let Some(child) = self.child.as_mut() {
            let _ = child.start_kill();
        }
        true
    }

    /// The leader has been waited on: drop the handle and signal reapers.
    pub(crate) fn disarm(&mut self) {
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

/// Stop and kill a shell command's processes: every descendant of the
/// leader `pgid`, including members that moved to their own process
/// group or session, plus the group itself. Runs while the leader is
/// unreaped, because descendants are found through parent links and
/// orphans are re-parented to pid 1 as soon as their parent dies.
///
/// The group is stopped first, leader included, so none of its members
/// can fork during the search. Each round then stops the processes it
/// found before searching again. A process only forks while running, so
/// once a search finds nothing new, every process that could have a child
/// is stopped and that search saw all of its children.
///
/// There are at most `rounds` of them, so that a tree that forks faster
/// than it is followed cannot hold up the caller, which may be a
/// destructor. False when they ran out: what was found is killed, and
/// there may be more. That is also logged, for the callers that have
/// nowhere to say it.
///
/// Every signal is sent only after the target's start time matches the
/// one seen during the search, so a reused pid is never signalled. A
/// process that fully detaches (double fork, parent pid 1) is not found.
#[cfg(unix)]
fn kill_tree(pgid: i32, rounds: usize) -> bool {
    let me = std::process::id() as i32;
    let Some(root) = proc_info(pgid) else {
        // SAFETY: numeric pid; ESRCH (already gone) is ignored.
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
        // Without a leader there is no tree left to search.
        return true;
    };
    // SAFETY: numeric group id; ESRCH (already gone) is ignored.
    unsafe {
        libc::kill(-pgid, libc::SIGSTOP);
    }
    let mut known = vec![ProcId {
        pid: pgid,
        started: root.started,
    }];
    let mut all_found = false;
    for _ in 0..rounds {
        let mut found = Vec::new();
        for pid in list_pids() {
            if pid <= 1 || pid == me || known.iter().any(|proc| proc.pid == pid) {
                continue;
            }
            let Some(info) = proc_info(pid) else {
                continue;
            };
            if known.iter().any(|proc| proc.pid == info.ppid) {
                found.push(ProcId {
                    pid,
                    started: info.started,
                });
            }
        }
        if found.is_empty() {
            all_found = true;
            break;
        }
        for proc in &found {
            signal_if_same(*proc, libc::SIGSTOP);
        }
        known.extend(found);
    }
    // SAFETY: numeric pid; ESRCH (already gone) is ignored.
    unsafe {
        libc::kill(-pgid, libc::SIGKILL);
    }
    for proc in &known {
        signal_if_same(*proc, libc::SIGKILL);
    }
    if !all_found {
        tracing::warn!(
            name: "process.cleanup_incomplete",
            target: "mote::tools",
            pgid,
        );
    }
    all_found
}

/// Processes started by a leader, for [`OwnedChild::terminate`].
#[derive(Default)]
pub(crate) struct Descendants(#[cfg(unix)] Vec<ProcId>);

impl Descendants {
    pub(crate) fn kill(&self) {
        #[cfg(unix)]
        for proc in &self.0 {
            signal_if_same(*proc, libc::SIGKILL);
        }
    }
}

/// The processes below `root` in one look at the process table.
#[cfg(unix)]
fn descendants(root: i32) -> Vec<ProcId> {
    let all: Vec<(i32, ProcInfo)> = list_pids()
        .into_iter()
        .filter_map(|pid| Some((pid, proc_info(pid)?)))
        .collect();
    let mut found: Vec<ProcId> = Vec::new();
    let mut parents = vec![root];
    while let Some(parent) = parents.pop() {
        for (pid, info) in &all {
            if info.ppid == parent && *pid > 1 && !found.iter().any(|proc| proc.pid == *pid) {
                found.push(ProcId {
                    pid: *pid,
                    started: info.started,
                });
                parents.push(*pid);
            }
        }
    }
    found
}

/// A process identified by pid and start time, so a reused pid does not
/// match.
#[cfg(unix)]
#[derive(Clone, Copy)]
struct ProcId {
    pid: i32,
    started: u64,
}

#[cfg(unix)]
struct ProcInfo {
    ppid: i32,
    started: u64,
}

#[cfg(unix)]
fn signal_if_same(proc: ProcId, signal: libc::c_int) {
    if proc.pid <= 1 || proc.pid == std::process::id() as i32 {
        return;
    }
    if proc_info(proc.pid).is_some_and(|info| info.started == proc.started) {
        // SAFETY: the pid was just confirmed as the same process.
        unsafe {
            libc::kill(proc.pid, signal);
        }
    }
}

/// Pids of all processes now, without `ps`.
#[cfg(target_os = "linux")]
fn list_pids() -> Vec<i32> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok()?.file_name().to_str()?.parse().ok())
        .collect()
}

/// Parent pid and start time from `/proc/<pid>/stat`.
#[cfg(target_os = "linux")]
fn proc_info(pid: i32) -> Option<ProcInfo> {
    parse_proc_stat(&std::fs::read(format!("/proc/{pid}/stat")).ok()?)
}

/// Parses one `/proc/<pid>/stat` line. The command name sits in
/// parentheses and may contain spaces, `)`, and bytes that are not UTF-8
/// (the kernel keeps 15 bytes, which can cut a character). So the fields
/// are read as bytes, after the last `)`.
#[cfg(any(target_os = "linux", test))]
fn parse_proc_stat(stat: &[u8]) -> Option<ProcInfo> {
    let close = stat.iter().rposition(|byte| *byte == b')')?;
    // After the name: field 3 (state) is first, so ppid (field 4) is
    // index 1 and starttime (field 22) is index 19.
    let fields: Vec<&[u8]> = stat[close + 1..]
        .split(|byte| byte.is_ascii_whitespace())
        .filter(|field| !field.is_empty())
        .collect();
    let number = |field: &[u8]| std::str::from_utf8(field).ok()?.parse::<u64>().ok();
    Some(ProcInfo {
        ppid: i32::try_from(number(fields.get(1)?)?).ok()?,
        started: number(fields.get(19)?)?,
    })
}

/// Pids of all processes now, from libproc.
#[cfg(target_os = "macos")]
fn list_pids() -> Vec<i32> {
    // SAFETY: a null buffer with size 0 only queries the count.
    let count = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if count <= 0 {
        return Vec::new();
    }
    let mut pids = vec![0i32; count as usize + 64];
    let bytes = (pids.len() * std::mem::size_of::<i32>()) as libc::c_int;
    // SAFETY: the buffer is valid for `bytes` bytes.
    let filled = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    pids.truncate((filled.max(0) as usize).min(pids.len()));
    pids
}

/// Parent pid and start time from libproc's BSD info.
#[cfg(target_os = "macos")]
fn proc_info(pid: i32) -> Option<ProcInfo> {
    // SAFETY: plain C struct, fully overwritten by proc_pidinfo on success.
    let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
    // SAFETY: the buffer is valid for `size` bytes.
    let filled = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            (&mut info as *mut libc::proc_bsdinfo).cast(),
            size,
        )
    };
    (filled == size).then(|| ProcInfo {
        ppid: info.pbi_ppid as i32,
        started: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
    })
}

/// Other Unix systems: no descendant search, only the process group.
#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn list_pids() -> Vec<i32> {
    Vec::new()
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn proc_info(_pid: i32) -> Option<ProcInfo> {
    None
}

fn timed_out(call_id: &str, limit: Duration, output: String) -> Outcome {
    failed(
        call_id,
        format!("{output}timed out after {} s", limit.as_secs()),
    )
}

fn spawn_reader<R>(
    reader: R,
    gate: Arc<StreamGate>,
    retained: Arc<Mutex<HeadTailBuffer>>,
) -> JoinHandle<()>
where
    R: AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut reader = reader;
        let mut decoder = Utf8Decoder::default();
        let mut sent = 0usize;
        let mut chunk = [0u8; READ_CHUNK];
        loop {
            match reader.read(&mut chunk).await {
                Ok(0) => break,
                Ok(n) => {
                    let bytes = &chunk[..n];
                    retained.lock().unwrap().push(bytes);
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
    })
}

fn render(call_id: &str, status: &std::process::ExitStatus, mut content: String) -> Outcome {
    let status_text = exit_status_text(status);
    content.push_str(&format!("exit status: {status_text}"));
    Outcome {
        children: Vec::new(),
        images: Vec::new(),
        id: call_id.to_string(),
        status: if status.code() == Some(0) {
            Status::Succeeded
        } else {
            Status::Failed
        },
        content,
    }
}

/// Both streams as text: stdout, then a `[stderr]` section. Non-empty
/// output ends with a newline.
fn render_output(stdout: &HeadTailBuffer, stderr: &HeadTailBuffer) -> String {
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
    content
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
        images: Vec::new(),
        id: id.to_string(),
        status: Status::Failed,
        content,
    }
}

/// The command may have done part or all of its work before it was stopped.
fn stopped_while_running(id: &str, mut content: String) -> Outcome {
    content.push_str(
        "outcome unknown: the command was cancelled while running and may have taken effect",
    );
    Outcome {
        children: Vec::new(),
        images: Vec::new(),
        id: id.to_string(),
        status: Status::Unresolved,
        content,
    }
}

fn cancelled(id: &str) -> Outcome {
    Outcome {
        children: Vec::new(),
        images: Vec::new(),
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
pub(crate) struct Utf8Decoder {
    pending: Vec<u8>,
}

impl Utf8Decoder {
    pub(crate) fn push(&mut self, bytes: &[u8]) -> String {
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

    pub(crate) fn flush(&mut self) -> String {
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
    const UNKNOWN: &str =
        "outcome unknown: the command was cancelled while running and may have taken effect";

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
        execute(process, "s1", &CancelToken::new(), None).await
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
        .unwrap_or_else(|_| panic!("pid {pid} is still running"));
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
    /// outstanding, which this test cannot force. The wait is the whole
    /// check: looking again could see the zombie reaped between the two
    /// tests and take it for a running process.
    #[cfg(unix)]
    async fn assert_grandchild_dead(pid: i32) {
        wait_pid_dead(pid, true).await;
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
        let outcome =
            tokio::time::timeout(DEADLOCK, execute(process, "s1", &CancelToken::new(), None))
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
        let outcome =
            tokio::time::timeout(DEADLOCK, execute(process, "s1", &CancelToken::new(), None))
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
        let outcome = execute(process, "s1", &CancelToken::new(), None).await;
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
        let outcome = execute(process, "s1", &cancel, None).await;
        assert_eq!(outcome.status, Status::Unresolved);
        assert_eq!(outcome.content, format!("{pid}\n{UNKNOWN}"));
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
        let future = Box::pin(execute(process, "s1", &cancel, None));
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
    async fn native_shell_streams_its_output_to_the_dispatch_reporter() {
        let dir = tempfile::tempdir().unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        let reports = Arc::new(std::sync::Mutex::new(
            Vec::<crate::contracts::CallReport>::new(),
        ));
        let ctx = ToolContext {
            scope: crate::contracts::ToolScope::OutsideCodeMode,
            call_id: "s1".to_string(),
            generation: 0,
            cancel: CancelToken::new(),
            parent: Some("p1".to_string()),
            report: Some({
                let reports = Arc::clone(&reports);
                Arc::new(move |report| reports.lock().unwrap().push(report))
            }),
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

    #[test]
    fn timeout_is_an_optional_whole_number_of_seconds_and_says_so() {
        let schema = shell_schema();
        let property = &schema["properties"]["timeout_seconds"];
        assert_eq!(property["type"], "integer");
        assert_eq!(property["minimum"], 1);
        assert!(
            property["description"]
                .as_str()
                .is_some_and(|text| text.contains("no time limit by default")),
            "{property}"
        );
        assert!(
            !schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .any(|name| name == "timeout_seconds")
        );
    }

    #[tokio::test]
    async fn invalid_timeouts_fail_without_running() {
        let dir = tempfile::tempdir().unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        for (id, timeout) in [
            ("zero", json!(0)),
            ("fraction", json!(1.5)),
            ("text", json!("30")),
            ("negative", json!(-3)),
            ("whole-float", json!(30.0)),
        ] {
            let outcome = tools
                .run(Call {
                    id: id.to_string(),
                    name: "shell".to_string(),
                    args: json!({"command": "touch ran.txt", "timeout_seconds": timeout})
                        .to_string(),
                })
                .await;
            assert_eq!(outcome.status, Status::Failed, "{id}: {}", outcome.content);
            assert!(
                outcome.content.contains("timeout_seconds"),
                "{id}: {}",
                outcome.content
            );
        }
        assert!(!dir.path().join("ran.txt").exists());
    }

    /// Runs `command` as a shell call in `dir`, cancels it once `pids_path`
    /// holds `count` pids, and returns the outcome with those pids.
    #[cfg(unix)]
    async fn cancel_once_pids_are_written(
        dir: &Path,
        command: &str,
        pids_path: &Path,
        count: usize,
    ) -> (Outcome, Vec<i32>) {
        let tools = NativeTools::new(dir.to_path_buf());
        let cancel = CancelToken::new();
        let call = Call {
            id: "s1".to_string(),
            name: "shell".to_string(),
            args: json!({"command": command}).to_string(),
        };
        let ctx = ToolContext {
            scope: crate::contracts::ToolScope::OutsideCodeMode,
            call_id: "s1".to_string(),
            generation: 0,
            cancel: cancel.clone(),
            parent: None,
            report: None,
        };
        let running = tokio::spawn(async move { tools.run_ctx(call, ctx).await });
        let pids = wait_for_pids(pids_path, count).await;
        cancel.cancel();
        let outcome = tokio::time::timeout(DEADLOCK, running)
            .await
            .expect("deadlock waiting for cancelled shell call")
            .unwrap();
        (outcome, pids)
    }

    /// Waits until `path` holds `count` whitespace-separated pids.
    #[cfg(unix)]
    async fn wait_for_pids(path: &Path, count: usize) -> Vec<i32> {
        tokio::time::timeout(DEADLOCK, async {
            loop {
                let pids: Vec<i32> = std::fs::read_to_string(path)
                    .unwrap_or_default()
                    .split_whitespace()
                    .filter_map(|pid| pid.parse().ok())
                    .collect();
                if pids.len() >= count {
                    return pids;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("deadlock waiting for the command to start its processes")
    }

    /// A background job in the command's group is stopped even when the
    /// shell ignores SIGTERM.
    #[cfg(unix)]
    #[tokio::test]
    async fn cancel_kills_background_child_when_the_leader_ignores_sigterm() {
        let dir = tempfile::tempdir().unwrap();
        let pids_path = dir.path().join("pids");
        let command = "trap '' TERM; sleep 100 & echo $! >> pids; wait";
        let (outcome, pids) =
            cancel_once_pids_are_written(dir.path(), command, &pids_path, 1).await;
        assert_eq!(outcome.status, Status::Unresolved);
        for pid in pids {
            assert_grandchild_dead(pid).await;
        }
    }

    /// Without a controlling terminal a password prompt fails at once
    /// instead of drawing over Mote or stopping the process.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_leads_a_session_of_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let process = spawn(dir.path(), "sleep 30", DEFAULT_OUTPUT_BUDGET, None).unwrap();
        let pid = process.child.child.as_ref().unwrap().id().unwrap() as i32;
        // SAFETY: both calls only read the ids of a live process.
        let (session, own) = unsafe { (libc::getsid(pid), libc::getsid(0)) };
        assert_eq!(session, pid);
        assert_ne!(session, own);
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_user_command_streams_everything_and_keeps_output_when_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let (sink, chunks) = collect_sink();
        let (status, output) = run_user(
            dir.path(),
            "i=0; while [ $i -lt 4000 ]; do printf '0123456789'; i=$((i+1)); done",
            &CancelToken::new(),
            Some(sink),
        )
        .await;
        assert_eq!(status, Status::Succeeded);
        assert_eq!(chunks.lock().unwrap().concat().len(), 40_000, "no cap");
        assert!(
            output.contains("[truncated "),
            "the result is still bounded"
        );

        let cancel = CancelToken::new();
        let (sink, _chunks, printed) = signalling_sink();
        let run = run_user(dir.path(), "echo begun; sleep 30", &cancel, Some(sink));
        let stop = async {
            printed.notified().await;
            cancel.cancel();
        };
        let ((status, output), ()) =
            tokio::time::timeout(DEADLOCK, async { tokio::join!(run, stop) })
                .await
                .expect("cancel did not end the command");
        assert_eq!(status, Status::Cancelled);
        assert_eq!(output, "begun\ncancelled by the user");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancel_while_running_is_unresolved_and_keeps_the_output() {
        let dir = tempfile::tempdir().unwrap();
        let (sink, _chunks, printed) = signalling_sink();
        let process = spawn(
            dir.path(),
            "echo x > marker; echo begun; sleep 30",
            DEFAULT_OUTPUT_BUDGET,
            Some(sink),
        )
        .unwrap();
        let cancel = CancelToken::new();
        let stop = async {
            printed.notified().await;
            assert!(dir.path().join("marker").exists());
            cancel.cancel();
        };
        let (outcome, ()) = tokio::time::timeout(DEADLOCK, async {
            tokio::join!(execute(process, "s1", &cancel, None), stop)
        })
        .await
        .expect("cancel did not end the command");
        assert_eq!(outcome.status, Status::Unresolved);
        assert_eq!(outcome.content, format!("begun\n{UNKNOWN}"));
    }

    /// A search for the process tree that runs out of rounds is said, on a
    /// cancel and on a time out.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_search_that_gives_up_says_processes_may_be_running() {
        let dir = tempfile::tempdir().unwrap();
        let start = |sink| {
            let mut process = spawn(
                dir.path(),
                "echo begun; sleep 30",
                DEFAULT_OUTPUT_BUDGET,
                sink,
            )
            .unwrap();
            process.child.search_rounds = 0;
            process
        };
        let (sink, _chunks, printed) = signalling_sink();
        let process = start(Some(sink));
        let cancel = CancelToken::new();
        let stop = async {
            printed.notified().await;
            cancel.cancel();
        };
        let (outcome, ()) = tokio::time::timeout(DEADLOCK, async {
            tokio::join!(execute(process, "s1", &cancel, None), stop)
        })
        .await
        .expect("cancel did not end the command");
        assert_eq!(outcome.content, format!("begun\n{MAY_BE_RUNNING}{UNKNOWN}"));

        let limit = Duration::from_millis(1);
        let never = CancelToken::new();
        let outcome =
            tokio::time::timeout(DEADLOCK, execute(start(None), "s2", &never, Some(limit)))
                .await
                .expect("the time limit did not end the command");
        assert!(
            outcome
                .content
                .ends_with(&format!("{MAY_BE_RUNNING}timed out after 0 s")),
            "{}",
            outcome.content
        );
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn cancel_before_the_spawn_is_cancelled_and_runs_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = CancelToken::new();
        cancel.cancel();
        let call = Call {
            id: "s1".to_string(),
            name: "shell".to_string(),
            args: json!({"command": "echo x > marker"}).to_string(),
        };
        let outcome = run(dir.path(), &call, &cancel, None).await;
        assert_eq!(outcome.status, Status::Cancelled);
        assert_eq!(outcome.content, "cancelled");
        assert!(!dir.path().join("marker").exists());
    }

    /// Prints, records its pid, and exits with code 3 while a detached
    /// process keeps the output pipes open, so only a cancel ends the call.
    #[cfg(unix)]
    const EXITS_WITH_OPEN_PIPES: &str = r#"echo $$ > leader; printf partial; perl -MPOSIX -e 'pipe(R, W); if (fork() == 0) { close R; setsid(); open my $f, ">", "pid"; print $f "$$\n"; close $f; close W; exec "sleep", "100" } close W; <R>'; exit 3"#;

    #[cfg(unix)]
    #[tokio::test]
    async fn cancel_after_the_command_exited_keeps_its_status_and_output() {
        let dir = tempfile::tempdir().unwrap();
        let _stop = StopDetachedChild(dir.path().join("pid"));
        let (sink, _chunks, printed) = signalling_sink();
        let process = spawn(
            dir.path(),
            EXITS_WITH_OPEN_PIPES,
            DEFAULT_OUTPUT_BUDGET,
            Some(sink),
        )
        .unwrap();
        let reaped = process.reaped();
        let cancel = CancelToken::new();
        let stop = async {
            printed.notified().await;
            reaped.notified().await;
            cancel.cancel();
        };
        let (outcome, ()) = tokio::time::timeout(DEADLOCK, async {
            tokio::join!(execute(process, "s1", &cancel, None), stop)
        })
        .await
        .expect("cancel did not end the command");
        assert_eq!(outcome.status, Status::Failed);
        assert_eq!(
            outcome.content,
            "partial\ncancelled: the output may be incomplete\nexit status: 3"
        );
    }

    /// The cancel is seen first, but the command had already ended: its
    /// result is known.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_command_that_had_exited_when_the_cancel_was_seen_keeps_its_status() {
        let dir = tempfile::tempdir().unwrap();
        let process = spawn(dir.path(), "exit 3", DEFAULT_OUTPUT_BUDGET, None).unwrap();
        let pid = process.child.child.as_ref().unwrap().id().unwrap();
        // Waits for the exit and leaves the child unreaped.
        // SAFETY: a plain C struct that `waitid` fills in, for our own child.
        let waited = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(libc::P_PID, pid, &mut info, libc::WEXITED | libc::WNOWAIT)
        };
        assert_eq!(waited, 0, "{}", std::io::Error::last_os_error());
        let cancel = CancelToken::new();
        cancel.cancel();
        let outcome = execute(process, "s1", &cancel, None).await;
        assert_eq!(outcome.status, Status::Failed);
        assert_eq!(
            outcome.content,
            "cancelled: the output may be incomplete\nexit status: 3"
        );
    }

    /// A user's command reads the same however far it had come.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_user_command_cancelled_after_it_exited_still_reads_as_cancelled() {
        let dir = tempfile::tempdir().unwrap();
        let _stop = StopDetachedChild(dir.path().join("pid"));
        let (sink, _chunks, printed) = signalling_sink();
        let cancel = CancelToken::new();
        let run = run_user(dir.path(), EXITS_WITH_OPEN_PIPES, &cancel, Some(sink));
        let stop = async {
            printed.notified().await;
            let leader = wait_for_pids(&dir.path().join("leader"), 1).await[0];
            assert_pid_dead(leader).await;
            cancel.cancel();
        };
        let ((status, output), ()) =
            tokio::time::timeout(DEADLOCK, async { tokio::join!(run, stop) })
                .await
                .expect("cancel did not end the command");
        assert_eq!(status, Status::Cancelled);
        assert_eq!(output, "partial\ncancelled by the user");
    }

    /// A child that calls setpgid moves out of the command's group; cancel
    /// must still stop it.
    #[cfg(unix)]
    #[tokio::test]
    async fn cancel_kills_descendant_in_its_own_process_group() {
        let dir = tempfile::tempdir().unwrap();
        let pids_path = dir.path().join("pids");
        let command = r#"perl -MPOSIX -e 'setpgid(0, 0); open my $f, ">>", "pids"; print $f "$$\n"; close $f; exec "sleep", "100"' & wait"#;
        let (outcome, pids) =
            cancel_once_pids_are_written(dir.path(), command, &pids_path, 1).await;
        assert_eq!(outcome.status, Status::Unresolved);
        for pid in pids {
            assert_grandchild_dead(pid).await;
        }
    }

    /// A child that calls setsid leaves the command's session; cancel must
    /// still stop it.
    #[cfg(unix)]
    #[tokio::test]
    async fn cancel_kills_descendant_in_a_new_session() {
        let dir = tempfile::tempdir().unwrap();
        let pids_path = dir.path().join("pids");
        let command = r#"perl -MPOSIX -e 'setsid(); open my $f, ">>", "pids"; print $f "$$\n"; close $f; exec "sleep", "100"' & wait"#;
        let (outcome, pids) =
            cancel_once_pids_are_written(dir.path(), command, &pids_path, 1).await;
        assert_eq!(outcome.status, Status::Unresolved);
        for pid in pids {
            assert_grandchild_dead(pid).await;
        }
    }

    /// A detached child that forks its own detached child: both must be
    /// found, since the second is only reachable through the first.
    #[cfg(unix)]
    #[tokio::test]
    async fn cancel_kills_detached_descendants_of_a_detached_child() {
        let dir = tempfile::tempdir().unwrap();
        let pids_path = dir.path().join("pids");
        let command = r#"perl -MPOSIX -e 'setsid(); my $c = fork(); if ($c == 0) { setsid(); open my $f, ">>", "pids"; print $f "$$\n"; close $f; exec "sleep", "100" } open my $f, ">>", "pids"; print $f "$$\n"; close $f; sleep 100' & wait"#;
        let (outcome, pids) =
            cancel_once_pids_are_written(dir.path(), command, &pids_path, 2).await;
        assert_eq!(outcome.status, Status::Unresolved);
        assert_eq!(pids.len(), 2);
        for pid in pids {
            assert_grandchild_dead(pid).await;
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_stops_the_command_and_keeps_its_output_so_far() {
        let dir = tempfile::tempdir().unwrap();
        let command = "sleep 100 & echo $! > pid; printf partial; wait";
        let tools = NativeTools::new(dir.path().to_path_buf());
        let outcome = tokio::time::timeout(
            DEADLOCK,
            tools.run(Call {
                id: "t1".to_string(),
                name: "shell".to_string(),
                args: json!({"command": command, "timeout_seconds": 1}).to_string(),
            }),
        )
        .await
        .expect("deadlock waiting for the timed-out command");
        assert_eq!(outcome.status, Status::Failed);
        assert_eq!(outcome.content, "partial\ntimed out after 1 s");
        let pid = wait_for_pids(&dir.path().join("pid"), 1).await[0];
        assert_grandchild_dead(pid).await;
    }

    /// A timeout stops descendants that left the command's session, the
    /// same as a cancel does.
    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_kills_descendant_in_a_new_session() {
        let dir = tempfile::tempdir().unwrap();
        let command = r#"perl -MPOSIX -e 'setsid(); open my $f, ">>", "pid"; print $f "$$\n"; close $f; exec "sleep", "100"' & wait"#;
        let tools = NativeTools::new(dir.path().to_path_buf());
        let outcome = tokio::time::timeout(
            DEADLOCK,
            tools.run(Call {
                id: "t2".to_string(),
                name: "shell".to_string(),
                args: json!({"command": command, "timeout_seconds": 1}).to_string(),
            }),
        )
        .await
        .expect("deadlock waiting for the timed-out command");
        assert_eq!(outcome.status, Status::Failed);
        assert_eq!(outcome.content, "timed out after 1 s");
        let pid = wait_for_pids(&dir.path().join("pid"), 1).await[0];
        assert_grandchild_dead(pid).await;
    }

    /// The Linux stat parser reads fields after the last `)`, so a command
    /// name with spaces, `)` or bytes that are not UTF-8 still parses.
    #[test]
    fn proc_stat_parses_plain_spaced_and_non_utf8_names() {
        let fields = "S 100 123 123 0 -1 4194304 0 0 0 0 0 0 0 0 20 0 1 0 987654";
        let mut non_utf8 = b"42 (sl\xffp) ".to_vec();
        non_utf8.extend_from_slice(fields.as_bytes());
        for stat in [
            format!("42 (sleep) {fields}").into_bytes(),
            format!("42 (my ) job) {fields}").into_bytes(),
            non_utf8,
        ] {
            let info = parse_proc_stat(&stat).expect("stat line parses");
            assert_eq!((info.ppid, info.started), (100, 987654));
        }
        assert!(parse_proc_stat(b"42 (sleep) S").is_none());
    }

    /// A limit too large to add to the clock means no deadline: the command
    /// runs to its end instead of panicking.
    #[cfg(unix)]
    #[tokio::test]
    async fn huge_timeout_is_no_deadline_instead_of_a_panic() {
        let dir = tempfile::tempdir().unwrap();
        let tools = NativeTools::new(dir.path().to_path_buf());
        // i64::MAX passes validation and overflows the clock; u64::MAX is the
        // largest value a whole number can take.
        for (id, limit) in [
            ("h1", "9223372036854775807"),
            ("h2", "18446744073709551615"),
        ] {
            let outcome = tools
                .run(Call {
                    id: id.to_string(),
                    name: "shell".to_string(),
                    args: format!(r#"{{"command":"printf ok","timeout_seconds":{limit}}}"#),
                })
                .await;
            assert_eq!(
                outcome.status,
                Status::Succeeded,
                "{limit}: {}",
                outcome.content
            );
            assert_eq!(outcome.content, "ok\nexit status: 0");
        }
    }

    /// Stops the detached process a test started, on drop, even when the
    /// test fails. The process writes its pid to `path`.
    #[cfg(unix)]
    struct StopDetachedChild(std::path::PathBuf);

    #[cfg(unix)]
    impl Drop for StopDetachedChild {
        fn drop(&mut self) {
            if let Some(pid) = std::fs::read_to_string(&self.0)
                .ok()
                .and_then(|text| text.trim().parse::<i32>().ok())
            {
                // SAFETY: the pid was written by this test's own child.
                unsafe {
                    libc::kill(pid, libc::SIGKILL);
                }
            }
        }
    }

    /// The command prints, starts a child that detaches fully (double fork,
    /// new session) and keeps stdout open, then exits. The timeout must
    /// still return what was printed.
    #[cfg(unix)]
    #[tokio::test]
    async fn timeout_keeps_output_when_a_detached_child_holds_the_pipe() {
        let dir = tempfile::tempdir().unwrap();
        let pid_path = dir.path().join("pid");
        let _stop = StopDetachedChild(pid_path.clone());
        // The command exits only once the child has left its group: until
        // then the cleanup after a normal exit would kill the child too.
        let command = r#"printf partial; perl -MPOSIX -e 'pipe(R, W); if (fork() == 0) { close R; setsid(); open my $f, ">", "pid"; print $f "$$\n"; close $f; close W; exec "sleep", "100" } close W; <R>; exit 0'"#;
        let tools = NativeTools::new(dir.path().to_path_buf());
        let outcome = tokio::time::timeout(
            DEADLOCK,
            tools.run(Call {
                id: "t3".to_string(),
                name: "shell".to_string(),
                args: json!({"command": command, "timeout_seconds": 1}).to_string(),
            }),
        )
        .await
        .expect("deadlock waiting for the timed-out command");
        assert_eq!(outcome.status, Status::Failed);
        assert_eq!(outcome.content, "partial\ntimed out after 1 s");
        wait_for_pids(&pid_path, 1).await;
    }
}
