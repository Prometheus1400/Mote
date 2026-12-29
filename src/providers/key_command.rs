//! Runs the `key_command` of a configured endpoint. What the command writes to
//! standard output is the key.
//!
//! Its standard error is discarded and no output goes into an error: a helper
//! may print a secret anywhere.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::{ChildStdout, Command};
use tokio::time::Instant;

use crate::tools::shell::OwnedChild;

/// How long a command has to print the key.
const TIMEOUT: Duration = Duration::from_secs(30);
/// Far more than any key or token.
const MAX_OUTPUT: usize = 64 * 1024;
/// How long standard output may stay open once the command has ended, when it
/// left a process behind that holds it.
const DRAIN_GRACE: Duration = Duration::from_secs(1);

/// Why a command gave no key. It reads after the command's name.
#[derive(Debug, thiserror::Error)]
pub enum KeyCommandError {
    #[error("could not be started: {0}")]
    Start(std::io::Error),
    #[error("could not be read: {0}")]
    Read(std::io::Error),
    #[error("did not finish within {} seconds", .0.as_secs())]
    TimedOut(Duration),
    #[error("failed with {0}")]
    Failed(ExitStatus),
    #[error("printed no key")]
    Empty,
    #[error("printed more than {} KiB", MAX_OUTPUT / 1024)]
    TooLong,
    #[error("printed more than one line, or a character a key cannot hold")]
    NotAKey,
}

/// The commands of every connection. Each connection runs one at a time, so a
/// helper that replaces a refresh token is never raced by itself.
pub struct KeyCommands {
    /// Where commands run: the config directory, never a project's.
    dir: PathBuf,
    running: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl KeyCommands {
    pub fn new(dir: PathBuf) -> KeyCommands {
        KeyCommands {
            dir,
            running: Mutex::default(),
        }
    }

    /// Run `command`, a program and its arguments, for `connection`. Dropping
    /// the returned future kills the command and what it started.
    pub async fn key(
        &self,
        connection: &str,
        command: &[String],
    ) -> Result<String, KeyCommandError> {
        let one = Arc::clone(
            self.running
                .lock()
                .unwrap()
                .entry(connection.to_string())
                .or_default(),
        );
        let _one = one.lock().await;
        run(command, &self.dir, TIMEOUT).await
    }
}

async fn run(command: &[String], dir: &Path, limit: Duration) -> Result<String, KeyCommandError> {
    let (program, arguments) = command
        .split_first()
        .expect("connections.json refuses an empty key_command");
    let mut command = Command::new(program);
    command
        .args(arguments)
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    // A session of its own has no controlling terminal, so a helper that asks
    // for a passphrase fails instead of writing over Mote's screen.
    #[cfg(unix)]
    // SAFETY: setsid is async-signal-safe and touches no memory.
    unsafe {
        command.pre_exec(|| match libc::setsid() {
            -1 => Err(std::io::Error::last_os_error()),
            _ => Ok(()),
        });
    }
    let mut child = command.spawn().map_err(KeyCommandError::Start)?;
    let stdout = child.stdout.take().expect("stdout piped");
    // Dropping `child` before it has ended, as on a time out or a cancel,
    // kills its process tree.
    let mut child = OwnedChild::new(child);
    let (status, output) = tokio::time::timeout(limit, collect(&mut child, stdout))
        .await
        .map_err(|_| KeyCommandError::TimedOut(limit))??;
    if !status.success() {
        return Err(KeyCommandError::Failed(status));
    }
    let output = String::from_utf8(output).map_err(|_| KeyCommandError::NotAKey)?;
    let key = output.trim();
    if key.is_empty() {
        return Err(KeyCommandError::Empty);
    }
    if reqwest::header::HeaderValue::from_str(key).is_err() {
        return Err(KeyCommandError::NotAKey);
    }
    Ok(key.to_string())
}

/// Wait for the command to end and read what it printed.
async fn collect(
    child: &mut OwnedChild,
    mut stdout: ChildStdout,
) -> Result<(ExitStatus, Vec<u8>), KeyCommandError> {
    let mut output = Vec::new();
    let mut chunk = [0; 4096];
    let mut ended: Option<(ExitStatus, Instant)> = None;
    loop {
        let drained = ended.map_or_else(Instant::now, |(_, at)| at + DRAIN_GRACE);
        tokio::select! {
            read = stdout.read(&mut chunk) => {
                let read = read.map_err(KeyCommandError::Read)?;
                if read == 0 {
                    break;
                }
                output.extend_from_slice(&chunk[..read]);
                if output.len() > MAX_OUTPUT {
                    return Err(KeyCommandError::TooLong);
                }
            }
            status = child.wait(), if ended.is_none() => {
                ended = Some((status.map_err(KeyCommandError::Read)?, Instant::now()));
            }
            _ = tokio::time::sleep_until(drained), if ended.is_some() => break,
        }
    }
    let status = match ended {
        Some((status, _)) => status,
        None => child.wait().await.map_err(KeyCommandError::Read)?,
    };
    // What a finished command left running, such as a cache of its own, stays.
    child.disarm();
    Ok((status, output))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Vec<String> {
        ["sh", "-c", script].map(str::to_string).to_vec()
    }

    async fn output_of(script: &str) -> Result<String, KeyCommandError> {
        run(&sh(script), Path::new("/"), TIMEOUT).await
    }

    /// Whether the process is gone, or ended and only waiting to be reaped.
    fn gone(pid: &str) -> bool {
        let state = std::process::Command::new("ps")
            .args(["-o", "stat=", "-p", pid])
            .output()
            .unwrap();
        let state = String::from_utf8_lossy(&state.stdout);
        state.trim().is_empty() || state.trim().starts_with('Z')
    }

    async fn wait_for<T>(mut ready: impl FnMut() -> Option<T>) -> T {
        for _ in 0..1000 {
            if let Some(value) = ready() {
                return value;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("it never happened");
    }

    #[tokio::test]
    async fn the_key_is_the_trimmed_output() {
        let key = output_of("echo noise >&2; printf '  tok-1 \\n\\n'").await;
        assert_eq!(key.unwrap(), "tok-1");
    }

    #[tokio::test]
    async fn a_command_that_gives_no_key_says_why_without_its_output() {
        for (script, problem) in [
            ("echo secret; echo secret >&2; exit 3", "exit status: 3"),
            ("printf ' \\n'", "printed no key"),
            ("echo secret; echo more", "more than one line"),
            ("printf 'secr\\303\\251t'", "a key cannot hold"),
            ("head -c 70000 /dev/zero", "more than 64 KiB"),
            // It never ends, and is stopped at the limit on output.
            ("yes secret", "more than 64 KiB"),
        ] {
            let error = output_of(script).await.unwrap_err().to_string();
            assert!(error.contains(problem), "{script}: {error}");
            assert!(!error.contains("secret"), "{script}: {error}");
        }
        let missing = run(&["/no/such/helper".to_string()], Path::new("/"), TIMEOUT).await;
        assert!(matches!(missing, Err(KeyCommandError::Start(_))));
    }

    #[tokio::test]
    async fn it_has_no_input_and_no_terminal_and_runs_where_it_is_told() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("key"), "from-the-directory").unwrap();
        let script = "read line && exit 1; (: </dev/tty) 2>/dev/null && exit 2; cat key";
        let key = run(&sh(script), dir.path(), TIMEOUT).await;
        assert_eq!(key.unwrap(), "from-the-directory");
    }

    #[tokio::test]
    async fn timing_out_and_being_dropped_both_kill_what_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let script = sh("sleep 60 & echo $! > pid.part; mv pid.part pid; wait");
        let pid = dir.path().join("pid");
        let started = || std::fs::read_to_string(&pid).ok();

        let error = run(&script, dir.path(), Duration::from_secs(2)).await;
        assert!(matches!(error, Err(KeyCommandError::TimedOut(_))));
        let child = started().expect("it ran before the time out");
        wait_for(|| gone(child.trim()).then_some(())).await;

        std::fs::remove_file(&pid).unwrap();
        let running = {
            let (script, dir) = (script.clone(), dir.path().to_path_buf());
            tokio::spawn(async move { run(&script, &dir, TIMEOUT).await })
        };
        let child = wait_for(started).await;
        running.abort();
        wait_for(|| gone(child.trim()).then_some(())).await;
    }

    #[tokio::test]
    async fn a_process_left_behind_neither_delays_the_key_nor_is_killed() {
        let dir = tempfile::tempdir().unwrap();
        let script = sh("sleep 60 & echo $! > pid; echo tok");
        let key = run(&script, dir.path(), Duration::from_secs(20)).await;
        assert_eq!(key.unwrap(), "tok");
        let pid = std::fs::read_to_string(dir.path().join("pid")).unwrap();
        assert!(!gone(pid.trim()));
        std::process::Command::new("kill")
            .arg(pid.trim())
            .status()
            .unwrap();
    }

    #[tokio::test]
    async fn one_connection_runs_its_command_one_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let commands = KeyCommands::new(dir.path().to_path_buf());
        // The second would find the directory of the first and fail.
        let script = sh("mkdir held || exit 1; sleep 0.2; rmdir held; echo tok");
        let (first, second) =
            tokio::join!(commands.key("work", &script), commands.key("work", &script));
        assert_eq!(first.unwrap(), "tok");
        assert_eq!(second.unwrap(), "tok");
    }
}
