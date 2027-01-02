//! `mote.process` and `mote.agent`, the building blocks for plugins that work
//! beside a turn.

use crate::quote::{lua_string, shell_word};
use crate::scripted::{Attempt, Gate, QueueModel, Resolver, Scripted, reply};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use mote::contracts::{Entry, Fault, Limits, LiveEvent, Message, Model, Pending, ResultOf};
use mote::headless::{PersistentHeadless, PreparedRoute, ProviderActions};
use mote::providers::catalog::management::{ModelEntry, ModelKey};
use mote::terminal::frontend::picker::ProviderActionReply;
use mote::terminal::{LiveSource, SessionPort};
use serde_json::json;
use tokio::sync::mpsc;

use crate::runner;
use runner::{Runner, alive};

struct Session {
    model: Scripted,
    runner: Runner,
}

impl std::ops::Deref for Session {
    type Target = Runner;

    fn deref(&self) -> &Runner {
        &self.runner
    }
}

impl Session {
    async fn open(replies: Vec<Attempt>) -> Session {
        Self::open_with(replies, |_, headless| headless).await
    }

    async fn open_with(
        replies: Vec<Attempt>,
        finish: impl FnOnce(Arc<dyn Model>, PersistentHeadless) -> PersistentHeadless,
    ) -> Session {
        let model = QueueModel::new();
        for reply in replies {
            model.attempt_with(reply);
        }
        let routed = model.clone() as Arc<dyn Model>;
        let runner = Runner::open(Arc::clone(&routed), |_, headless| finish(routed, headless));
        Session {
            runner: runner.await,
            model,
        }
    }

    /// A session whose model needs a sign-in, which the test can end.
    async fn signed_in(replies: Vec<Attempt>) -> (Session, Arc<Account>, Checks) {
        let (checked, checks) = mpsc::unbounded_channel();
        let mut account = None;
        let session = Self::open_with(replies, |model, headless| {
            let actions = Arc::new(Account {
                model,
                signed_in: AtomicBool::new(true),
                checked,
            });
            account = Some(Arc::clone(&actions));
            headless
                .with_provider_actions(actions)
                .with_explicit_launch_model(ModelKey::new("scripted", None, "scripted"))
        })
        .await;
        (session, account.unwrap(), checks)
    }

    /// Wait until the session has accepted the messages sent so far. Each is in
    /// its inbox once `run` returns, and an attach is answered from the same
    /// inbox, after them.
    async fn messages_accepted(&self) {
        self.headless.attach().await.unwrap();
    }

    /// Wait until no turn runs and the task that drove it has let go, so it
    /// starts no other. `list` is refused as long as it holds the session.
    async fn idle(&self) {
        for _ in 0..800 {
            let held = || async { matches!(self.headless.list().await, Err(Fault::Busy)) };
            if !self.headless.is_busy() && !held().await {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the session stayed busy");
    }

    async fn sign_out(&self) {
        self.headless.provider_logout(vec![]).await.unwrap();
        assert!(self.headless.model_missing().is_some());
    }

    /// Send a message that wakes, and wait until Mote has looked for a model.
    async fn wake(&self, checks: &mut Checks, text: &str) {
        while checks.try_recv().is_ok() {}
        self.run(&format!("mote.agent.send({text:?})")).await;
        checks.recv().await;
    }

    /// The notices queued for the user since the last call, with their levels.
    fn notices(&self) -> Vec<(String, String)> {
        let notices = self.host().take_notices().into_iter();
        notices
            .map(|one| (one.level.as_str().to_string(), one.text))
            .collect()
    }

    /// What the model read as user input in its newest request.
    fn input(&self) -> Vec<String> {
        let requests = self.model.requests();
        let messages = requests.last().into_iter().flat_map(|last| &last.input);
        messages
            .filter_map(|message| match message {
                Message::Conversation(Entry::User(text)) => Some(text.text.clone()),
                Message::Conversation(Entry::Message(message)) => Some(message.for_model()),
                _ => None,
            })
            .collect()
    }
}

/// The sign-in of the scripted model's connection.
struct Account {
    model: Arc<dyn Model>,
    signed_in: AtomicBool,
    /// Hears of each time somebody asks whether it is signed in.
    checked: mpsc::UnboundedSender<()>,
}

type Checks = mpsc::UnboundedReceiver<()>;

impl Account {
    fn sign_in(&self) {
        self.signed_in.store(true, Ordering::SeqCst);
    }
}

impl ProviderActions for Account {
    fn list_models(&self, _refresh: bool) -> Pending<'_, ResultOf<Vec<ModelEntry>>> {
        Box::pin(async { Ok(Vec::new()) })
    }
    fn default_model(&self) -> ResultOf<Option<ModelKey>> {
        Ok(None)
    }
    fn preferred(&self) -> ResultOf<Vec<ModelKey>> {
        Ok(Vec::new())
    }
    fn save_default(&self, _key: Option<&ModelKey>) -> ResultOf<()> {
        Ok(())
    }
    fn prepare_route(&self, _key: &ModelKey) -> Pending<'_, ResultOf<PreparedRoute>> {
        let model = Arc::clone(&self.model);
        Box::pin(async move {
            Ok(PreparedRoute {
                effort: Default::default(),
                model,
                resolver: Arc::new(Resolver),
                limits: Limits {
                    window: 100_000,
                    reserve: 1_000,
                    framing: 100,
                },
            })
        })
    }
    fn connected<'a>(&'a self, _key: &'a ModelKey) -> Pending<'a, ResultOf<bool>> {
        let _ = self.checked.send(());
        let signed_in = self.signed_in.load(Ordering::SeqCst);
        Box::pin(async move { Ok(signed_in) })
    }
    fn login(&self, _arguments: Vec<String>) -> Pending<'_, ResultOf<ProviderActionReply>> {
        Box::pin(async { Err(Fault::Invalid("not in this test".to_string())) })
    }
    fn submit_secret(&self, _secret: String) -> Pending<'_, ResultOf<ProviderActionReply>> {
        Box::pin(async { Err(Fault::Invalid("not in this test".to_string())) })
    }
    fn cancel_secret(&self) -> Pending<'_, ResultOf<()>> {
        Box::pin(async { Ok(()) })
    }
    fn logout(&self, _arguments: Vec<String>) -> Pending<'_, ResultOf<String>> {
        self.signed_in.store(false, Ordering::SeqCst);
        Box::pin(async { Ok("signed out".to_string()) })
    }
}

/// The first event that `wanted` picks. The limit only keeps a failing test
/// from hanging.
async fn heard(source: &mut Box<dyn LiveSource>, wanted: fn(&LiveEvent) -> bool) -> LiveEvent {
    let next = async {
        loop {
            let event = source.recv().await.expect("the session closed");
            if wanted(&event) {
                return event;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), next)
        .await
        .expect("no such event")
}

fn ok() -> Attempt {
    Attempt::reply(reply("ok", vec![]))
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
async fn a_command_list_with_a_gap_is_refused_and_the_session_goes_on() {
    let session = Session::open(vec![]).await;
    session
        .run(
            r#"
            for name, spec in pairs({
                first = { command = { nil, "--flag" } },
                middle = { command = { "echo", nil, "x" } },
                empty = { command = {} },
            }) do
                local ok, err = pcall(mote.process.spawn, spec)
                out[name] = not ok and tostring(err)
            end
            out.lines = mote.json.array()
            mote.process.spawn({ command = { "echo", "fine" },
                on_lines = function(lines)
                    for _, line in ipairs(lines) do out.lines[#out.lines + 1] = line.text end
                end,
                on_exit = function(exit) out.exit = exit end,
            })
            "#,
        )
        .await;
    let out = session.until(|out| !out["exit"].is_null()).await;
    for (name, message) in [
        ("first", "gap at position 1"),
        ("middle", "gap at position 2"),
        ("empty", "`command` must be"),
    ] {
        let error = out[name].as_str().unwrap();
        assert!(error.contains(message), "{name}: {error}");
    }
    assert_eq!(out["exit"], json!({ "code": 0, "stopped": false }));
    assert_eq!(out["lines"], json!(["fine"]));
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
    // Mote can only wait for the end of its own child. These have been killed
    // too, but the system may take a moment to remove them.
    for pid in out["pids"].as_array().unwrap() {
        let killed = std::time::Instant::now();
        while alive(pid) {
            assert!(
                killed.elapsed() < Duration::from_secs(2),
                "{pid} outlived its parent"
            );
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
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

/// Starts, from the next VM on, a plugin that notes as it loads whether a
/// process of the session before still runs.
///
/// That process is [`slow_to_stop`], which holds the file `held` until it ends.
fn watch_the_next_load(session: &Session) -> impl Fn() -> String + use<> {
    let root = session.root.path();
    let (held, seen) = (root.join("held"), root.join("seen"));
    let plugin = format!(
        r#"return {{ setup = function()
            local seen = assert(io.open({seen}, "a"))
            seen:write(io.open({held}) and "held;" or "free;")
            seen:close()
        end }}"#,
        seen = lua_string(seen.to_str().unwrap()),
        held = lua_string(held.to_str().unwrap()),
    );
    std::fs::write(root.join("watch.lua"), plugin).unwrap();
    std::fs::write(
        root.join("user.lua"),
        "return { './runner.lua', './watch.lua' }",
    )
    .unwrap();
    move || std::fs::read_to_string(&seen).unwrap_or_default()
}

/// Start a process that takes a moment to stop, and return its pid.
async fn slow_to_stop(session: &Session) -> serde_json::Value {
    let held = session.root.path().join("held");
    // The shell reads the path from a variable, so the path is quoted once for
    // the shell and the command once more for the Lua string that carries it.
    let command = format!(
        "H={}; trap 'sleep 0.3; rm \"$H\"; exit 0' TERM; : > \"$H\"; echo up; while :; do sleep 0.05; done",
        shell_word(held.to_str().unwrap())
    );
    session
        .run(&format!(
            r#"
            local slow = mote.process.spawn({{ command = {command} }})
            while not slow:output():find("up") do slow:wait(10) end
            out.pid = slow.pid
            "#,
            command = lua_string(&command)
        ))
        .await;
    session.out().await["pid"].clone()
}

#[tokio::test]
async fn new_starts_after_the_old_processes_ended() {
    let session = Session::open(vec![]).await;
    let loads = watch_the_next_load(&session);
    let pid = slow_to_stop(&session).await;
    session.headless.new_session(None).await.unwrap();
    assert!(!alive(&pid), "/new left the process running");
    assert_eq!(loads(), "free;");
}

#[tokio::test]
async fn a_rewind_starts_after_the_old_processes_ended() {
    let session = Session::open(vec![ok()]).await;
    session.headless.turn("hi".into()).await.unwrap();
    let prompt = session.headless.rewind_targets().await.unwrap()[0].prompt;
    let loads = watch_the_next_load(&session);
    let pid = slow_to_stop(&session).await;
    session.headless.rewind(prompt).await.unwrap();
    assert!(!alive(&pid), "/rewind left the process running");
    assert_eq!(loads(), "free;");
}

/// A failed save retires the VM at once, so the next one has to wait.
#[tokio::test]
async fn a_session_after_a_failed_save_starts_after_the_old_processes_ended() {
    let session = Session::open(vec![ok()]).await;
    session.headless.turn("saved".into()).await.unwrap();
    let loads = watch_the_next_load(&session);
    let pid = slow_to_stop(&session).await;
    // Another writer's bytes make the store refuse the next record.
    let file = session.root.path().join("store/s1.jsonl");
    let mut file = std::fs::OpenOptions::new().append(true).open(file).unwrap();
    std::io::Write::write_all(&mut file, b"other\n").unwrap();
    let failed = session.headless.turn("lost".into()).await;
    assert!(matches!(failed, Err(Fault::Save(_))), "{failed:?}");
    session.headless.new_session(None).await.unwrap();
    assert!(!alive(&pid), "the process of the failed session still runs");
    assert_eq!(loads(), "free;");
}

#[tokio::test]
async fn a_message_wakes_an_idle_agent_and_names_its_sender() {
    let session = Session::open(vec![ok(), ok()]).await;
    // Without `wake` it waits for the next turn, whoever starts that.
    session
        .run(r#"mote.agent.send("quiet news", { wake = false })"#)
        .await;
    session.messages_accepted().await;
    assert_eq!(session.model.attempts(), 0);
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
            out.refused = tostring(select(2, pcall(mote.agent.send, "x", { display = { status = "odd" } })))
            out.shown_long = not pcall(mote.agent.send, "x", { display = { body = ("x"):rep(33 * 1024) } })
            "#,
        )
        .await;
    let out = session.until(|out| out["ended"] == "completed").await;
    assert_eq!(out["empty"], true);
    assert_eq!(out["long"], true);
    assert_eq!(out["shown_long"], true);
    let refused = out["refused"].as_str().unwrap();
    assert!(refused.contains("display.status must be"), "{refused}");
    assert_eq!(out["started"]["text"], "quiet news");
    assert!(
        out["started"]["from"]
            .as_str()
            .unwrap()
            .ends_with("runner.lua")
    );
    assert_eq!(session.model.attempts(), 1);
    let input = session.input();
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
    let again = session.input();
    assert_eq!(again[..2], input[..]);
    assert_eq!(again[2], "thanks");
}

#[tokio::test]
async fn a_message_joins_the_running_turn_but_not_one_the_user_stopped() {
    let (first, never) = (Gate::new(), Gate::new());
    let session = Session::open(vec![
        ok().hold(&first),
        ok(),
        ok().hold(&never).cut_off(),
        ok(),
    ])
    .await;
    let headless = Arc::clone(&session.headless);
    let turn = tokio::spawn(async move { headless.turn("go".into()).await });
    eventually("the first request", || session.model.attempts() == 1).await;
    session.run(r#"mote.agent.send("server is ready")"#).await;
    session.messages_accepted().await;
    first.release();
    turn.await.unwrap().unwrap();
    assert_eq!(session.model.attempts(), 2, "the answer was not the end");
    assert!(session.input()[1].ends_with("server is ready"));

    let port: &dyn SessionPort = &*session.headless;
    port.prompt("work".into()).await.unwrap();
    eventually("the third request", || session.model.attempts() == 3).await;
    session.run(r#"mote.agent.send("too late")"#).await;
    session.messages_accepted().await;
    let turn = port.attach().await.unwrap().snapshot.turn.unwrap();
    port.interrupt(turn).await.unwrap();
    session.idle().await;
    assert_eq!(session.model.attempts(), 3, "a stopped agent started again");
    let snapshot = port.attach().await.unwrap().snapshot;
    assert!(
        snapshot.pending_input.is_empty(),
        "it is not the user's text"
    );

    session.headless.turn("carry on".into()).await.unwrap();
    let input = session.input();
    assert_eq!(input[input.len() - 2], "carry on");
    assert!(input[input.len() - 1].ends_with("too late"));
    let held = input.iter().filter(|text| text.ends_with("too late"));
    assert_eq!(held.count(), 1, "{input:?}");
}

/// With several threads, a task per message would let them pass each other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn messages_reach_the_agent_in_the_order_they_were_sent() {
    let running = Gate::new();
    let session = Session::open(vec![ok().hold(&running), ok()]).await;
    let headless = Arc::clone(&session.headless);
    let turn = tokio::spawn(async move { headless.turn("go".into()).await });
    eventually("the first request", || session.model.attempts() == 1).await;
    session
        .run(r#"for i = 1, 200 do mote.agent.send("news " .. i, { wake = i % 2 == 1 }) end"#)
        .await;
    session.messages_accepted().await;
    running.release();
    turn.await.unwrap().unwrap();
    let input = session.input();
    let read: Vec<&str> = input[1..]
        .iter()
        .filter_map(|message| message.lines().last())
        .collect();
    let sent: Vec<String> = (1..=200).map(|i| format!("news {i}")).collect();
    assert_eq!(read, sent);
}

#[tokio::test]
async fn a_wake_without_a_model_waits_for_the_next_turn() {
    let (session, account, mut checks) = Session::signed_in(vec![ok()]).await;
    let port: &dyn SessionPort = &*session.headless;
    session.sign_out().await;
    while checks.try_recv().is_ok() {}
    let mut live = port.attach().await.unwrap().source;

    session.run(r#"mote.agent.send("server is ready")"#).await;
    // The wake looks for a model once the message has reached the session.
    tokio::select! {
        biased;
        event = live.recv() => panic!("the wake started a turn: {event:?}"),
        _ = checks.recv() => {}
    }
    assert!(!session.headless.is_busy());

    account.sign_in();
    session.headless.turn("hello".into()).await.unwrap();
    assert_eq!(session.model.attempts(), 1);
    let input = session.input();
    assert_eq!(input.len(), 2, "{input:?}");
    assert_eq!(input[0], "hello");
    assert!(input[1].ends_with("server is ready"), "{input:?}");
}

#[tokio::test]
async fn an_accepted_turn_that_has_no_model_ends_as_failed() {
    let (session, account, _checks) = Session::signed_in(vec![ok()]).await;
    let port: &dyn SessionPort = &*session.headless;
    let mut live = port.attach().await.unwrap().source;

    // The follow-up is accepted at once. The sign-out comes before the task
    // that drives its turn has run.
    port.followup("go".into()).await.unwrap();
    session.sign_out().await;
    let ended = heard(&mut live, |event| {
        matches!(
            event,
            LiveEvent::Failed { .. } | LiveEvent::Completed { .. }
        )
    })
    .await;
    assert!(
        matches!(
            ended,
            LiveEvent::Failed {
                fault: Fault::NoModel(_),
                ..
            }
        ),
        "{ended:?}"
    );
    assert!(!session.headless.is_busy());

    account.sign_in();
    port.prompt("again".into()).await.unwrap();
    heard(&mut live, |event| {
        matches!(event, LiveEvent::Completed { .. })
    })
    .await;
    assert_eq!(session.input(), ["go", "again"]);
}

#[tokio::test]
async fn the_user_hears_once_that_a_message_waits_for_a_model() {
    let (session, account, mut checks) = Session::signed_in(vec![ok(), ok()]).await;
    let waiting = [(
        "error".to_string(),
        "a message from ./runner.lua waits for the next turn · scripted is not connected · \
         type /login to connect one"
            .to_string(),
    )];
    session.sign_out().await;
    session.notices();

    // Without `wake` nobody expects a turn.
    session
        .run(r#"mote.agent.send("quiet news", { wake = false })"#)
        .await;
    account.sign_in();
    session.headless.turn("one".into()).await.unwrap();
    assert_eq!(session.notices(), []);

    session.sign_out().await;
    session.wake(&mut checks, "first").await;
    assert_eq!(session.notices(), waiting);
    session.wake(&mut checks, "second").await;
    assert_eq!(session.notices(), []);

    // A model in between, and it is news again.
    account.sign_in();
    session.headless.turn("two".into()).await.unwrap();
    session.sign_out().await;
    session.wake(&mut checks, "third").await;
    assert_eq!(session.notices(), waiting);
}
