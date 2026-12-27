//! `mote.process` and `mote.agent`, the building blocks for plugins that work
//! beside a turn.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mote::contracts::{
    CancelToken, Entry, Message, Model, ModelError, Pending, Preview, Reply, Request,
};
use mote::terminal::SessionPort;
use serde_json::json;
use tokio::sync::Notify;

#[path = "support/runner.rs"]
mod runner;
use runner::{Runner, alive};

/// Answers in order, each when its gate opens, and keeps the requests.
#[derive(Default)]
struct Script {
    replies: Mutex<VecDeque<Option<Arc<Notify>>>>,
    requests: Mutex<Vec<Vec<Message>>>,
}

impl Script {
    /// What the model read as user input in its newest request.
    fn input(&self) -> Vec<String> {
        let requests = self.requests.lock().unwrap();
        requests
            .last()
            .into_iter()
            .flatten()
            .filter_map(|message| match message {
                Message::Conversation(Entry::User(text)) => Some(text.clone()),
                Message::Conversation(Entry::Message(message)) => Some(message.for_model()),
                _ => None,
            })
            .collect()
    }

    fn count(&self) -> usize {
        self.requests.lock().unwrap().len()
    }
}

impl Model for Script {
    fn attempt(
        &self,
        req: Arc<Request>,
        cancel: CancelToken,
        _emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        self.requests.lock().unwrap().push(req.input.clone());
        let gate = self.replies.lock().unwrap().pop_front();
        Box::pin(async move {
            if let Some(gate) = gate.expect("a scripted reply") {
                tokio::select! {
                    _ = gate.notified() => {}
                    _ = cancel.cancelled() => {
                        return Err(mote::contracts::Stop::Cancelled.into());
                    }
                }
            }
            Ok(Reply {
                sources: Vec::new(),
                text: "ok".into(),
                effort: None,
                replay: None,
                calls: Vec::new(),
                usage: None,
                metadata: None,
            })
        })
    }
}

struct Session {
    model: Arc<Script>,
    runner: Runner,
}

impl std::ops::Deref for Session {
    type Target = Runner;

    fn deref(&self) -> &Runner {
        &self.runner
    }
}

impl Session {
    async fn open(replies: Vec<Option<Arc<Notify>>>) -> Session {
        let model = Arc::new(Script::default());
        *model.replies.lock().unwrap() = replies.into();
        let runner = Runner::open(Arc::clone(&model) as Arc<dyn Model>, |_, headless| headless);
        Session {
            model,
            runner: runner.await,
        }
    }
}

async fn eventually(what: &str, ready: impl Fn() -> bool) {
    for _ in 0..800 {
        if ready() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("never happened: {what}");
}

#[tokio::test]
async fn output_arrives_as_lines_and_the_exit_comes_last() {
    let session = Session::open(vec![]).await;
    session
        .run(
            r#"
            out.lines = mote.json.array()
            out.process = mote.process.spawn({
                command = [[pwd; echo "$COLOR"; printf 'one\r\ntwo\nlast'; echo bad >&2; exit 3]],
                cwd = "sub", env = { COLOR = "red" },
                on_lines = function(lines)
                    for _, line in ipairs(lines) do
                        out.lines[#out.lines + 1] = line.stream .. ":" .. line.text
                    end
                end,
                on_exit = function(exit) out.exit, out.seen = exit, #out.lines end,
            })
            out.process = nil
            "#,
        )
        .await;
    let out = session.until(|out| !out["exit"].is_null()).await;
    assert_eq!(out["exit"], json!({ "code": 3, "stopped": false }));
    let lines: Vec<&str> = out["lines"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| line.as_str().unwrap())
        .collect();
    assert_eq!(out["seen"], lines.len(), "nothing follows the exit");
    let stdout: Vec<&&str> = lines.iter().filter(|l| l.starts_with("stdout:")).collect();
    assert!(stdout[0].ends_with("/work/sub"), "{lines:?}");
    assert_eq!(
        stdout[1..],
        [&"stdout:red", &"stdout:one", &"stdout:two", &"stdout:last"]
    );
    assert!(lines.contains(&"stderr:bad"), "{lines:?}");
}

#[tokio::test]
async fn a_process_can_be_written_to_waited_for_and_read() {
    let session = Session::open(vec![]).await;
    session
        .run(
            r#"
            out.setup_error = tostring(setup_errors.process)
            local cat = mote.process.spawn({ command = { "cat" }, input = true })
            cat:write("héllo\n")
            out.early = cat:wait(50) or "still running"
            cat:close_input()
            out.exit = cat:wait()
            out.again = cat:exit()
            out.output, out.short = cat:output(), cat:output(2)
            out.late = select(2, pcall(cat.write, cat, "x")) and "refused"
            -- Without `input`, a program that reads gets the end at once.
            out.empty = mote.process.spawn({ command = "cat" }):wait(5000)
            for name, spec in pairs({ missing = { command = { "no-such-program" } },
                folder = { command = "true", cwd = "nowhere" }, none = {} }) do
                local ok, err = pcall(mote.process.spawn, spec)
                out[name] = not ok and tostring(err)
            end
            "#,
        )
        .await;
    let out = session.out().await;
    assert!(
        out["setup_error"]
            .as_str()
            .unwrap()
            .contains("not during setup"),
        "{out}"
    );
    assert_eq!(out["early"], "still running");
    assert_eq!(out["exit"], json!({ "code": 0, "stopped": false }));
    assert_eq!(out["again"], out["exit"]);
    assert_eq!(out["output"], "héllo\n");
    assert_eq!(out["short"], "o\n");
    assert_eq!(out["late"], "refused");
    assert_eq!(out["empty"]["code"], 0);
    for (name, message) in [
        ("missing", "mote.process.spawn:"),
        ("folder", "no folder"),
        ("none", "`command` must be"),
    ] {
        assert!(out[name].as_str().unwrap().contains(message), "{out}");
    }
}

#[tokio::test]
async fn stopping_asks_first_and_then_kills_the_whole_tree() {
    let session = Session::open(vec![]).await;
    session
        .run(
            r#"
            local polite = mote.process.spawn({ command = "trap 'echo bye; exit 0' TERM; echo up; while :; do sleep 0.05; done" })
            while not polite:output():find("up") do polite:wait(10) end
            out.polite, out.said = polite:stop(), polite:output()
            -- Deaf itself, and with a child that left its process group.
            local deaf = mote.process.spawn({ command =
                "trap '' TERM; perl -e 'setpgrp(0, 0); print $$, qq(\\n); $| = 1; sleep 60' & sleep 60 & echo $!; wait; sleep 60" })
            local child
            while true do
                local pids = {}
                for pid in deaf:output():gmatch("%d+") do pids[#pids + 1] = tonumber(pid) end
                if #pids > 0 then out.pids = pids break end
                deaf:wait(10)
            end
            out.deaf_pid = deaf.pid
            out.deaf = deaf:stop()
            "#,
        )
        .await;
    let out = session.out().await;
    assert_eq!(out["polite"], json!({ "code": 0, "stopped": true }));
    // The shells of some systems add `Terminated` for the `sleep` that was
    // stopped with them.
    let said: Vec<&str> = out["said"].as_str().unwrap().lines().collect();
    assert_eq!(said.first(), Some(&"up"), "{said:?}");
    assert_eq!(said.last(), Some(&"bye"), "{said:?}");
    assert_eq!(out["deaf"], json!({ "signal": 9, "stopped": true }));
    assert!(!alive(&out["deaf_pid"]));
    for pid in out["pids"].as_array().unwrap() {
        assert!(!alive(pid), "{pid} outlived its parent");
    }
}

#[tokio::test]
async fn reload_and_shutdown_stop_processes_before_they_return() {
    let session = Session::open(vec![]).await;
    let start = r#"
        out.pid = mote.process.spawn({ command = "sleep 60", on_exit = function()
            local file = io.open("MARK", "w") file:close()
        end }).pid"#
        .replace("MARK", session.root.path().join("heard").to_str().unwrap());
    session.run(&start).await;
    let first = session.out().await["pid"].clone();
    assert!(alive(&first));
    session.headless.reload().await.unwrap();
    assert!(!alive(&first), "reload left the process running");

    session.run(&start).await;
    let second = session.out().await["pid"].clone();
    assert!(alive(&second));
    session.headless.shutdown().await;
    assert!(!alive(&second), "shutdown left the process running");
    assert!(
        !session.root.path().join("heard").exists(),
        "a retired plugin was called back"
    );
}

#[tokio::test]
async fn a_message_wakes_an_idle_agent_and_names_its_sender() {
    let session = Session::open(vec![None, None]).await;
    // Without `wake` it waits for the next turn, whoever starts that.
    session
        .run(r#"mote.agent.send("quiet news", { wake = false })"#)
        .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(session.model.count(), 0);
    session
        .run(
            r#"
            mote.on("turn_started", function(turn) out.started = turn end)
            mote.on("turn_ended", function(turn) out.ended = turn.status end)
            mote.process.spawn({ command = "exit 1", on_exit = function(exit)
                mote.agent.send("tests failed with " .. exit.code)
            end })
            out.empty = not pcall(mote.agent.send, " ")
            out.long = not pcall(mote.agent.send, ("x"):rep(33 * 1024))
            "#,
        )
        .await;
    let out = session.until(|out| out["ended"] == "completed").await;
    assert_eq!(out["empty"], true);
    assert_eq!(out["long"], true);
    assert_eq!(out["started"]["text"], "quiet news");
    assert!(
        out["started"]["from"]
            .as_str()
            .unwrap()
            .ends_with("runner.lua")
    );
    assert_eq!(session.model.count(), 1);
    let input = session.model.input();
    assert_eq!(input.len(), 2, "{input:?}");
    for (message, text) in input.iter().zip(["quiet news", "tests failed with 1"]) {
        assert!(
            message.starts_with("[Automatic message from the "),
            "{message}"
        );
        assert!(message.contains("runner.lua extension, not from the user]"));
        assert!(message.ends_with(text), "{message}");
    }

    // It is saved as the plugin's, and a reload brings it back as that.
    session.headless.reload().await.unwrap();
    session.headless.turn("thanks".into()).await.unwrap();
    let again = session.model.input();
    assert_eq!(again[..2], input[..]);
    assert_eq!(again[2], "thanks");
}

#[tokio::test]
async fn a_message_joins_the_running_turn_but_not_one_the_user_stopped() {
    let (first, second) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let session = Session::open(vec![
        Some(Arc::clone(&first)),
        None,
        Some(Arc::clone(&second)),
        None,
    ])
    .await;
    let headless = Arc::clone(&session.headless);
    let turn = tokio::spawn(async move { headless.turn("go".into()).await });
    eventually("the first request", || session.model.count() == 1).await;
    session.run(r#"mote.agent.send("server is ready")"#).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    first.notify_one();
    turn.await.unwrap().unwrap();
    assert_eq!(session.model.count(), 2, "the answer was not the end");
    assert!(session.model.input()[1].ends_with("server is ready"));

    let port: &dyn SessionPort = &*session.headless;
    port.prompt("work".into()).await.unwrap();
    eventually("the third request", || session.model.count() == 3).await;
    session.run(r#"mote.agent.send("too late")"#).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    let turn = port.attach().await.unwrap().snapshot.turn.unwrap();
    port.interrupt(turn).await.unwrap();
    eventually("the end of the turn", || !session.headless.is_busy()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(session.model.count(), 3, "a stopped agent started again");
    let snapshot = port.attach().await.unwrap().snapshot;
    assert!(
        snapshot.pending_input.is_empty(),
        "it is not the user's text"
    );

    session.headless.turn("carry on".into()).await.unwrap();
    let input = session.model.input();
    assert_eq!(input[input.len() - 2], "carry on");
    assert!(input[input.len() - 1].ends_with("too late"));
}
