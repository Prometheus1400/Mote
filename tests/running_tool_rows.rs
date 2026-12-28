//! Running tool rows: a native call shows its row above the composer while it
//! runs, in the same header the finished row uses (visual language, "Calls").
//! Scripted model and shell commands that wait on files; offline only.

#[path = "support/jsonl.rs"]
mod jsonl;

use mote::headless::PreparedRoute;
use std::{
    collections::VecDeque,
    future::Future,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use mote::contracts::{
    Call, CancelToken, Limits, Model, ModelAddress, ModelError, ModelResolver, Pending, Preview,
    Reply, Request, ResultOf,
};
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::frontend::styled::StyledLine;
use mote::terminal::frontend::theme::ColorCapability;
use mote::terminal::{
    CaptureSink, Clock, InputEvent, LoopConfig, ManualClock, SharedQueueInput, TypedTraceEntry,
    WriteKind, run_terminal_with_theme,
};
use serde_json::json;
use tempfile::TempDir;

const DEADLOCK: Duration = Duration::from_secs(20);

#[derive(Default)]
struct QueueModel {
    queue: Mutex<VecDeque<Reply>>,
}

impl QueueModel {
    fn push(&self, text: &str, calls: Vec<Call>) {
        self.queue.lock().unwrap().push_back(Reply {
            sources: Vec::new(),
            effort: None,
            replay: None,
            usage: None,
            metadata: None,
            text: text.to_string(),
            calls,
        });
    }
}

impl Model for QueueModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        _cancel: CancelToken,
        _emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let next = self
            .queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected model attempt: {:?}", req.input));
        Box::pin(async move { Ok(next) })
    }
}

struct TestResolver;

impl ModelResolver for TestResolver {
    fn resolve(&self, _alias: Option<&str>) -> ResultOf<ModelAddress> {
        Ok(ModelAddress {
            model: "scripted".to_string(),
            connection: "scripted".to_string(),
        })
    }
}

struct Fixture {
    root: TempDir,
    model: Arc<QueueModel>,
}

impl Fixture {
    fn new() -> Fixture {
        let root = TempDir::new().unwrap();
        for dir in ["work", "store", "home"] {
            std::fs::create_dir_all(root.path().join(dir)).unwrap();
        }
        Fixture {
            root,
            model: Arc::new(QueueModel::default()),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.root.path().join(name)
    }

    /// A headless session. `plugin` is an init entry list such as
    /// `{ dir = os.getenv('CARGO_MANIFEST_DIR'), plugins = { 'mote.queue', 'mote.activity', 'mote.tools', { 'mote.ui.presets', opts = { preset = 'quiet' } } } }`.
    async fn open(&self, plugin: Option<&str>) -> Arc<PersistentHeadless> {
        let store_root = self.path("store");
        let init = plugin.map(|entry| {
            let path = self.path("user.lua");
            std::fs::write(&path, format!("return {{ {entry} }}")).unwrap();
            path
        });
        let observe = Arc::new(|_turn: mote::contracts::TurnId, _event: mote::contracts::Event| {})
            as mote::contracts::Observe;
        let hl = Arc::new(PersistentHeadless::new(PersistentConfig {
            init: Some(jsonl::init(&store_root, init)),
            home: Some(self.path("home")),
            store_root,
            directory: self.path("work"),
            route: Some(PreparedRoute {
                model: Arc::clone(&self.model) as Arc<dyn Model>,
                resolver: Arc::new(TestResolver) as Arc<dyn ModelResolver>,
                limits: Limits {
                    window: 100_000,
                    reserve: 1_000,
                    framing: 100,
                },
            }),
            model_alias: None,
            observe,
        }));
        within(hl.create("s1")).await.unwrap();
        hl
    }
}

async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(DEADLOCK, future)
        .await
        .expect("deadlock guard expired")
}

fn committed(entries: &[TypedTraceEntry]) -> Vec<StyledLine> {
    let mut rows = Vec::new();
    for entry in entries {
        match entry.kind {
            WriteKind::Committed => rows.extend(entry.lines.iter().cloned()),
            WriteKind::Replaced => rows = entry.lines.clone(),
            _ => {}
        }
    }
    rows
}

/// The transcript, then the newest live rows: what is on screen.
fn screen(entries: &[TypedTraceEntry]) -> String {
    let mut rows = committed(entries);
    if let Some(live) = entries
        .iter()
        .rev()
        .find(|entry| entry.kind == WriteKind::Live)
    {
        rows.extend(live.lines.iter().cloned());
    }
    rows.iter()
        .map(StyledLine::plain_text)
        .collect::<Vec<_>>()
        .join("\n")
}

fn count(screen: &str, needle: &str) -> usize {
    screen.matches(needle).count()
}

struct Terminal {
    typed: Arc<Mutex<Vec<TypedTraceEntry>>>,
    input: SharedQueueInput,
    handle: tokio::task::JoinHandle<ResultOf<()>>,
}

impl Terminal {
    fn start(hl: &Arc<PersistentHeadless>) -> Terminal {
        let clock: Arc<dyn Clock> = Arc::new(ManualClock::new());
        let sink = CaptureSink::new(clock.clone());
        let typed = sink.typed_trace_handle();
        let input = SharedQueueInput::new();
        let handle = tokio::spawn(run_terminal_with_theme(
            Arc::clone(hl),
            input.clone(),
            sink,
            clock,
            LoopConfig {
                width: 70,
                height: 30,
                tick_interval: Duration::from_millis(1),
            },
            None,
            ColorCapability::TrueColor,
        ));
        Terminal {
            typed,
            input,
            handle,
        }
    }

    fn screen(&self) -> String {
        screen(&self.typed.lock().unwrap())
    }

    /// Wait until the screen satisfies `ready`, and return it.
    async fn wait(&self, what: &str, ready: impl Fn(&str) -> bool) -> String {
        let seen = tokio::time::timeout(DEADLOCK, async {
            loop {
                let shown = self.screen();
                if ready(&shown) {
                    return shown;
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        seen.unwrap_or_else(|_| panic!("never saw {what}:\n{}", self.screen()))
    }

    async fn shows(&self, needle: &str) -> String {
        self.wait(needle, |screen| screen.contains(needle)).await
    }

    fn key(&self, name: &str) {
        self.input
            .push(InputEvent::Key(KeyStroke::named(name, None)));
    }

    async fn stop(self) {
        within(async {
            while !self.handle.is_finished() {
                self.input.push(InputEvent::InterruptKey);
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        self.handle.await.expect("terminal task panicked").unwrap();
    }
}

/// Start a turn on another task so the terminal loop can draw it live.
fn turn(hl: &Arc<PersistentHeadless>, text: &str) -> tokio::task::JoinHandle<ResultOf<()>> {
    let hl = Arc::clone(hl);
    let text = text.to_string();
    tokio::spawn(async move { hl.turn(text).await })
}

fn shell(id: &str, command: &str) -> Call {
    Call {
        id: id.to_string(),
        name: "shell".to_string(),
        args: json!({ "command": command }).to_string(),
    }
}

/// A shell command that prints `label` and then waits until `gate` exists.
fn waits_for(label: &str, gate: &str) -> String {
    format!("echo OUT\"\"PUT_{label}; while [ ! -f {gate} ]; do sleep 0.02; done")
}

#[tokio::test]
async fn a_running_native_call_shows_its_row_before_it_finishes() {
    let fixture = Fixture::new();
    let hl = fixture.open(None).await;
    fixture
        .model
        .push("", vec![shell("s1", &waits_for("SOLO", "go"))]);
    fixture.model.push("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "run it");
    let during = terminal
        .wait("the running row", |s| s.contains("· $ "))
        .await;
    assert_eq!(count(&during, "· $ "), 1, "{during}");
    assert!(!during.contains("OUTPUT_SOLO"), "{during}");
    std::fs::write(fixture.path("work/go"), "").unwrap();
    within(running).await.unwrap().unwrap();
    let after = terminal.shows("AFTERTOOL").await;
    assert_eq!(count(&after, "$ "), 1, "{after}");
    assert!(after.contains("OUTPUT_SOLO"), "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn a_long_running_command_is_one_truncated_row() {
    let fixture = Fixture::new();
    let hl = fixture.open(None).await;
    let padding = "word ".repeat(80);
    let command =
        format!("echo OUT\"\"PUT_LONG; while [ ! -f go ]; do sleep 0.02; done # {padding}");
    fixture.model.push("", vec![shell("s1", &command)]);
    fixture.model.push("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "run long");
    let during = terminal
        .wait("the running row", |s| s.contains("· $ "))
        .await;
    let rows: Vec<&str> = during
        .lines()
        .filter(|line| line.contains("· $ "))
        .collect();
    assert_eq!(rows.len(), 1, "{during}");
    assert!(rows[0].chars().count() <= 70, "{during}");
    assert!(rows[0].contains('…'), "{during}");
    std::fs::write(fixture.path("work/go"), "").unwrap();
    within(running).await.unwrap().unwrap();
    terminal.shows("AFTERTOOL").await;
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn ctrl_o_mid_call_keeps_one_running_row_and_expands_the_result() {
    let fixture = Fixture::new();
    let hl = fixture.open(None).await;
    fixture
        .model
        .push("", vec![shell("s1", &waits_for("EXPAND", "go"))]);
    fixture.model.push("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "expand");
    terminal
        .wait("the running row", |s| s.contains("· $ "))
        .await;
    terminal.key("ctrl+o");
    let during = terminal
        .wait("the running row after ctrl+o", |s| s.contains("· $ "))
        .await;
    assert_eq!(count(&during, "· $ "), 1, "{during}");
    assert_eq!(count(&during, "EXPAND"), 1, "{during}");
    std::fs::write(fixture.path("work/go"), "").unwrap();
    within(running).await.unwrap().unwrap();
    let after = terminal.shows("AFTERTOOL").await;
    assert_eq!(count(&after, "OUTPUT_EXPAND"), 1, "{after}");
    assert_eq!(count(&after, "· $ "), 0, "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn escape_mid_call_shows_the_call_cancelled_once() {
    let fixture = Fixture::new();
    let hl = fixture.open(None).await;
    fixture
        .model
        .push("", vec![shell("s1", &waits_for("STOPPED", "never"))]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "stop it");
    terminal
        .wait("the running row", |s| s.contains("· $ "))
        .await;
    terminal.input.push(InputEvent::Escape);
    let _ = within(running).await.expect("turn task panicked");
    let after = terminal
        .wait("the cancelled row", |s| s.contains("interrupted"))
        .await;
    assert_eq!(count(&after, "· $ "), 0, "{after}");
    assert_eq!(count(&after, "× $ "), 1, "{after}");
    assert_eq!(count(&after, "STOPPED"), 1, "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn a_preset_that_draws_its_own_groups_shows_one_row() {
    let fixture = Fixture::new();
    let hl = fixture
        .open(Some(
            "{ dir = os.getenv('CARGO_MANIFEST_DIR'), plugins = { 'mote.queue', 'mote.activity', 'mote.tools', { 'mote.ui.presets', opts = { preset = 'quiet' } } } }",
        ))
        .await;
    fixture
        .model
        .push("", vec![shell("s1", &waits_for("PRESET", "go"))]);
    fixture.model.push("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "preset");
    let during = terminal
        .wait("the running row", |s| s.contains("PRESET"))
        .await;
    assert_eq!(count(&during, "PRESET"), 1, "{during}");
    std::fs::write(fixture.path("work/go"), "").unwrap();
    within(running).await.unwrap().unwrap();
    let after = terminal.shows("AFTERTOOL").await;
    assert_eq!(count(&after, "▸ \u{e795} shell"), 1, "{after}");
    assert_eq!(count(&after, "PRESET"), 0, "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn two_calls_in_one_reply_both_show_rows_and_run_in_order() {
    let fixture = Fixture::new();
    let hl = fixture.open(None).await;
    fixture.model.push(
        "",
        vec![
            shell("a", &waits_for("ALPHA", "go_a")),
            shell("b", "echo OUT\"\"PUT_BRAVO"),
        ],
    );
    fixture.model.push("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "run both");
    let both = terminal
        .wait("both rows", |s| s.contains("ALPHA") && s.contains("BRAVO"))
        .await;
    // Both calls are named by the reply, so both rows show; the first is
    // running and the second waits behind it.
    assert_eq!(count(&both, "· $ "), 2, "{both}");
    assert!(both.find("ALPHA") < both.find("BRAVO"), "{both}");
    assert_eq!(count(&both, "OUTPUT_"), 0, "{both}");

    std::fs::write(fixture.path("work/go_a"), "").unwrap();
    within(running).await.unwrap().unwrap();
    let after = terminal.shows("AFTERTOOL").await;
    assert_eq!(count(&after, "OUTPUT_ALPHA"), 1, "{after}");
    assert_eq!(count(&after, "OUTPUT_BRAVO"), 1, "{after}");
    assert_eq!(count(&after, "· $ "), 0, "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn a_resize_mid_call_redraws_the_same_running_row() {
    let fixture = Fixture::new();
    let hl = fixture.open(None).await;
    fixture
        .model
        .push("", vec![shell("s1", &waits_for("RESIZED", "go"))]);
    fixture.model.push("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "resize");
    terminal
        .wait("the running row", |s| s.contains("· $ "))
        .await;
    terminal.input.push(InputEvent::Resize {
        width: 40,
        height: 30,
    });
    let during = terminal
        .wait("the running row after resize", |s| s.contains("· $ "))
        .await;
    assert_eq!(count(&during, "· $ "), 1, "{during}");
    assert_eq!(count(&during, "RESIZED"), 1, "{during}");
    std::fs::write(fixture.path("work/go"), "").unwrap();
    within(running).await.unwrap().unwrap();
    let after = terminal.shows("AFTERTOOL").await;
    assert_eq!(count(&after, "OUTPUT_RESIZED"), 1, "{after}");
    assert_eq!(count(&after, "· $ "), 0, "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}

#[tokio::test]
async fn a_preset_switch_mid_call_keeps_one_row() {
    let fixture = Fixture::new();
    let hl = fixture
        .open(Some(
            "{ dir = os.getenv('CARGO_MANIFEST_DIR'), plugins = { 'mote.queue', 'mote.activity', 'mote.tools', { 'mote.ui.presets' } } }",
        ))
        .await;
    fixture
        .model
        .push("", vec![shell("s1", &waits_for("SWITCHED", "go"))]);
    fixture.model.push("AFTERTOOL", vec![]);
    let terminal = Terminal::start(&hl);
    let running = turn(&hl, "switch");
    terminal
        .wait("the running row", |s| s.contains("· $ "))
        .await;
    for character in "/preset quiet".chars() {
        terminal.input.push(InputEvent::Char(character));
    }
    terminal.input.push(InputEvent::Enter);
    terminal.input.push(InputEvent::Enter);
    let during = terminal
        .wait("the quiet look drawing the running call", |s| {
            s.contains("preset: quiet") && s.contains("SWITCHED")
        })
        .await;
    assert_eq!(count(&during, "SWITCHED"), 1, "{during}");
    std::fs::write(fixture.path("work/go"), "").unwrap();
    within(running).await.unwrap().unwrap();
    let after = terminal.shows("AFTERTOOL").await;
    assert_eq!(count(&after, "▸ \u{e795} shell"), 1, "{after}");
    assert_eq!(count(&after, "SWITCHED"), 0, "{after}");
    terminal.stop().await;
    hl.shutdown().await;
}
