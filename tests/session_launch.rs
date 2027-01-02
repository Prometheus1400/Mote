//! `--continue` and `--resume` through the built program, with a fixture
//! provider on loopback and the bundled SQLite store.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::symlink;
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;
use tempfile::TempDir;

use crate::fixture_provider;
use crate::listener::Listener;
use fixture_provider::{FixtureProvider, SELECT};

const DEFAULT_DATABASE: &str = "home/data/mote/sessions/sessions.sqlite3";

/// Run one prompt with the fixture's model, which answers once.
fn turn(provider: &FixtureProvider, root: &Path, dir: &str, args: &[&str]) -> Output {
    provider.connect(&root.join("home/cfg"));
    provider.reply("answer");
    mote(root, dir, &[args, &SELECT].concat())
}

/// Run headless in `<root>/<dir>`. The environment holds no credentials and
/// the home is empty, so nothing is connected unless a test connects it.
fn mote(root: &Path, dir: &str, args: &[&str]) -> Output {
    let mut command = command(root, dir, args);
    command.stdin(Stdio::null()).output().unwrap()
}

fn command(root: &Path, dir: &str, args: &[&str]) -> Command {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut command = Command::new(env!("CARGO_BIN_EXE_mote"));
    command
        .current_dir(root)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("cfg"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .arg("--headless")
        .arg("--dir")
        .arg(root.join(dir))
        .args(args);
    command
}

/// A headless Mote that a test signals.
struct Running(Child);

impl Running {
    fn start(root: &Path, args: &[&str]) -> Running {
        let mut command = command(root, "a", &[args, &SELECT].concat());
        let pipes = command.stdin(Stdio::piped()).stderr(Stdio::piped());
        Running(pipes.stdout(Stdio::null()).spawn().unwrap())
    }

    /// Ask it to stop. Returns its exit status and the rest of what it says.
    fn terminate(mut self) -> (Option<i32>, String) {
        // SAFETY: signals the child this test started and has not waited for.
        assert_eq!(unsafe { libc::kill(self.0.id() as i32, libc::SIGTERM) }, 0);
        until("the end of Mote", || self.0.try_wait().unwrap().is_some());
        let mut said = String::new();
        let mut stderr = self.0.stderr.take().unwrap();
        stderr.read_to_string(&mut said).unwrap();
        (self.0.wait().unwrap().code(), said)
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(10), "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The session a successful run used, from its startup line.
fn session(output: &Output) -> String {
    let all = text(&output.stdout) + &text(&output.stderr);
    assert!(output.status.success(), "{all}");
    let (_, rest) = all.split_once("mote: session ").expect("session line");
    rest.split_whitespace().next().unwrap().to_string()
}

/// A database from before sessions had times is refused in one plain line.
#[test]
fn an_older_database_is_refused_without_a_traceback() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    std::fs::create_dir_all(root.join("store")).unwrap();
    rusqlite::Connection::open(root.join("store/sessions.sqlite3"))
        .unwrap()
        .execute_batch("CREATE TABLE sessions(id TEXT PRIMARY KEY); PRAGMA user_version=1")
        .unwrap();
    let refused = error(&mote(root, "a", &["--store", "store"]));
    assert!(refused.contains("made by an older Mote"), "{refused}");
    assert!(!refused.contains("traceback"), "{refused}");
}

fn error(output: &Output) -> String {
    assert!(!output.status.success(), "{}", text(&output.stdout));
    text(&output.stderr)
}

#[test]
fn continue_opens_the_last_used_session_of_the_directory() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let work = "one/work";
    let none = error(&mote(root, work, &["--continue"]));
    assert!(none.contains("no saved session for"), "{none}");

    let provider = FixtureProvider::start();
    turn(
        &provider,
        root,
        work,
        &["--new", "older", "--prompt", "one"],
    );
    turn(
        &provider,
        root,
        work,
        &["--new", "newer", "--prompt", "two"],
    );
    turn(
        &provider,
        root,
        "two/work",
        &["--new", "elsewhere", "--prompt", "three"],
    );
    // Opened but never used, like every launch that is closed again.
    mote(root, work, &["--new", "unused"]);
    symlink(work, root.join("alias")).unwrap();
    let continued = turn(&provider, root, "alias", &["-c", "--prompt", "x"]);
    assert_eq!(session(&continued), "newer");
    turn(
        &provider,
        root,
        work,
        &["--session", "older", "--prompt", "again"],
    );
    assert_eq!(session(&mote(root, work, &["--continue"])), "older");
    assert_eq!(
        session(&mote(root, "two/work", &["--continue"])),
        "elsewhere"
    );
    provider.check_exhausted();
}

#[test]
fn resume_takes_an_id_or_name_and_needs_one_without_a_terminal() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let provider = FixtureProvider::start();
    session(&turn(
        &provider,
        root,
        "a",
        &["--new", "s1", "--prompt", "one"],
    ));
    assert_eq!(session(&mote(root, "b", &["--resume", "s1"])), "s1");
    // An ID alone finds this session from the original process working directory.
    let output = mote(root, ".", &["--session", "s1", "--json"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    let ready: serde_json::Value = serde_json::from_str(stdout.lines().next().unwrap()).unwrap();
    assert_eq!(ready["ready"]["session"], "s1");
    assert_eq!(
        ready["ready"]["directory"],
        json!(root.join("a").canonicalize().unwrap())
    );
    let taken = error(&mote(root, "b", &["--new", "s1"]));
    assert!(
        taken.contains("UNIQUE") || taken.contains("exists"),
        "{taken}"
    );
    let missing = error(&mote(root, "a", &["-r", "s2"]));
    assert!(missing.contains("no saved session has the ID or name"));
    let bare = error(&mote(root, "a", &["--resume"]));
    assert!(bare.contains("--resume needs a session ID or name"));
    for other in [["--session", "s1"], ["--new", "s3"]] {
        for flag in [&["--continue"][..], &["--resume", "s1"][..]] {
            error(&mote(root, "a", &[flag, &other[..]].concat()));
        }
    }
    error(&mote(root, "a", &["--continue", "--resume", "s1"]));
}

#[test]
fn opening_mote_without_a_prompt_saves_no_session() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let count = || -> i64 {
        rusqlite::Connection::open(root.join(DEFAULT_DATABASE))
            .unwrap()
            .query_row("SELECT count(*) FROM sessions", [], |row| row.get(0))
            .unwrap()
    };
    let opened = session(&mote(root, "a", &[]));
    assert_eq!(count(), 0, "{opened}");
    let provider = FixtureProvider::start();
    let used = session(&turn(&provider, root, "a", &["--prompt", "one"]));
    assert_eq!(count(), 1);
    assert_eq!(session(&mote(root, "a", &["--continue"])), used);
    let taken = error(&mote(root, "a", &["--new", &used]));
    assert!(
        taken.contains("UNIQUE") || taken.contains("exists"),
        "{taken}"
    );
}

/// With nothing connected a prompt fails and saves nothing, while everything
/// that needs no model still works.
#[test]
fn a_prompt_without_a_model_fails_and_saves_nothing() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let provider = FixtureProvider::start();
    session(&turn(
        &provider,
        root,
        "a",
        &["--new", "s1", "--prompt", "one"],
    ));
    std::fs::remove_file(root.join("home/cfg/mote/connections.json")).unwrap();
    let database = rusqlite::Connection::open(root.join(DEFAULT_DATABASE)).unwrap();
    let count = |table: &str| -> i64 {
        database
            .query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                row.get(0)
            })
            .unwrap()
    };
    let (sessions, records) = (count("sessions"), count("records"));

    for args in [
        &["--prompt", "two"][..],
        &["--session", "s1", "--prompt", "two"],
        &["--session", "s1", "--invoke", "compact"],
    ] {
        let output = mote(root, "a", args);
        let refused = error(&output);
        assert!(
            refused.contains("no model is connected"),
            "{args:?} {refused}"
        );
        assert!(refused.contains("/login"), "{args:?} {refused}");
        assert!(output.stdout.is_empty(), "{}", text(&output.stdout));
    }
    assert_eq!((count("sessions"), count("records")), (sessions, records));

    for args in [&["--continue"][..], &["--resume", "s1"]] {
        assert_eq!(session(&mote(root, "a", args)), "s1");
    }
    provider.check_exhausted();
}

/// Commands run in groups of their own, so no signal to Mote reaches them.
#[test]
fn a_terminated_prompt_stops_its_command_and_is_saved() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let provider = FixtureProvider::start();
    provider.connect(&root.join("home/cfg"));
    let command = "echo $$ > ../pid.new; mv ../pid.new ../pid; exec sleep 60";
    provider.call("shell", &json!({ "command": command }));
    let running = Running::start(root, &["--new", "s1", "--prompt", "run it"]);
    let pid = root.join("pid");
    until("the command", || pid.exists());
    let pid: i32 = std::fs::read_to_string(pid)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let (code, said) = running.terminate();
    // SAFETY: the command this test started. Signal 0 only asks for it.
    let kill = |signal| unsafe { libc::kill(pid, signal) } == 0;
    let start = Instant::now();
    while kill(0) {
        if start.elapsed() > Duration::from_secs(10) {
            kill(libc::SIGKILL);
            panic!("{pid} still runs");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("mote: stopped"), "{said}");

    // The next prompt goes on from the prompt, its call and how that ended.
    let next = turn(
        &provider,
        root,
        "a",
        &["--session", "s1", "--prompt", "go on"],
    );
    session(&next);
    let requests = provider.requests();
    let messages = requests.last().unwrap()["messages"].as_array().unwrap();
    let roles: Vec<_> = messages
        .iter()
        .skip(1)
        .map(|message| message["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["user", "assistant", "tool", "user"], "{messages:?}");
    provider.check_exhausted();
}

#[test]
fn prompts_from_stdin_run_in_order_and_waiting_for_one_can_be_stopped() {
    let temp = TempDir::new().unwrap();
    let root = temp.path();
    let provider = FixtureProvider::start();
    provider.connect(&root.join("home/cfg"));
    let mut running = Running::start(root, &[]);
    provider.reply("one");
    provider.reply("two");
    let stdin = running.0.stdin.as_mut().unwrap();
    stdin.write_all(b"first\n\n  second\n").unwrap();
    until("both prompts", || provider.asked().len() == 2);
    assert_eq!(provider.asked(), ["first", "second"]);
    let (code, said) = running.terminate();
    assert_eq!(code, Some(1), "{said}");
    assert!(said.contains("mote: stopped"), "{said}");

    // Nothing after `/quit` runs.
    provider.reply("three");
    let mut running = Running::start(root, &[]);
    let stdin = running.0.stdin.as_mut().unwrap();
    stdin.write_all(b"third\n/quit\nfourth\n").unwrap();
    assert!(running.0.wait().unwrap().success());
    assert_eq!(provider.asked(), ["first", "second", "third"]);
    provider.check_exhausted();
}

/// Drops `value` on another thread, and fails if that does not return.
fn drop_within_limit<T: Send + 'static>(value: T) {
    let (done, dropped) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(value);
        let _ = done.send(());
    });
    dropped
        .recv_timeout(Duration::from_secs(10))
        .expect("dropping the fixture hung");
}

#[test]
fn dropping_an_idle_listener_ends_its_thread() {
    // The accept thread owns the handler and the socket. A port cannot be
    // probed for this, because another test may be given it next.
    let held = Arc::new(());
    let in_handler = Arc::clone(&held);
    let listener = Listener::start(move |_, _| {
        let _keep = &in_handler;
    });
    drop_within_limit(listener);
    assert_eq!(Arc::strong_count(&held), 1, "the handler is gone");
}

#[test]
fn dropping_a_fixture_ends_a_held_reply() {
    let provider = FixtureProvider::start();
    let address = provider.addr();
    provider.reply_held("Half of", "the rest");
    let mut client = TcpStream::connect(address).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let body = json!({"model": "m", "messages": [{"role": "user", "content": "hi"}]}).to_string();
    write!(
        client,
        "POST /v1/chat/completions HTTP/1.1\r\ncontent-length: {}\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    // The first half of the reply is out, and the rest waits for a release.
    let mut received = Vec::new();
    let mut chunk = [0; 1024];
    while !text(&received).contains("Half of") {
        let read = client.read(&mut chunk).expect("the first half");
        assert!(read > 0, "the reply ended before its first half");
        received.extend_from_slice(&chunk[..read]);
    }
    drop_within_limit(provider);
    // The connection ends, and the rest is never sent.
    client
        .read_to_end(&mut received)
        .expect("the connection ends");
    assert!(!text(&received).contains("the rest"), "{}", text(&received));
}
