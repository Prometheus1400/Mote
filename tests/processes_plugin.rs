//! `mote.processes` and `mote.dock` together, in a real session with a
//! scripted model and real shell commands.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mote::contracts::{
    Call, CancelToken, Entry, InvokeOutcome, Limits, Message, Model, ModelAddress, ModelError,
    ModelResolver, Pending, Preview, Reply, Request, ResultOf, Status,
};
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::terminal::InputEvent;
use mote::terminal::frontend::TerminalCore;
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::frontend::ui::UiBridge;
use serde_json::{Value, json};

#[path = "support/jsonl.rs"]
mod jsonl;

/// Replies in order, then plain answers. Keeps what the model was sent.
#[derive(Default)]
struct Script {
    replies: Mutex<VecDeque<Vec<Call>>>,
    requests: Mutex<Vec<Vec<Message>>>,
}

impl Model for Script {
    fn attempt(
        &self,
        req: Arc<Request>,
        _cancel: CancelToken,
        _emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        self.requests.lock().unwrap().push(req.input.clone());
        let calls = self.replies.lock().unwrap().pop_front().unwrap_or_default();
        Box::pin(async move {
            Ok(Reply {
                text: "ok".into(),
                effort: None,
                replay: None,
                calls,
                usage: None,
                metadata: None,
            })
        })
    }
}

struct Resolver;

impl ModelResolver for Resolver {
    fn resolve(&self, _alias: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: "scripted".into(),
            connection: "scripted".into(),
        })
    }
}

struct Session {
    _root: tempfile::TempDir,
    model: Arc<Script>,
    headless: Arc<PersistentHeadless>,
    calls: std::sync::atomic::AtomicUsize,
}

impl Session {
    async fn open(processes: &str, dock: &str) -> Session {
        let root = tempfile::tempdir().unwrap();
        let path = |name: &str| -> PathBuf { root.path().join(name) };
        for dir in ["work", "store", "home"] {
            std::fs::create_dir_all(path(dir)).unwrap();
        }
        std::fs::write(
            path("user.lua"),
            format!(
                "return {{ {{ dir = {:?}, plugins = {{ {{ 'mote.processes', opts = {processes} }}, {{ 'mote.dock', opts = {dock} }} }} }} }}",
                env!("CARGO_MANIFEST_DIR")
            ),
        )
        .unwrap();
        let model = Arc::new(Script::default());
        let headless = Arc::new(PersistentHeadless::new(PersistentConfig {
            init: Some(jsonl::init(&path("store"), Some(path("user.lua")))),
            home: Some(path("home")),
            store_root: path("store"),
            directory: path("work"),
            model: Arc::clone(&model) as Arc<dyn Model>,
            resolver: Arc::new(Resolver),
            model_alias: None,
            limits: Limits {
                window: 100_000,
                reserve: 1_000,
                framing: 100,
            },
            observe: Arc::new(|_, _| {}),
        }));
        headless.create("s1").await.unwrap();
        let problems = headless.ui_host().unwrap().live_diagnostics();
        assert!(problems.is_empty(), "{problems:?}");
        Session {
            _root: root,
            model,
            headless,
            calls: Default::default(),
        }
    }

    /// Run one turn in which the model calls `name`, and return the result.
    async fn call(&self, name: &str, args: Value) -> (Status, String) {
        let id = format!(
            "c{}",
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        );
        self.model.replies.lock().unwrap().push_back(vec![Call {
            id: id.clone(),
            name: name.into(),
            args: args.to_string(),
        }]);
        self.headless.turn("go".into()).await.unwrap();
        let requests = self.model.requests.lock().unwrap();
        requests
            .iter()
            .flatten()
            .find_map(|message| match message {
                Message::Conversation(Entry::Tool(outcome)) if outcome.id == id => {
                    Some((outcome.status.clone(), outcome.content.clone()))
                }
                _ => None,
            })
            .expect("the call has a result")
    }

    /// Messages the model has read from plugins.
    fn messages(&self) -> Vec<String> {
        let requests = self.model.requests.lock().unwrap();
        let newest = requests.last().into_iter().flatten();
        newest
            .filter_map(|message| match message {
                Message::Conversation(Entry::Message(message)) => Some(message.text.clone()),
                _ => None,
            })
            .collect()
    }

    async fn message(&self, containing: &str) -> String {
        for _ in 0..800 {
            if let Some(found) = self.messages().iter().find(|m| m.contains(containing)) {
                while self.headless.is_busy() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                return found.clone();
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("no message with {containing}: {:?}", self.messages());
    }
}

#[tokio::test]
async fn the_agent_is_told_when_a_process_prints_or_ends() {
    let session = Session::open("{ grace_ms = 0 }", "{}").await;
    let (status, text) = session
        .call(
            "process",
            json!({ "action": "start", "name": "web", "input": true, "watch": ["ready"],
                "command": "echo booting; sleep 0.2; printf '\\033[32mready\\033[0m on 80\\n'; read line; echo got $line; exit 4" }),
        )
        .await;
    assert_eq!(status, Status::Succeeded, "{text}");
    assert!(
        text.starts_with("Process web (p1): running, pid "),
        "{text}"
    );
    let told = session.message("ready").await;
    assert_eq!(told, "Process web (p1) printed\n\"ready\": ready on 80");

    let (_, listed) = session.call("process", json!({ "action": "list" })).await;
    assert!(listed.contains("p1  web  running"), "{listed}");
    let write = json!({ "action": "write", "id": "web", "text": "hi\n" });
    assert_eq!(session.call("process", write).await.0, Status::Succeeded);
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
    let session = Session::open("{ max_running = 1 }", "{}").await;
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
    let session = Session::open("{}", "{}").await;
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
    let session = Session::open(
        r#"{ grace_ms = 0, notify = function(process, event)
            if process.name == "silent" then return false end
            if process.name == "calm" then return "quiet" end
            return { text = process.name .. " " .. event.kind .. " " .. event.exit.code }
        end }"#,
        "{}",
    )
    .await;
    for name in ["silent", "calm", "loud"] {
        let delay = if name == "loud" { 0.6 } else { 0.1 };
        let start = json!({ "action": "start", "name": name, "command": format!("sleep {delay}") });
        session.call("process", start).await;
    }
    let told = session.message("loud").await;
    assert_eq!(told, "loud succeeded 0");
    let all = session.messages();
    assert_eq!(all.len(), 2, "{all:?}");
    assert!(all[0].starts_with("Process calm (p2) succeeded"), "{all:?}");
}

#[tokio::test]
async fn the_dock_lists_opens_and_stops_a_process() {
    let session = Session::open("{ grace_ms = 0 }", "{ marker = '> ' }").await;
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
    let turns = session.model.requests.lock().unwrap().len();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(session.model.requests.lock().unwrap().len(), turns);
    let outcome = session.headless.invoke_command("ps", vec![]).await;
    assert_eq!(outcome, Ok(InvokeOutcome::Handled));
    session.headless.turn("next".into()).await.unwrap();
    assert_eq!(
        session.messages(),
        [
            "The user stopped process two (p2).",
            "The user stopped process one (p1)."
        ]
    );
}
