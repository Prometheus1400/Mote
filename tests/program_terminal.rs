//! The built program in a real terminal: keys, screen, exit and what is saved.
//! Everything between them has tests of its own, so few scenarios are enough.

use std::io::Write as _;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::fixture_provider::FixtureProvider;
use crate::program::{Plugins, Program};
use crate::pty::Screen;

#[test]
fn a_turn_streams_is_interrupted_and_is_there_after_a_resume() {
    let root = tempfile::tempdir().unwrap();
    let provider = FixtureProvider::start();

    let first = Program::launch(
        root.path(),
        &provider,
        Plugins::default(),
        &["--new", "s1"],
        (80, 24),
    );
    // So that the check for them at the end means something.
    assert!(first.view().left_on.contains(&"2004".into()));
    provider.reply("The first answer.");
    first.send("first question");
    first.shows("The first answer.");
    first.idle();

    let hold = provider.reply_held("Half of an answer\n\n", "never shown");
    first.send("second question");
    first.shows("Half of an answer");
    first.press("escape");
    first.shows("interrupted");
    first.until("hung up", |_| hold.hung_up());
    let all = first.quit();
    assert!(!all.contains("never shown"), "{all}");
    assert_eq!(all.matches("first question").count(), 1, "{all}");

    let second = Program::launch(
        root.path(),
        &provider,
        Plugins::default(),
        &["--resume", "s1"],
        (80, 24),
    );
    let screen = second.shows("second question");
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

/// With a plugin loaded, keys pass it before Mote acts on them: one that it
/// takes still withdraws "again to exit", and the Enter that sends `/quit` a
/// second time does not.
#[test]
fn leaving_asks_twice_when_a_plugin_is_offered_the_keys_first() {
    let root = tempfile::tempdir().unwrap();
    let provider = FixtureProvider::start();
    let own = r#"{ name = "test.up", setup = function()
        mote.ui.register_action("nothing", function() end,
            { scope = "global", shortcut = "up" })
    end },"#;
    let plugins = Plugins {
        own,
        ..Plugins::default()
    };
    let mut mote = Program::launch(root.path(), &provider, plugins, &["--new", "s1"], (80, 24));
    mote.idle();
    mote.press("ctrl+c");
    mote.shows("Press Ctrl+C again to exit");
    mote.press("up");
    mote.press("ctrl+c");
    // It took the press as a first one, so it is still there to read this.
    mote.write("still here");
    mote.shows("still here");
    mote.press("ctrl+c");

    let hold = provider.reply_held("Half of an answer\n\n", "never shown");
    mote.send("a question");
    mote.shows("Half of an answer");
    mote.write("\x1b[200~for later\x1b[201~");
    // Alt+Enter queues it, and stopping the turn pauses the queue.
    mote.write("\x1b\r");
    mote.shows("↳ 1. for later");
    mote.press("escape");
    mote.shows("paused");
    mote.until("hung up", |_| hold.hung_up());
    mote.idle();

    mote.write("/quit");
    mote.press("enter");
    mote.shows("1 queued message will be lost");
    mote.press("enter");
    assert!(mote.exit().success());
    provider.check_exhausted();
}

/// The answer comes while nothing else happens, so it must wake the terminal.
#[test]
fn an_idle_terminal_says_that_there_is_a_new_release() {
    let root = tempfile::tempdir().unwrap();
    let provider = FixtureProvider::start();
    let github = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let releases = format!("http://{}/releases", github.local_addr().unwrap());
    let mote = Program::launch_with(
        root.path(),
        &provider,
        Plugins::default(),
        &["--new", "s1"],
        (80, 24),
        &[("MOTE_RELEASES", &releases)],
    );
    let (mut stream, _) = github.accept().unwrap();
    mote.idle();
    std::thread::sleep(Duration::from_millis(300));
    assert!(!mote.all().contains("is available"));
    stream
        .write_all(
            b"HTTP/1.1 302 Found\r\nLocation: https://example.invalid/releases/tag/v999.0.0\r\n\
              Content-Length: 0\r\nConnection: close\r\n\r\n",
        )
        .unwrap();
    mote.shows("Mote 999.0.0 is available · run `mote update`");
    mote.quit();
}

#[test]
fn long_output_is_in_the_scrollback_once_after_a_resize_and_a_reload() {
    let root = tempfile::tempdir().unwrap();
    let provider = FixtureProvider::start();
    let mote = Program::launch(
        root.path(),
        &provider,
        Plugins::default(),
        &["--new", "s1"],
        (80, 24),
    );
    let rows: Vec<String> = (1..=60)
        .map(|row| format!("- row {row} of an answer that a narrow terminal breaks"))
        .collect();
    provider.reply(&rows.join("\n"));
    mote.send("a long one");
    mote.shows("row 60 of");
    mote.idle();
    let once = |when: &str| {
        let all = mote.all();
        for text in (1..=60)
            .map(|row| format!("row {row} of"))
            .chain(["a long one".into()])
        {
            assert_eq!(all.matches(&text).count(), 1, "{text} {when}:\n{all}");
        }
    };
    once("after the answer");
    mote.resize(40, 12);
    // Mote's own break is after a word, the terminal's is not.
    mote.until("drew the answer again", |view| {
        view.text.contains("\n   terminal breaks") || view.text.contains("\n  terminal breaks")
    });
    once("after a resize");
    mote.send("/reload");
    mote.shows("reloaded");
    once("after a reload");
    mote.quit();
    provider.check_exhausted();
}

#[test]
fn mcp_picker_filters_servers_and_approves_the_reviewed_entry() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let provider = FixtureProvider::start();
    let work = dir.join("work");
    std::fs::create_dir(&work).unwrap();
    let script = dir.join("mcp_stdio.sh");
    std::fs::write(&script, include_str!("support/mcp_stdio.sh")).unwrap();
    let mut servers = serde_json::Map::new();
    for number in 0..24 {
        servers.insert(
            format!("disabled-{number:02}"),
            json!({"command": "/bin/false", "enabled": false}),
        );
    }
    servers.insert(
        "docs".into(),
        json!({
            "command": "/bin/sh",
            "args": [script, dir.join("calls"), "ok"]
        }),
    );
    std::fs::write(
        work.join(".mcp.json"),
        json!({"mcpServers": servers}).to_string(),
    )
    .unwrap();

    let mote = Program::launch(
        dir,
        &provider,
        Plugins::default(),
        &["--new", "s1"],
        (80, 24),
    );
    mote.send("/mcp");
    let screen = mote.shows("Needs approval");
    assert!(screen.contains("MCP servers"), "{screen}");
    assert!(
        screen.contains("disabled-00") && !screen.contains("disabled-23"),
        "{screen}"
    );

    mote.write("docs");
    mote.until("filtered server list", |view| {
        view.text.contains("filter> docs") && !view.text.contains("disabled-00")
    });
    mote.press("enter");
    let screen = mote.shows("Approve and connect");
    assert!(screen.contains("mcp_stdio.sh"), "{screen}");
    assert!(!screen.contains("filter>"), "{screen}");

    mote.press("escape");
    mote.shows("filter> docs");
    mote.resize(56, 16);
    mote.shows("filter> docs");
    mote.press("enter");
    mote.shows("Approve and connect");
    mote.press("enter");
    mote.until("connected server in the picker", |view| {
        view.text.contains("filter> docs") && view.text.contains("Connected · 1 tool")
    });
    mote.press("enter");
    mote.shows("Reconnect");
    mote.press("down");
    mote.press("down");
    mote.shows("get_issue");

    mote.press("escape");
    mote.shows("filter> docs");
    mote.press("escape");
    mote.shows("Write a message");
    mote.send("/mcp disable docs");
    mote.shows("docs: disabled");
    let all = mote.quit();
    assert!(!all.contains("MCP servers"), "{all}");
    provider.check_exhausted();
}

/// An `--mcp` value for the fake server `docs`, which lists its tools once
/// `calls.go` is there, and writes its process id to `server.pid`.
fn gated_server(dir: &Path) -> String {
    let script = dir.join("mcp_stdio.sh");
    std::fs::write(&script, include_str!("support/mcp_stdio.sh")).unwrap();
    let argv = json!([
        "/bin/sh",
        script,
        dir.join("calls"),
        "gated",
        dir.join("server.pid")
    ]);
    format!("docs={argv}")
}

#[test]
fn a_prompt_sent_while_an_mcp_server_connects_waits_for_its_tools() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let provider = FixtureProvider::start();
    let server = gated_server(dir);
    // Takes input although the server has not answered.
    let mote = Program::launch(
        dir,
        &provider,
        Plugins::default(),
        &["--new", "s1", "--mcp", &server],
        (80, 24),
    );
    mote.send("/mcp");
    mote.shows("Connecting…");
    mote.press("escape");
    mote.shows("Write a message");

    provider.reply("The answer.");
    mote.send("a question");
    mote.until("started the turn", |view| !view.text.contains("[idle]"));
    assert!(provider.requests().is_empty());
    std::fs::write(dir.join("calls.go"), "").unwrap();
    mote.shows("The answer.");
    let requests = provider.requests();
    assert!(
        requests[0]["tools"].to_string().contains("- docs (1 tool)"),
        "{}",
        requests[0]["tools"]
    );
    mote.quit();
    provider.check_exhausted();
}

#[test]
fn the_mcp_picker_shows_a_server_connect_and_quitting_stops_one_that_has_not() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    let provider = FixtureProvider::start();
    let server = gated_server(dir);
    let missing = r#"gone=["/nonexistent/mote-mcp-missing"]"#;
    let args = ["--new", "s1", "--mcp", server.as_str(), "--mcp", missing];
    let mote = Program::launch(dir, &provider, Plugins::default(), &args, (80, 24));
    mote.send("/mcp");
    mote.shows("Connecting…");
    std::fs::write(dir.join("calls.go"), "").unwrap();
    // Without being opened again.
    mote.shows("Connected · 1 tool");
    mote.press("escape");
    // Told once no server is connecting.
    mote.shows("skipped: failed to start");
    mote.quit();

    std::fs::remove_file(dir.join("calls.go")).unwrap();
    std::fs::remove_file(dir.join("server.pid")).unwrap();
    let mote = Program::launch(
        dir,
        &provider,
        Plugins::default(),
        &["--new", "s2", "--mcp", &server],
        (80, 24),
    );
    let started = Instant::now();
    let pid: i32 = loop {
        if let Some(pid) = std::fs::read_to_string(dir.join("server.pid"))
            .ok()
            .and_then(|text| text.trim().parse().ok())
        {
            break pid;
        }
        assert!(started.elapsed() < Duration::from_secs(5), "no server");
        std::thread::sleep(Duration::from_millis(5));
    };
    mote.quit();
    // SAFETY: signal 0 only asks whether the process is there.
    let running = || unsafe { libc::kill(pid, 0) } == 0;
    let quit = Instant::now();
    while running() && quit.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!running(), "server {pid} survived mote");
}

/// About these tests, not about Mote, which has no chance to clean up here.
#[test]
fn a_scenario_that_stops_halfway_leaves_no_process_behind() {
    let root = tempfile::tempdir().unwrap();
    let provider = FixtureProvider::start();
    let mote = Program::launch(
        root.path(),
        &provider,
        Plugins::default(),
        &["--new", "s1"],
        (80, 24),
    );
    let pid = run_command(root.path(), &provider, &mote);
    assert!(runs(pid));
    drop(mote);
    until_gone(pid);
    provider.check_exhausted();
}

/// Let the model run a command that takes a minute. Returns its process.
fn run_command(root: &Path, provider: &FixtureProvider, mote: &Program) -> i32 {
    let command = "echo $$ > ../pid.new; mv ../pid.new ../pid; exec sleep 60";
    provider.call("shell", &json!({"command": command}));
    mote.send("run it");
    let pid = root.join("pid");
    mote.until("ran the command", |_| pid.exists());
    let pid = std::fs::read_to_string(pid).unwrap();
    pid.trim().parse().unwrap()
}

fn runs(pid: i32) -> bool {
    // SAFETY: signal 0 only asks whether the process exists.
    unsafe { libc::kill(pid, 0) == 0 }
}

fn until_gone(pid: i32) {
    let start = Instant::now();
    while runs(pid) {
        if start.elapsed() > Duration::from_secs(10) {
            // SAFETY: the command this test started, which must not outlive it.
            unsafe { libc::kill(pid, libc::SIGKILL) };
            panic!("{pid} still runs");
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Mote runs commands in groups of their own, so no signal to Mote reaches
/// them.
#[test]
fn a_terminated_mote_stops_its_command_and_resets_the_terminal() {
    let root = tempfile::tempdir().unwrap();
    let provider = FixtureProvider::start();
    let plugins = Plugins::default;
    let mut mote = Program::launch(
        root.path(),
        &provider,
        plugins(),
        &["--new", "s1"],
        (80, 24),
    );
    let pid = run_command(root.path(), &provider, &mote);
    mote.signal(libc::SIGTERM);
    let status = mote.exit();
    until_gone(pid);
    assert_eq!(status.code(), Some(1), "{status}");
    mote.until("reset the terminal", |view| view.left_on.is_empty());
    mote.shows("mote: stopped");

    // The turn was saved as interrupted, so nothing runs after a resume.
    let resume = ["--resume", "s1"];
    let mote = Program::launch(root.path(), &provider, plugins(), &resume, (80, 24));
    mote.shows("run it");
    mote.quit();
    provider.check_exhausted();
}

#[test]
fn closing_the_terminal_stops_the_command() {
    let root = tempfile::tempdir().unwrap();
    let provider = FixtureProvider::start();
    let mut mote = Program::launch(
        root.path(),
        &provider,
        Plugins::default(),
        &["--new", "s1"],
        (80, 24),
    );
    let pid = run_command(root.path(), &provider, &mote);
    mote.close_terminal();
    // The shell in a terminal passes the signal on, so it comes twice.
    mote.signal(libc::SIGHUP);
    let status = mote.exit();
    until_gone(pid);
    // Not ended by the signal, which would leave the turn unsaved.
    assert!(status.code().is_some(), "{status}");
    provider.check_exhausted();
}

/// Rex keeps no record of what a program sends, so there its indicator is
/// checked by eye.
#[test]
fn a_terminal_that_knows_program_status_is_told_and_an_old_vte_is_not() {
    for (vte, told) in [("7600", true), ("5300", false)] {
        let root = tempfile::tempdir().unwrap();
        let provider = FixtureProvider::start();
        let mut mote = Program::launch_with(
            root.path(),
            &provider,
            Plugins::default(),
            &["--new", "s1"],
            (80, 24),
            &[("MOTE_UPDATE_CHECK", "off"), ("VTE_VERSION", vte)],
        );
        if mote.statuses().is_none() {
            return;
        }
        provider.reply("The answer.");
        mote.send("question");
        mote.shows("The answer.");
        mote.idle();
        mote.press("ctrl+c");
        mote.press("ctrl+c");
        assert!(mote.exit().success());
        mote.until("reset the terminal", |view| view.left_on.is_empty());

        let want: &[&str] = &[
            "state=idle:app=mote",
            "state=working:app=mote",
            "state=done:app=mote",
            // Ctrl+C is a key, which says that the result was seen.
            "state=idle:app=mote",
            "state=clear",
        ];
        let want = if told { want } else { &[] };
        mote.until("reported", |_| mote.statuses().unwrap().len() >= want.len());
        assert_eq!(mote.statuses().unwrap(), want, "VTE {vte}");
    }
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
    assert_eq!(screen.left_on(), ["2004", "keyboard protocol"]);
    assert!(screen.unknown.is_empty());
    screen.feed(b"\x1b[5L");
    assert_eq!(screen.unknown, ["ESC [ 5L"]);
}
