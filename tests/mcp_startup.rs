//! Startup with `--mcp` servers, run through the real `mote` binary.
//!
//! Servers are the shared POSIX-sh fake in `tests/support/mcp_stdio.sh`.
//! A turn is answered by a fixture provider on loopback; no model is called. Each test runs under a scratch HOME/XDG tree and kills every
//! process it started, also when it fails.

use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use tempfile::TempDir;

use crate::fixture_provider;
use fixture_provider::{FixtureProvider, SELECT};

const SCRIPT: &str = include_str!("support/mcp_stdio.sh");

/// Kills the Mote child and any server process group it was given,
/// so a failing test never leaves a process behind.
struct Cleanup {
    mote: Option<Child>,
    servers: Vec<i32>,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Some(child) = self.mote.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
        for pid in &self.servers {
            // SAFETY: signals only processes this test started (their
            // pids come from the fake's pid file).
            unsafe {
                libc::kill(-*pid, libc::SIGKILL);
            }
        }
    }
}

/// A scratch directory holding the fake server script; removed when
/// the test ends.
fn scratch(name: &str) -> TempDir {
    let dir = tempfile::Builder::new()
        .prefix(&format!("mcp-startup-{name}-"))
        .tempdir()
        .unwrap();
    std::fs::write(dir.path().join("mcp_stdio.sh"), SCRIPT).unwrap();
    dir
}

/// A `--mcp` value for a server running the shared fake in `mode`.
/// `pid_file` (optional) receives the server's process id.
fn mcp_arg(dir: &Path, name: &str, mode: &str, pid_file: Option<&Path>) -> String {
    let mut argv = vec![
        "/bin/sh".to_string(),
        dir.join("mcp_stdio.sh").display().to_string(),
        dir.join(format!("{name}.calls")).display().to_string(),
        mode.to_string(),
    ];
    if let Some(pid_file) = pid_file {
        argv.push(pid_file.display().to_string());
    }
    format!("{name}={}", serde_json::to_string(&argv).unwrap())
}

fn spawn_mote(dir: &Path, args: &[String]) -> Child {
    let home = dir.join("home");
    for sub in ["cfg", "data", "cache", "work"] {
        std::fs::create_dir_all(home.join(sub)).unwrap();
    }
    Command::new(env!("CARGO_BIN_EXE_mote"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("cfg"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .arg("--dir")
        .arg(home.join("work"))
        .arg("--store")
        .arg(dir.join("store"))
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

/// Stdout and stderr of a finished child, read from its pipes.
fn output_of(child: &mut Child) -> (String, String) {
    use std::io::Read;
    let mut stdout = String::new();
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stdout.take() {
        let _ = pipe.read_to_string(&mut stdout);
    }
    if let Some(mut pipe) = child.stderr.take() {
        let _ = pipe.read_to_string(&mut stderr);
    }
    (stdout, stderr)
}

/// Wait for the child to exit, up to `deadline`.
fn wait_for_exit(child: &mut Child, deadline: Duration) -> Option<ExitStatus> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return Some(status);
        }
        if started.elapsed() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Whether `pid` is running, zombies excluded.
fn pid_alive(pid: i32) -> bool {
    // SAFETY: `kill` takes no pointers, and signal 0 only asks about `pid`.
    if unsafe { libc::kill(pid, 0) } != 0 {
        return false;
    }
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    !String::from_utf8_lossy(&out.stdout).trim().starts_with('Z')
}

fn read_pid(path: &Path, deadline: Duration) -> Option<i32> {
    let started = Instant::now();
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse::<i32>()
        {
            return Some(pid);
        }
        if started.elapsed() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn broken_mcp_servers_are_reported_and_mote_still_runs() {
    let dir = scratch("broken");
    let provider = FixtureProvider::start();
    provider.connect(&dir.path().join("home/cfg"));
    provider.reply("turn answered");
    let args: Vec<String> = [
        "--headless",
        "--prompt",
        "hello",
        "--mcp",
        "missing=[\"/nonexistent/mote-mcp-missing\"]",
        "--mcp",
        &mcp_arg(dir.path(), "exits", "exit-on-init", None),
        "--mcp",
        &mcp_arg(dir.path(), "good", "ok", None),
    ]
    .iter()
    .chain(&SELECT)
    .map(|arg| arg.to_string())
    .collect();
    let mut guard = Cleanup {
        mote: Some(spawn_mote(dir.path(), &args)),
        servers: Vec::new(),
    };
    let child = guard.mote.as_mut().unwrap();
    let status = wait_for_exit(child, Duration::from_secs(60)).expect("mote did not finish");
    let (stdout, stderr) = output_of(child);
    assert!(status.success(), "exit {status:?}: {stderr}");
    assert!(
        stderr.contains(
            "mote: skipped: failed to start mcp server \"missing\" command \"/nonexistent/mote-mcp-missing\""
        ),
        "{stderr}"
    );
    assert!(
        stderr.contains("mote: skipped: mcp server \"exits\""),
        "{stderr}"
    );
    assert!(!stderr.contains("Invalid("), "{stderr}");
    assert!(stdout.contains("turn answered"), "{stdout}");
    provider.check_exhausted();
}

/// Startup waiting on a silent server is interrupted by `signal`: Mote
/// exits with an error and the server process does not survive it.
fn interrupted_startup_leaves_no_server(name: &str, signal: libc::c_int) {
    let dir = scratch(name);
    let pid_file = dir.path().join("server.pid");
    let args: Vec<String> = [
        "--headless",
        "--mcp",
        &mcp_arg(dir.path(), "silent", "silent", Some(&pid_file)),
    ]
    .iter()
    .map(|arg| arg.to_string())
    .collect();
    let mut guard = Cleanup {
        mote: Some(spawn_mote(dir.path(), &args)),
        servers: Vec::new(),
    };
    let server = read_pid(&pid_file, Duration::from_secs(20)).expect("server never started");
    guard.servers.push(server);
    let mote_pid = guard.mote.as_ref().unwrap().id() as i32;
    // SAFETY: `kill` takes no pointers.
    assert_eq!(unsafe { libc::kill(mote_pid, signal) }, 0);

    let child = guard.mote.as_mut().unwrap();
    let status = wait_for_exit(child, Duration::from_secs(10)).expect("mote kept discovering");
    let (_, stderr) = output_of(child);
    assert!(!status.success(), "{status:?}");
    assert!(
        stderr.contains("interrupted while starting mcp servers"),
        "{stderr}"
    );
    let started = Instant::now();
    while pid_alive(server) && started.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(!pid_alive(server), "server {server} survived mote");
}

#[test]
fn sigterm_during_mcp_startup_stops_mote_and_the_server() {
    interrupted_startup_leaves_no_server("sigterm", libc::SIGTERM);
}

#[test]
fn ctrl_c_during_mcp_startup_stops_mote_and_the_server() {
    interrupted_startup_leaves_no_server("sigint", libc::SIGINT);
}
