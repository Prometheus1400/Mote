//! Background processes for plugins (`mote.process`), and what runs a session
//! in another process ([`crate::remote::client`]). This module knows nothing of
//! Lua: the host passes a listener and turns [`Process`] into a handle.
//!
//! A process belongs to the VM generation that started it. When that
//! generation retires (reload, session switch, exit) the process is stopped.
//! Stopping asks first (SIGTERM), then kills the whole process tree after
//! [`Spec::grace`]. When the leader exits by itself, what is left of its group
//! is killed too, so a process is over when its `Exit` says so.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::{Notify, watch};

use crate::contracts::{CancelToken, Pending};
use crate::tools::shell::{OwnedChild, Utf8Decoder, shell_command};

/// Output kept per process for [`Process::output`], both streams together.
pub const KEPT_OUTPUT: usize = 1024 * 1024;
/// Undelivered lines kept for a slow listener. Older ones are dropped.
const MAX_WAITING: usize = 1024 * 1024;
/// A line is delivered in pieces of at most this many bytes.
const MAX_LINE: usize = 16 * 1024;
/// How long a plugin's process has to exit by itself once stopped.
pub const STOP_GRACE: Duration = Duration::from_secs(3);
/// How long the pipes may stay open once the process has ended.
const READER_GRACE: Duration = Duration::from_secs(1);
/// Lines that arrive within this time share one delivery.
const GATHER: Duration = Duration::from_millis(50);

pub enum Program {
    /// A command line for the platform shell.
    Shell(String),
    /// A program and its arguments, with no shell in between.
    Direct(Vec<String>),
}

pub struct Spec {
    pub program: Program,
    pub cwd: PathBuf,
    pub env: BTreeMap<String, String>,
    /// Keep standard input open for [`Process::write`]. Otherwise it is empty.
    pub input: bool,
    /// How long it has to exit by itself once it was asked to stop.
    pub grace: Duration,
}

/// Reads all of standard output until it ends.
pub type StdoutReader = Box<dyn FnOnce(ChildStdout) -> Pending<'static, ()> + Send>;

/// Who gets the output.
pub enum Hears {
    /// Whole lines of both streams, for a listener.
    Lines(Listener),
    /// Standard output goes to a reader of its own, unkept. Standard error is
    /// kept for [`Process::output`].
    Stdout(StdoutReader),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Exit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    /// It was asked to stop, rather than ending by itself.
    pub stopped: bool,
}

pub enum Update {
    /// Whole lines in order, and how many before them were dropped because
    /// the listener was too slow.
    Lines(Vec<(Stream, String)>, usize),
    /// Comes once, after the last line.
    Exit(Exit),
}

/// Called with one update at a time. Returns false to hear no more lines.
pub type Listener = Arc<dyn Fn(Update) -> Pending<'static, bool> + Send + Sync>;

#[derive(Default)]
struct Output {
    kept: String,
    waiting: Vec<(Stream, String)>,
    waiting_bytes: usize,
    dropped: usize,
}

impl Output {
    fn keep(&mut self, text: &str) {
        self.kept.push_str(text);
        // Trimmed in large steps, so a flood does not move the text each time.
        if self.kept.len() > KEPT_OUTPUT * 2 {
            self.kept = tail(&self.kept, KEPT_OUTPUT).to_string();
        }
    }

    fn line(&mut self, stream: Stream, text: String) {
        self.waiting_bytes += text.len() + 1;
        self.waiting.push((stream, text));
        if self.waiting_bytes > MAX_WAITING {
            let mut gone = 0;
            while self.waiting_bytes > MAX_WAITING / 2 && gone < self.waiting.len() {
                self.waiting_bytes -= self.waiting[gone].1.len() + 1;
                gone += 1;
            }
            self.waiting.drain(..gone);
            self.dropped += gone;
        }
    }
}

/// The last `max` bytes of `text`, starting at a character.
fn tail(text: &str, max: usize) -> &str {
    let mut start = text.len().saturating_sub(max);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

/// A running or finished process. Clones share it.
#[derive(Clone)]
pub struct Process {
    pub pid: u32,
    output: Arc<Mutex<Output>>,
    input: Arc<tokio::sync::Mutex<Option<ChildStdin>>>,
    stop: CancelToken,
    exit: watch::Receiver<Option<Exit>>,
}

impl Process {
    /// The newest output, at most `max` bytes of it.
    pub fn output(&self, max: usize) -> String {
        let output = self.output.lock().unwrap();
        tail(&output.kept, max.min(KEPT_OUTPUT)).to_string()
    }

    pub fn exit(&self) -> Option<Exit> {
        *self.exit.borrow()
    }

    pub async fn wait(&self) -> Exit {
        let mut exit = self.exit.clone();
        let ended = exit
            .wait_for(Option::is_some)
            .await
            .ok()
            .and_then(|exit| *exit);
        // The sender only disappears when the runtime shuts down.
        ended.unwrap_or(Exit {
            code: None,
            signal: None,
            stopped: true,
        })
    }

    /// Ask it to stop, and wait until it has.
    pub async fn stop(&self) -> Exit {
        self.stop.cancel();
        self.wait().await
    }

    pub async fn write(&self, text: &str) -> Result<(), String> {
        let mut input = self.input.lock().await;
        let Some(pipe) = input.as_mut() else {
            return Err("its input is closed".to_string());
        };
        let mut exit = self.exit.clone();
        let write = async {
            pipe.write_all(text.as_bytes()).await?;
            pipe.flush().await
        };
        // A process that never reads its input must not hold the writer
        // after it has ended.
        tokio::select! {
            result = write => result.map_err(|error| error.to_string()),
            _ = exit.wait_for(Option::is_some) => Err("it has ended".to_string()),
        }
    }

    pub async fn close_input(&self) {
        self.input.lock().await.take();
    }
}

/// Start a process that lives until it ends, [`Process::stop`] is called or
/// `retired` fires.
pub fn spawn(spec: Spec, retired: CancelToken, hears: Hears) -> Result<Process, String> {
    let mut command = match &spec.program {
        Program::Shell(line) => shell_command(line),
        Program::Direct(words) => {
            let mut command = Command::new(&words[0]);
            command.args(&words[1..]);
            command
        }
    };
    command
        .current_dir(&spec.cwd)
        .envs(&spec.env)
        .stdin(if spec.input {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(false);
    #[cfg(unix)]
    command.process_group(0);
    let mut child = command.spawn().map_err(|error| error.to_string())?;
    let pid = child.id().unwrap_or_default();
    let stdout = child.stdout.take().expect("stdout piped");
    let stderr = child.stderr.take().expect("stderr piped");
    let input = Arc::new(tokio::sync::Mutex::new(child.stdin.take()));
    let output = Arc::new(Mutex::new(Output::default()));
    let arrived = Arc::new(Notify::new());
    let stop = CancelToken::new();
    let (exit_tx, exit) = watch::channel(None);
    let read_stderr = |heard| {
        tokio::spawn(read(
            stderr,
            Stream::Stderr,
            Arc::clone(&output),
            Arc::clone(&arrived),
            heard,
        ))
    };
    let readers = match hears {
        Hears::Lines(listener) => {
            tokio::spawn(deliver(
                listener,
                Arc::clone(&output),
                Arc::clone(&arrived),
                exit.clone(),
                retired.clone(),
            ));
            let stdout = tokio::spawn(read(
                stdout,
                Stream::Stdout,
                Arc::clone(&output),
                Arc::clone(&arrived),
                true,
            ));
            [stdout, read_stderr(true)]
        }
        Hears::Stdout(reader) => [tokio::spawn(reader(stdout)), read_stderr(false)],
    };
    let process = Process {
        pid,
        output,
        input: Arc::clone(&input),
        stop: stop.clone(),
        exit,
    };
    let grace = spec.grace;
    // Dropping this task, as the runtime does when Mote exits, kills the
    // process tree through `OwnedChild`.
    let mut child = OwnedChild::new(child);
    tokio::spawn(async move {
        let mut stopped = false;
        let mut status = tokio::select! {
            biased;
            status = child.wait() => Some(status),
            _ = stop.cancelled() => None,
            _ = retired.cancelled() => None,
        };
        if status.is_none() {
            stopped = true;
            let tree = child.terminate();
            status = tokio::time::timeout(grace, child.wait()).await.ok();
            if status.is_none() {
                child.kill_group();
                status = Some(child.wait().await);
            }
            tree.kill();
        }
        child.kill_group();
        child.disarm();
        for mut reader in readers {
            if tokio::time::timeout(READER_GRACE, &mut reader)
                .await
                .is_err()
            {
                reader.abort();
            }
        }
        let status = status.and_then(Result::ok);
        #[cfg(unix)]
        let signal = status.and_then(|status| {
            use std::os::unix::process::ExitStatusExt;
            status.signal()
        });
        #[cfg(not(unix))]
        let signal = None;
        let _ = exit_tx.send(Some(Exit {
            code: status.and_then(|status| status.code()),
            signal,
            stopped,
        }));
    });
    Ok(process)
}

async fn read(
    mut from: impl AsyncRead + Unpin,
    stream: Stream,
    output: Arc<Mutex<Output>>,
    arrived: Arc<Notify>,
    heard: bool,
) {
    let mut decoder = Utf8Decoder::default();
    let mut partial = String::new();
    let mut chunk = [0u8; 8 * 1024];
    loop {
        let (text, ended) = match from.read(&mut chunk).await {
            Ok(0) | Err(_) => (decoder.flush(), true),
            Ok(count) => (decoder.push(&chunk[..count]), false),
        };
        {
            let mut output = output.lock().unwrap();
            output.keep(&text);
            if heard {
                partial.push_str(&text);
                let mut start = 0;
                while let Some(length) = partial[start..].find('\n') {
                    let line = &partial[start..start + length];
                    output.line(stream, line.strip_suffix('\r').unwrap_or(line).to_string());
                    start += length + 1;
                }
                partial.drain(..start);
                if !partial.is_empty() && (ended || partial.len() >= MAX_LINE) {
                    output.line(stream, std::mem::take(&mut partial));
                }
            }
        }
        arrived.notify_one();
        if ended {
            return;
        }
    }
}

async fn deliver(
    listener: Listener,
    output: Arc<Mutex<Output>>,
    arrived: Arc<Notify>,
    mut exit: watch::Receiver<Option<Exit>>,
    retired: CancelToken,
) {
    let mut listening = true;
    loop {
        // Read before the lines: nothing is added after the exit is known.
        let ended = *exit.borrow_and_update();
        let (lines, dropped) = {
            let mut output = output.lock().unwrap();
            output.waiting_bytes = 0;
            (
                std::mem::take(&mut output.waiting),
                std::mem::take(&mut output.dropped),
            )
        };
        if retired.is_cancelled() {
            return;
        }
        if listening && !lines.is_empty() {
            listening = listener(Update::Lines(lines, dropped)).await;
        }
        if let Some(ended) = ended {
            listener(Update::Exit(ended)).await;
            return;
        }
        tokio::select! {
            _ = arrived.notified() => {
                tokio::select! {
                    _ = tokio::time::sleep(GATHER) => {}
                    _ = exit.changed() => {}
                }
            }
            changed = exit.changed() => if changed.is_err() { return },
            _ = retired.cancelled() => return,
        }
    }
}
