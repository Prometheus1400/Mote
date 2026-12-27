//! Ctrl+O through the real terminal loop: a scripted model, the bundled
//! quiet preset, real native shell output and the JSONL store. Each toggle
//! is a replacement of the retained transcript; the test reads the trace.
//! No live models or network services are used.

#[path = "support/jsonl.rs"]
mod jsonl;
#[path = "support/scripted.rs"]
mod scripted;
#[path = "support/wait.rs"]
mod wait;

use mote::headless::PreparedRoute;
use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use mote::contracts::{Call, Event, Limits, Model, ModelAddress, ModelResolver, ResultOf, TurnId};
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::terminal::frontend::composer::KeyStroke;
use mote::terminal::frontend::theme::ColorCapability;
use mote::terminal::{
    CaptureSink, Clock, InputEvent, LoopConfig, ManualClock, SharedQueueInput, TraceEntry,
    WriteKind, run_terminal_with_theme,
};
use scripted::{Gate, QueueModel};
use serde_json::{Value, json};
use tempfile::TempDir;
use wait::{wait_for, within};

const SHELL_LINES: usize = 30;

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
    _root: TempDir,
    work: PathBuf,
    store_root: PathBuf,
    home: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        let root = TempDir::new().unwrap();
        let work = root.path().join("work");
        let store_root = root.path().join("store");
        let home = root.path().join("home");
        for dir in [&work, &store_root, &home] {
            std::fs::create_dir_all(dir).unwrap();
        }
        Fixture {
            _root: root,
            work,
            store_root,
            home,
        }
    }

    fn headless(&self, model: Arc<QueueModel>) -> Arc<PersistentHeadless> {
        let observe = Arc::new(move |_: TurnId, _: Event| {}) as mote::contracts::Observe;
        Arc::new(PersistentHeadless::new(PersistentConfig {
            init: Some(jsonl::init(&self.store_root, None)),
            home: Some(self.home.clone()),
            store_root: self.store_root.clone(),
            directory: self.work.clone(),
            route: Some(PreparedRoute {
                model: model as Arc<dyn Model>,
                resolver: Arc::new(TestResolver) as Arc<dyn ModelResolver>,
                limits: Limits {
                    window: 100_000,
                    reserve: 1_000,
                    framing: 100,
                },
            }),
            model_alias: None,
            observe,
        }))
    }
}

fn scripted_call(id: &str, name: &str, args: Value) -> Call {
    Call {
        id: id.to_string(),
        name: name.to_string(),
        args: args.to_string(),
    }
}

/// One answer that runs a shell command printing `SHELL_LINES` lines.
fn script_shell_turn(model: &QueueModel) {
    let command = format!("seq 1 {SHELL_LINES} | sed 's/^/shell-line-/'");
    model.reply(
        "",
        vec![scripted_call(
            "shell-1",
            "shell",
            json!({ "command": command }),
        )],
    );
    model.reply("final answer after the shell", vec![]);
}

fn loop_config() -> LoopConfig {
    LoopConfig {
        width: 80,
        height: 24,
        tick_interval: Duration::from_millis(1),
    }
}

fn ctrl_o() -> InputEvent {
    InputEvent::Key(KeyStroke::named("ctrl+o", None))
}

fn replaced_count(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> usize {
    trace
        .lock()
        .unwrap()
        .iter()
        .filter(|entry| entry.kind == WriteKind::Replaced)
        .count()
}

/// Final retained transcript as the terminal shows it: committed rows
/// folded with replacements in write order.
fn transcript(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> Vec<String> {
    let mut rows = Vec::new();
    for entry in trace.lock().unwrap().iter() {
        match entry.kind {
            WriteKind::Committed => rows.extend(entry.lines.clone()),
            WriteKind::Replaced => rows = entry.lines.clone(),
            _ => {}
        }
    }
    rows
}

fn count(rows: &[String], needle: &str) -> usize {
    rows.iter().filter(|row| row.contains(needle)).count()
}
fn live_contains(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
    trace
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|entry| entry.kind == WriteKind::Live)
        .is_some_and(|entry| entry.lines.iter().any(|line| line.contains(needle)))
}

/// A running terminal whose trace stays readable after it quits.
struct Running {
    input: SharedQueueInput,
    trace: Arc<Mutex<Vec<TraceEntry>>>,
    pointer_capture: Arc<Mutex<Vec<bool>>>,
    handle: tokio::task::JoinHandle<ResultOf<()>>,
}

impl Running {
    fn start(headless: &Arc<PersistentHeadless>) -> Running {
        let manual = Arc::new(ManualClock::new());
        let clock: Arc<dyn Clock> = manual.clone();
        let sink = CaptureSink::new(clock.clone());
        let trace = sink.trace_handle();
        let pointer_capture = sink.pointer_capture_handle();
        let input = SharedQueueInput::new();
        let handle = tokio::spawn(run_terminal_with_theme(
            Arc::clone(headless),
            input.clone(),
            sink,
            clock,
            loop_config(),
            None,
            ColorCapability::TrueColor,
        ));
        Running {
            input,
            trace,
            pointer_capture,
            handle,
        }
    }

    /// Press Ctrl+O and wait until its replacement has been written.
    async fn toggle(&self) {
        let before = replaced_count(&self.trace);
        self.input.push(ctrl_o());
        let trace = self.trace.clone();
        wait_for(move || replaced_count(&trace) > before).await;
    }

    async fn wait_committed(&self, needle: &str) {
        let trace = self.trace.clone();
        let needle = needle.to_string();
        wait_for(move || {
            trace.lock().unwrap().iter().any(|entry| {
                entry.kind == WriteKind::Committed
                    && entry.lines.iter().any(|line| line.contains(&needle))
            })
        })
        .await;
    }

    async fn finish(self) -> Vec<String> {
        let Running {
            input,
            trace,
            handle,
            ..
        } = self;
        input.push(InputEvent::InterruptKey);
        within(async {
            while !handle.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        handle.await.expect("terminal task panicked").unwrap();
        transcript(&trace)
    }
}

#[tokio::test]
async fn toggle_twice_leaves_the_committed_output_equal_to_a_fresh_collapsed_render() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    script_shell_turn(&model);
    let hl = fx.headless(Arc::clone(&model));
    within(hl.create("s1")).await.unwrap();
    within(hl.turn("run the shell".to_string())).await.unwrap();

    let fresh = {
        let term = Running::start(&hl);
        term.wait_committed("final answer after the shell").await;
        within(term.finish()).await
    };
    let term = Running::start(&hl);
    term.wait_committed("final answer after the shell").await;
    term.toggle().await;
    term.toggle().await;
    let twice = within(term.finish()).await;

    assert_eq!(count(&fresh, "earlier lines"), 1, "{fresh:?}");
    assert_eq!(
        twice, fresh,
        "two toggles must equal a fresh collapsed render"
    );
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn toggle_twice_while_the_turn_is_live_matches_a_fresh_render() {
    let fx = Fixture::new();
    let gate = Gate::new();
    let model = QueueModel::gated(Arc::clone(&gate), 1);
    script_shell_turn(&model);
    let hl = fx.headless(Arc::clone(&model));
    within(hl.create("s1")).await.unwrap();
    let turn_hl = Arc::clone(&hl);
    let turn = tokio::spawn(async move { turn_hl.turn("run the shell".to_string()).await });

    let term = Running::start(&hl);
    let trace = term.trace.clone();
    wait_for(move || live_contains(&trace, &format!("shell-line-{SHELL_LINES}"))).await;
    term.toggle().await;
    term.toggle().await;
    gate.release();
    within(turn).await.unwrap().unwrap();
    term.wait_committed("final answer after the shell").await;
    let live = {
        let trace = term.trace.clone();
        within(async move { transcript(&trace) }).await
    };
    let twice = within(term.finish()).await;

    let fresh_term = Running::start(&hl);
    fresh_term
        .wait_committed("final answer after the shell")
        .await;
    let fresh = within(fresh_term.finish()).await;
    assert_eq!(
        twice, fresh,
        "live toggles must end at a fresh render; live={live:?}"
    );
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn toggling_expansion_never_changes_pointer_capture() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    script_shell_turn(&model);
    let hl = fx.headless(Arc::clone(&model));
    within(hl.create("s1")).await.unwrap();
    within(hl.turn("run the shell".to_string())).await.unwrap();

    let term = Running::start(&hl);
    term.wait_committed("final answer after the shell").await;
    term.toggle().await;
    term.toggle().await;
    let capture = term.pointer_capture.lock().unwrap().clone();
    assert!(
        capture.is_empty(),
        "expansion is in place: no mouse capture change, got {capture:?}"
    );
    within(term.finish()).await;
    within(hl.shutdown()).await;
}
