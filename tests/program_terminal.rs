//! The built program in a real terminal: keys, screen, exit and what is saved.
//! Everything between them has tests of its own, so few scenarios are enough.

use std::time::{Duration, Instant};

use serde_json::json;

use crate::fixture_provider::FixtureProvider;
use crate::pty::{Pty, Screen, program};

#[test]
fn a_turn_streams_is_interrupted_and_is_there_after_a_resume() {
    let root = tempfile::tempdir().unwrap();
    let provider = FixtureProvider::start();

    let first = Pty::spawn(
        program(root.path(), &provider, "", &["--new", "s1"]),
        80,
        24,
    );
    let screen = first.shows("Write a message");
    // So that the check for them at the end means something.
    assert!(screen.left_on().contains(&"?2004".into()));
    provider.reply("The first answer.");
    first.send("first question");
    first.shows("The first answer.");
    first.idle();

    let hold = provider.reply_held("Half of an answer\n\n", "never shown");
    first.send("second question");
    first.shows("Half of an answer");
    first.write("\x1b");
    first.shows("interrupted");
    first.until("hung up", |_| hold.hung_up());
    let all = first.quit();
    assert!(!all.contains("never shown"), "{all}");
    assert_eq!(all.matches("first question").count(), 1, "{all}");

    let second = Pty::spawn(
        program(root.path(), &provider, "", &["--resume", "s1"]),
        80,
        24,
    );
    let screen = second.shows("second question").text();
    let at = |text: &str| {
        screen
            .find(text)
            .unwrap_or_else(|| panic!("no {text}: {screen}"))
    };
    assert!(at("first question") < at("The first answer."));
    assert!(at("The first answer.") < at("second question"));
    assert!(!screen.contains("Half of an answer"), "{screen}");
    provider.reply("The third answer.");
    second.send("third question");
    second.shows("The third answer.");
    second.quit();

    let requests = provider.requests();
    let messages = requests.last().unwrap()["messages"].as_array().unwrap();
    let messages: Vec<(&str, &str)> = messages
        .iter()
        .skip(1)
        .map(|message| {
            (
                message["role"].as_str().unwrap(),
                message["content"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        messages,
        [
            ("user", "first question"),
            ("assistant", "The first answer."),
            ("user", "second question"),
            ("user", "third question"),
        ]
    );
    provider.check_exhausted();
}

/// About these tests, not about Mote, which has no chance to clean up here.
#[test]
fn a_scenario_that_stops_halfway_leaves_no_process_behind() {
    let root = tempfile::tempdir().unwrap();
    let provider = FixtureProvider::start();
    let mote = Pty::spawn(
        program(root.path(), &provider, "", &["--new", "s1"]),
        80,
        24,
    );
    mote.shows("Write a message");
    let command = "echo $$ > ../pid.new; mv ../pid.new ../pid; exec sleep 60";
    provider.call("shell", json!({"command": command}));
    mote.send("run it");
    let pid = root.path().join("pid");
    mote.until("ran the command", |_| pid.exists());
    let pid: i32 = std::fs::read_to_string(pid)
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    // SAFETY: signal 0 only asks whether the process exists.
    let runs = || unsafe { libc::kill(pid, 0) } == 0;
    assert!(runs());
    drop(mote);
    let start = Instant::now();
    while runs() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "{pid} still runs"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    provider.check_exhausted();
}

/// The terminal of these tests is ours, so it needs a test of its own.
#[test]
fn the_screen_breaks_and_joins_lines_as_a_terminal_does() {
    let mut screen = Screen::new(10, 4);
    screen.feed("one\r\n12345 789\r\n\x1b[48;5;8m  é漢    \x1b[0m".as_bytes());
    assert_eq!(screen.text(), "one\n12345 789\n  é漢");
    // Coloured blanks are part of a line and plain ones are not, and the
    // cursor is still behind the last letter.
    screen.resize(5, 6);
    screen.feed(b"!");
    assert_eq!(screen.text(), "one\n12345\n 789\n  é漢\n    !");
    screen.resize(10, 4);
    assert_eq!(screen.text(), "one\n12345 789\n  é漢    !");
    // Rows leave at the top, and a cleared row is no longer part of a line.
    screen.resize(5, 3);
    assert_eq!(screen.all(), "one\n12345\n 789\n  é漢\n    !");
    screen.feed(b"\r\x1b[2K\x1b[1A\x1b[2Kx");
    assert_eq!(screen.text(), " 789\nx");

    // Bytes arrive in any pieces.
    for byte in "\r\x1b[2K漢\x1b[?2004h\x1b[>5u".bytes() {
        screen.feed(&[byte]);
    }
    assert_eq!(screen.text(), " 789\n漢");
    assert_eq!(screen.left_on(), ["?2004", "keyboard protocol"]);
    assert!(screen.unknown.is_empty());
    screen.feed(b"\x1b[5L");
    assert_eq!(screen.unknown, ["ESC [ 5L"]);
}
