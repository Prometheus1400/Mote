//! `mote.processes` and `mote.dock` together, in a real session with a
//! scripted model and real shell commands.

use std::time::Duration;

use mote::contracts::{Fault, Status};
use mote::terminal::frontend::TerminalCore;
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::frontend::ui::UiBridge;
use mote::terminal::{InputEvent, SessionPort};
use serde_json::json;

#[path = "support/plugin_session.rs"]
mod plugin_session;
use plugin_session::Session;

async fn open(processes: &str, dock: &str) -> Session {
    let plugins =
        format!("{{ 'mote.processes', opts = {processes} }}, {{ 'mote.dock', opts = {dock} }}");
    Session::open(&plugins, |_, headless| headless).await
}

/// A command that waits until the test creates `file` in the work folder. A
/// process held like this cannot end while a turn still runs, so the number of
/// requests does not depend on timing.
fn until(file: &str) -> String {
    format!("while [ ! -e {file} ]; do sleep 0.02; done")
}

fn create(session: &Session, file: &str) {
    std::fs::write(session.work().join(file), "").unwrap();
}

#[tokio::test]
async fn the_agent_is_told_when_a_process_prints_or_ends() {
    let session = open("{ grace_ms = 0 }", "{}").await;
    let (status, text) = session
        .call(
            "process",
            json!({ "action": "start", "name": "web", "input": true, "watch": ["ready"],
                "command": format!("echo booting; {}; printf '\\033[32mready\\033[0m on 80\\n'; read line; {}; echo got $line; exit 4",
                    until("ready"), until("end")) }),
        )
        .await;
    assert_eq!(status, Status::Succeeded, "{text}");
    assert!(
        text.starts_with("Process web (p1): running, pid "),
        "{text}"
    );
    session.expect_answers(1);
    create(&session, "ready");
    let told = session.message("ready").await;
    assert_eq!(told, "Process web (p1) printed\n\"ready\": ready on 80");

    let (_, listed) = session.call("process", json!({ "action": "list" })).await;
    assert!(listed.contains("p1  web  running"), "{listed}");
    let write = json!({ "action": "write", "id": "web", "text": "hi\n" });
    assert_eq!(session.call("process", write).await.0, Status::Succeeded);
    session.expect_answers(1);
    create(&session, "end");
    let told = session.message("exit code 4").await;
    assert!(told.starts_with("Process web (p1) failed with exit code 4 after "));
    assert!(
        told.ends_with("Last output:\nbooting\nready on 80\ngot hi"),
        "{told}"
    );
    let output = json!({ "action": "output", "id": "p1", "containing": "got" });
    let (_, text) = session.call("process", output).await;
    assert!(text.ends_with("Output:\ngot hi"), "{text}");
}

#[tokio::test]
async fn a_call_that_waits_reports_the_end_itself() {
    let session = open("{ max_running = 1 }", "{}").await;
    let start = |command: &str, wait: u32| json!({ "action": "start", "command": command, "wait_seconds": wait });
    let (status, text) = session.call("process", start("echo no; exit 2", 5)).await;
    assert_eq!(status, Status::Failed);
    assert!(
        text.contains("failed with exit code 2") && text.contains("no"),
        "{text}"
    );
    let (status, text) = session.call("process", start("echo yes", 5)).await;
    assert_eq!(status, Status::Succeeded, "{text}");
    assert!(text.contains("succeeded"), "{text}");

    let (status, _) = session.call("process", start("sleep 30", 0)).await;
    assert_eq!(status, Status::Succeeded);
    let (status, text) = session.call("process", start("sleep 30", 0)).await;
    assert_eq!(status, Status::Failed);
    assert!(text.contains("which is the limit"), "{text}");
    let (_, text) = session
        .call("process", json!({ "action": "stop", "id": "p3" }))
        .await;
    assert_eq!(text, "Process sleep (p3): stopped.");
    let (status, text) = session
        .call("process", json!({ "action": "output", "id": "p9" }))
        .await;
    assert_eq!(status, Status::Failed);
    assert!(text.contains("there is no process p9"), "{text}");
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(session.messages().is_empty(), "{:?}", session.messages());
}

#[tokio::test]
async fn shell_commands_may_not_leave_something_behind() {
    let session = open("{}", "{}").await;
    for command in [
        "sleep 1 &",
        "nohup sleep 1",
        "(sleep 1 &) ; true",
        "true; setsid true",
    ] {
        let (status, text) = session.call("shell", json!({ "command": command })).await;
        assert_eq!(status, Status::Rejected, "{command}: {text}");
        assert!(text.contains("process tool"), "{text}");
    }
    for command in [
        "true && echo a 2>&1",
        "echo 'Q & A' \"b & c\" d\\&e",
        "sleep 0.01 & sleep 0.01 & wait",
        "echo one >&2; echo two &> /dev/null",
        "cat <<'EOF'\nsalt & pepper\nEOF",
        "true # this & that",
    ] {
        let (status, text) = session.call("shell", json!({ "command": command })).await;
        assert_eq!(status, Status::Succeeded, "{command}: {text}");
    }
}

#[tokio::test]
async fn notify_decides_what_the_agent_hears() {
    let session = open(
        r#"{ grace_ms = 0, notify = function(process, event)
            if process.name == "silent" then return false end
            if process.name == "calm" then return "quiet" end
            return { text = process.name .. " " .. event.kind .. " " .. event.exit.code }
        end }"#,
        "{}",
    )
    .await;
    for name in ["silent", "calm", "loud"] {
        let command = until(if name == "loud" { "loud" } else { "others" });
        let start = json!({ "action": "start", "name": name, "command": command });
        session.call("process", start).await;
    }
    create(&session, "others");
    for left in 0.. {
        let (_, listed) = session.call("process", json!({ "action": "list" })).await;
        if listed.matches("running").count() == 1 {
            break;
        }
        assert!(left < 500, "still running: {listed}");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    session.expect_answers(1);
    create(&session, "loud");
    let told = session.message("loud").await;
    assert_eq!(told, "loud succeeded 0");
    let all = session.messages();
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all[0].starts_with("Process calm (p2) succeeded"), "{all:?}");
}

#[tokio::test]
async fn the_dock_lists_opens_and_stops_a_process() {
    let session = open("{ grace_ms = 0 }", "{ marker = '> ' }").await;
    let mut core = TerminalCore::new(80, 24);
    let mut bridge = UiBridge::new();
    bridge.sync_host(session.headless.ui_host(), &mut core);
    macro_rules! shown {
        () => {{
            // The loop does this when a view asks to be drawn again.
            bridge.mark_dirty();
            bridge.refresh(&mut core).await;
            let lines = bridge.compose_live_frame(&core);
            let lines: Vec<String> = lines.iter().map(|line| line.plain_text()).collect();
            lines.join("\n")
        }};
    }
    macro_rules! press {
        ($key:expr) => {{
            let event = InputEvent::Key(KeyStroke::new($key));
            bridge.route_input(&mut core, &event).await;
            shown!()
        }};
    }
    assert!(!shown!().contains("process"), "nothing runs");
    for name in ["one", "two"] {
        let command = format!("echo from {name}; sleep 60");
        let start = json!({ "action": "start", "name": name, "command": command });
        session.call("process", start).await;
    }
    let screen = shown!();
    assert!(screen.contains("2 processes · down to open"), "{screen}");
    let screen = press!("down");
    assert!(screen.contains("> one · running"), "{screen}");
    assert!(
        screen.contains("enter look · x stop · escape back"),
        "{screen}"
    );
    let screen = press!("down");
    assert!(screen.contains("> two · running"), "{screen}");
    let screen = press!("enter");
    assert!(
        screen.contains("two · pid ") && screen.contains("  from two"),
        "{screen}"
    );
    assert!(!screen.contains("> one"), "{screen}");
    let screen = press!("escape");
    assert!(screen.contains("> two · running"), "{screen}");
    let screen = press!("x");
    assert!(
        screen.contains("> one") && !screen.contains("two ·"),
        "{screen}"
    );
    press!("x");
    press!("a");
    assert_eq!(
        core.composer().draft(),
        "a",
        "an empty dock gives the keys back"
    );

    // The agent hears of it with its next turn, and is not woken.
    let turns = session.model.attempts();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(session.model.attempts(), turns);
    session.turn("next").await;
    assert_eq!(
        session.messages(),
        [
            "The user stopped process two (p2).",
            "The user stopped process one (p1)."
        ]
    );
}

#[tokio::test]
async fn a_process_whose_call_was_stopped_still_reports_its_end() {
    let session = open("{}", "{}").await;
    let args = json!({ "action": "start", "name": "job", "wait_seconds": 60,
        "command": format!("touch started; {}; echo done", until("end")) });
    session.expect_call("process", args);
    let stop = async {
        while !session.work().join("started").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        SessionPort::interrupt(&*session.headless, 1).await.unwrap();
    };
    let (turn, ()) = tokio::join!(session.headless.turn("go".into()), stop);
    assert_eq!(turn, Err(Fault::Cancelled));
    session.expect_answers(1);
    create(&session, "end");
    let told = session.message("Process job (p1) succeeded").await;
    assert!(told.ends_with("Last output:\ndone"), "{told}");
}

#[tokio::test]
async fn a_refused_command_names_the_process_tool_only_where_there_is_one() {
    let session = Session::open("'mote.processes'", |root, headless| {
        let init = std::fs::read_to_string(root.join("user.lua")).unwrap();
        let hide = "return { { name = 'hide', setup = function() \
            mote.register_tool_filter(function(info) return info.name ~= 'process' end) end }, ";
        std::fs::write(root.join("user.lua"), init.replacen("return { ", hide, 1)).unwrap();
        headless
    })
    .await;
    let (status, text) = session
        .call("shell", json!({ "command": "sleep 1 &" }))
        .await;
    assert_eq!(status, Status::Rejected);
    assert!(!text.contains("process tool"), "{text}");
    assert!(text.contains("in the foreground"), "{text}");
}
