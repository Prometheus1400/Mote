//! What the terminal is told about the program while the loop runs: with a real
//! session and a scripted model, and with a scripted port where the test has to
//! order the events itself. `program_status.rs` of the sources has the bytes and
//! the rules.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use mote::agent::model_retry::RetryPolicy;
use mote::clients::tui::composer::KeyStroke;
use mote::clients::tui::shown::{Shown, ShownAs};
use mote::clients::tui::{
    CaptureSink, InputEvent, LoopConfig, SharedQueueInput, StatusReport, SystemClock, WriteKind,
    run_terminal,
};
use mote::commands::{CommandDefinition, CommandTarget};
use mote::contracts::{Fault, InvokeOutcome, LiveEvent, Stop};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};

use crate::plugin_session::{Session, Store};
use crate::plugin_terminal::Terminal;
use crate::port::ScriptPort;
use crate::statuses::{name, reported};

/// A tool that waits for Alt+Y, and keys that open and close waits.
const WAITS: &str = r#"{ name = "test.waits", setup = function()
    local answer
    mote.tools.register({
        name = "wait_for",
        description = "Waits for the user.",
        schema = { type = "object", properties = { kind = { type = "string" } } },
        handler = function(call)
            answer = mote.promise()
            local waiting <close> = mote.ui.blocked(call.args.kind)
            return answer:wait()
        end,
    })
    local held = {}
    local function key(name, shortcut, run)
        mote.ui.register_action(name, run, { scope = "global", shortcut = shortcut })
    end
    key("answer", "alt+y", function() if answer then answer:resolve("yes") end end)
    key("permission", "f5", function() held.permission = mote.ui.blocked("permission") end)
    key("question", "f6", function() held.question = mote.ui.blocked("question") end)
    key("end-permission", "f7", function() local _ <close> = held.permission end)
    key("end-question", "f8", function() local _ <close> = held.question end)
    -- A call that the terminal waits for, such as a sign-in in a browser.
    local function sign_in()
        local waiting <close> = mote.ui.blocked("auth")
        mote.process.spawn({ command = "sleep 0.1" }):wait()
    end
    mote.commands.register("signin", sign_in, { description = "Signs in" })
    mote.commands.register("signin-here", sign_in, { description = "Signs in", target = "frontend" })
    key("sign-in", "f10", sign_in)
    key("list", "f11", function()
        mote.ui.pick({ rows = { { title = "Account" } }, on_choose = sign_in })
    end)
    -- No key or event goes with what a timer does.
    key("later", "f9", function()
        mote.timers.after("open", 100, function()
            held.auth = mote.ui.blocked("auth")
            mote.timers.after("close", 100, function() local _ <close> = held.auth end)
        end)
    end)
end },"#;

async fn session() -> Session {
    Session::open_on(Store::usual(), "", WAITS, "", "", |_, headless| headless).await
}

fn key(name: &str) -> InputEvent {
    InputEvent::Key(KeyStroke::new(name))
}

fn press(terminal: &Terminal, names: &[&str]) {
    for name in names {
        terminal.input.push(key(name));
    }
}

/// Queue a follow-up while a turn runs, and wait until it shows.
async fn follow_up(terminal: &Terminal, text: &str) {
    terminal.write(text);
    terminal.input.push(InputEvent::FollowUpSubmit);
    terminal
        .until("queued it", |_, live| live.contains(text))
        .await;
}

#[tokio::test]
async fn a_question_and_a_queued_turn_report_done_once() {
    let session = session().await;
    session.expect_call("wait_for", &json!({ "kind": "question" }));
    session.expect_answers(2);
    let terminal = Terminal::open(&session);
    terminal.reported(&["idle"]).await;
    terminal.send("first");
    terminal.reported(&["idle", "working", "question"]).await;
    follow_up(&terminal, "second").await;
    press(&terminal, &["alt+y"]);
    session.settled_after(3).await;
    let ran = ["idle", "working", "question", "working", "done"];
    terminal.reported(&ran).await;
    terminal.input.push(InputEvent::Left);
    terminal.close().await;
    let all = [&ran[..], &["idle", "clear"]].concat();
    terminal.reported(&all).await;
}

#[tokio::test]
async fn a_failure_stays_until_a_key_and_a_held_follow_up_does_not_hide_it() {
    let session = session().await;
    session.expect_call("wait_for", &json!({ "kind": "permission" }));
    session.model.fail(Stop::Limit);
    let terminal = Terminal::open(&session);
    terminal.send("first");
    terminal.reported(&["idle", "working", "permission"]).await;
    follow_up(&terminal, "second").await;
    press(&terminal, &["alt+y"]);
    let failed = ["idle", "working", "permission", "working", "error"];
    terminal.reported(&failed).await;

    let resized = InputEvent::Resize {
        width: 100,
        height: 40,
    };
    terminal.input.push(resized);
    for _ in 0..1000 {
        let writes = terminal.writes();
        if writes
            .iter()
            .any(|one| matches!(one.kind, WriteKind::Resize { .. }))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert_eq!(terminal.statuses(), failed);
    // A plugin takes this key, and it still says that the user is here.
    press(&terminal, &["alt+y"]);
    terminal.reported(&[&failed[..], &["idle"]].concat()).await;
}

#[tokio::test]
async fn a_retried_request_stays_working() {
    let session = session().await;
    session.headless.set_retry_policy(RetryPolicy {
        base: Duration::from_millis(100),
        jitter: 0.0,
        ..RetryPolicy::DEFAULT
    });
    session.model.fail(Stop::Transient);
    session.expect_answers(1);
    let terminal = Terminal::open(&session);
    terminal.send("first");
    session.settled_after(2).await;
    terminal.reported(&["idle", "working", "done"]).await;
}

#[tokio::test]
async fn stopping_a_turn_that_waits_leaves_idle() {
    let session = session().await;
    session.expect_call("wait_for", &json!({ "kind": "auth" }));
    let terminal = Terminal::open(&session);
    terminal.send("first");
    terminal.reported(&["idle", "working", "auth"]).await;
    terminal.input.push(InputEvent::Escape);
    session.settled_after(1).await;
    terminal
        .until("said so", |transcript, _| {
            transcript.contains("interrupted")
        })
        .await;
    // The wait may end before the turn does.
    let got = terminal.statuses();
    let short = vec!["idle", "working", "auth", "idle"];
    let long = vec!["idle", "working", "auth", "working", "idle"];
    assert!(got == short || got == long, "{got:?}");
}

#[tokio::test]
async fn the_newest_wait_shows_and_one_from_a_timer_wakes_an_idle_terminal() {
    let session = session().await;
    let terminal = Terminal::open(&session);
    let mut want = vec!["idle"];
    for (names, then) in [
        (&["f5"][..], Some("permission")),
        (&["f6"], Some("question")),
        // The older one ends first, which changes nothing.
        (&["f7"], None),
        (&["f8"], Some("idle")),
        (&["f6"], Some("question")),
        (&["f5"], Some("permission")),
        (&["f7"], Some("question")),
        (&["f8"], Some("idle")),
    ] {
        press(&terminal, names);
        want.extend(then);
        terminal.reported(&want).await;
    }
    press(&terminal, &["f9"]);
    want.extend(["auth", "idle"]);
    terminal.reported(&want).await;
}

#[tokio::test]
async fn a_wait_inside_a_call_that_the_loop_awaits_is_told() {
    let session = session().await;
    let terminal = Terminal::open(&session);
    let mut want = vec!["idle"];
    terminal.reported(&want).await;
    for command in ["/signin", "/signin-here"] {
        terminal.send(command);
        want.extend(["auth", "idle"]);
        terminal.reported(&want).await;
    }
    press(&terminal, &["f10"]);
    want.extend(["auth", "idle"]);
    terminal.reported(&want).await;
    press(&terminal, &["f11"]);
    terminal
        .until("listed", |_, live| live.contains("Account"))
        .await;
    terminal.input.push(InputEvent::Enter);
    want.extend(["auth", "idle"]);
    terminal.reported(&want).await;
}

#[tokio::test]
async fn a_wait_of_the_open_session_is_not_told_over_another_one() {
    let session = session().await;
    session.expect_call("wait_for", &json!({ "kind": "question" }));
    session.expect_answers(1);
    let terminal = Terminal::open(&session);
    terminal.send("first");
    let mut want = vec!["idle", "working", "question"];
    terminal.reported(&want).await;

    let (events, receiver) = mpsc::unbounded_channel();
    let helper = ScriptPort::new(None).running(1).channel(receiver);
    let host = session.headless.ui_host().unwrap();
    host.show(Some(Arc::new(Shown {
        session: Arc::new(helper),
        label: ShownAs {
            title: "helper".into(),
            ..ShownAs::default()
        },
    })));
    // The other session works and finishes, with the question still open.
    want.push("working");
    terminal.reported(&want).await;
    events.send(completed()).unwrap();
    want.push("done");
    terminal.reported(&want).await;

    host.show(None);
    want.push("question");
    terminal.reported(&want).await;
    press(&terminal, &["alt+y"]);
    want.extend(["working", "done"]);
    terminal.reported(&want).await;
}

#[tokio::test]
async fn shell_commands_report_how_they_end() {
    let session = session().await;
    let terminal = Terminal::open(&session);
    terminal.send("!true");
    let mut want = vec!["idle", "working", "done"];
    terminal.reported(&want).await;
    terminal.send("!false");
    want.extend(["idle", "working", "error"]);
    terminal.reported(&want).await;
    terminal.send("!sleep 30");
    want.extend(["idle", "working"]);
    terminal.reported(&want).await;
    terminal.input.push(InputEvent::Escape);
    want.push("idle");
    terminal.reported(&want).await;
}

#[tokio::test]
async fn history_that_is_read_back_is_not_done() {
    let session = session().await;
    session.turn("before the terminal").await;
    let terminal = Terminal::open(&session);
    terminal
        .until("drew it", |transcript, _| {
            transcript.contains("before the terminal")
        })
        .await;
    terminal.close().await;
    terminal.reported(&["idle", "clear"]).await;
}

/// The loop over a scripted port, and what it reported.
struct Scripted {
    input: SharedQueueInput,
    reports: Arc<Mutex<Vec<StatusReport>>>,
    running: tokio::task::JoinHandle<mote::contracts::ResultOf<()>>,
}

impl Scripted {
    fn open(port: ScriptPort) -> Scripted {
        let clock = Arc::new(SystemClock);
        let sink = CaptureSink::new(clock.clone());
        let reports = sink.status_handle();
        let input = SharedQueueInput::new();
        let running = tokio::spawn(run_terminal(
            Arc::new(port),
            input.clone(),
            sink,
            clock,
            LoopConfig::default(),
        ));
        Scripted {
            input,
            reports,
            running,
        }
    }

    async fn reported(&self, want: &[&str]) {
        reported(&self.reports, want).await;
    }
}

fn completed() -> LiveEvent {
    LiveEvent::Completed {
        turn: 1,
        through: 0,
    }
}

#[tokio::test]
async fn an_end_that_was_lost_to_an_overflow_is_idle() {
    let port = ScriptPort::new(None)
        .running(1)
        .events(vec![LiveEvent::Overflow])
        .then("scripted", Vec::new());
    let terminal = Scripted::open(port);
    // The second feed is empty, which ends the loop.
    terminal.reported(&["working", "idle", "clear"]).await;
}

#[tokio::test]
async fn another_session_has_no_result_of_the_one_before() {
    let (events, receiver) = mpsc::unbounded_channel();
    let port = ScriptPort::new(None)
        .running(1)
        .channel(receiver)
        .then("other", Vec::new());
    let terminal = Scripted::open(port);
    events.send(completed()).unwrap();
    terminal.reported(&["working", "done"]).await;
    // The loop attaches again, and finds another session.
    events.send(LiveEvent::Overflow).unwrap();
    terminal
        .reported(&["working", "done", "idle", "clear"])
        .await;
}

#[tokio::test]
async fn compaction_is_told_before_its_reply() {
    let (reply, held) = oneshot::channel();
    let (_events, receiver) = mpsc::unbounded_channel();
    let compact = CommandDefinition {
        name: "compact".into(),
        description: "Compact".into(),
        target: CommandTarget::Session,
        owner: "mote".into(),
        required_args: 0,
        completions: Vec::new(),
        builtin: true,
    };
    let port = ScriptPort::new(None)
        .channel(receiver)
        .commands(vec![compact])
        .held_invoke(held);
    let terminal = Scripted::open(port);
    terminal.reported(&["idle"]).await;
    for letter in "/compact".chars() {
        terminal.input.push(InputEvent::Char(letter));
    }
    terminal.input.push(InputEvent::Enter);
    terminal.reported(&["idle", "working"]).await;
    reply.send(Ok(InvokeOutcome::Handled)).unwrap();
    terminal.reported(&["idle", "working", "done"]).await;
}

#[tokio::test]
async fn a_failed_save_leaves_error_in_the_terminal() {
    let (events, receiver) = mpsc::unbounded_channel();
    let port = ScriptPort::new(None).running(1).channel(receiver);
    let terminal = Scripted::open(port);
    terminal.reported(&["working"]).await;
    let failed = LiveEvent::Failed {
        turn: 1,
        fault: Fault::Save("disk full".into()),
        undelivered: None,
    };
    events.send(failed).unwrap();
    let ended = tokio::time::timeout(Duration::from_secs(10), terminal.running).await;
    assert!(ended.unwrap().unwrap().is_err());
    let reports = terminal.reports.lock().unwrap();
    let got: Vec<_> = reports.iter().copied().map(name).collect();
    assert_eq!(got, ["working", "error"]);
}
