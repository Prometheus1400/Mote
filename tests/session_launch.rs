//! `--continue` and `--resume` through the built program, with a fixture
//! provider on loopback and the bundled SQLite store.

use std::path::Path;
use std::process::{Command, Output, Stdio};

use tempfile::TempDir;

#[path = "support/fixture_provider.rs"]
mod fixture_provider;
use fixture_provider::{FixtureProvider, SELECT};

/// Run one prompt with the fixture's model, which answers once.
fn turn(provider: &FixtureProvider, root: &Path, dir: &str, args: &[&str]) -> Output {
    provider.connect(&root.join("home/cfg"));
    provider.reply("answer");
    mote(root, dir, &[args, &SELECT].concat())
}

/// Run headless in `<root>/<dir>`. The environment holds no credentials and
/// the home is empty, so nothing is connected unless a test connects it.
fn mote(root: &Path, dir: &str, args: &[&str]) -> Output {
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    Command::new(env!("CARGO_BIN_EXE_mote"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join("cfg"))
        .env("XDG_DATA_HOME", home.join("data"))
        .env("XDG_CACHE_HOME", home.join("cache"))
        .arg("--headless")
        .arg("--dir")
        .arg(root.join(dir))
        .arg("--store")
        .arg(root.join("store"))
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap()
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
    let refused = error(&mote(root, "a", &[]));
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
    let none = error(&mote(root, "a", &["--continue"]));
    assert!(none.contains("no saved session for"), "{none}");

    let provider = FixtureProvider::start();
    turn(&provider, root, "a", &["--new", "older", "--prompt", "one"]);
    turn(&provider, root, "a", &["--new", "newer", "--prompt", "two"]);
    turn(
        &provider,
        root,
        "b",
        &["--new", "elsewhere", "--prompt", "three"],
    );
    // Opened but never used, like every launch that is closed again.
    mote(root, "a", &["--new", "unused"]);
    let continued = turn(&provider, root, "a", &["-c", "--prompt", "x"]);
    assert_eq!(session(&continued), "newer");
    turn(
        &provider,
        root,
        "a",
        &["--session", "older", "--prompt", "again"],
    );
    assert_eq!(session(&mote(root, "a", &["--continue"])), "older");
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
        rusqlite::Connection::open(root.join("store/sessions.sqlite3"))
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
    let database = rusqlite::Connection::open(root.join("store/sessions.sqlite3")).unwrap();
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
