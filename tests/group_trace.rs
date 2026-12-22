//! Phase 6D adjacent tool-call group regression (offline, ADR
//! 0080): a scripted model returns two adjacent tool calls in one
//! reply (`read` + `edit` against fixture files in the work dir,
//! executed by the real native tools), then a gated final-text
//! reply is held while the group is observed end to end through
//! the actual `run_terminal` over `PersistentHeadless`.
//!
//! Asserts, in order:
//!   1. while the final reply is held, the live frame shows one
//!      group (`2 tool calls` header) containing both calls with
//!      their settled outcomes, and the final text is absent;
//!   2. after a terminal resize, the latest live frame is stable:
//!      same group header and both outcomes, zero new committed
//!      writes/lines from the resize itself;
//!   3. after releasing the final text, the group is committed
//!      exactly once (header + both outcome lines, before the
//!      final text), with no duplicate committed per-tool lines
//!      and no legacy per-call argument lines;
//!   4. both call identities reach the second model request.
//!
//! No sleeps: every wait is a bounded poll on an observable
//! barrier (gate started, live-frame contents, live-write counts,
//! confirmed store position) under a modest deadlock guard.
//!
//! Run: `CARGO_INCREMENTAL=0 cargo test --locked --test group_trace -- --nocapture`

use std::{
    collections::VecDeque,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use mote::contracts::{
    Call, CancelToken, Limits, Model, ModelAddress, ModelError, ModelResolver, Pending, Reply,
    Request, ResultOf,
};
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::terminal::{
    CaptureSink, Clock, InputEvent, LoopConfig, ManualClock, SharedQueueInput, TraceEntry,
    WriteKind, run_terminal,
};
use serde_json::json;
use tempfile::TempDir;
use tokio::sync::Notify;

const DEADLOCK: Duration = Duration::from_secs(30);

const ALPHA_MARKER: &str = "alpha-marker-content";
const EDIT_MARKER: &str = "Replaced 1 occurrence";
const GROUP_HEADER: &str = "2 tool calls";
const FINAL_TEXT: &str = "group-final-text";
// Seed (2) + user (1) + assistant calls reply (1) + two tool
// outcomes (2) + assistant final text (1).
const EXPECTED_THROUGH: u64 = 7;

async fn within<F: std::future::Future>(future: F) -> F::Output {
    tokio::time::timeout(DEADLOCK, future)
        .await
        .expect("deadlock guard expired")
}

/// Poll an observable barrier without sleeping.
async fn wait_for<F: Fn() -> bool>(condition: F) {
    within(async move {
        while !condition() {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

struct Gate {
    started: AtomicBool,
    released: AtomicBool,
    notify: Notify,
}

impl Gate {
    fn new() -> Arc<Gate> {
        Arc::new(Gate {
            started: AtomicBool::new(false),
            released: AtomicBool::new(false),
            notify: Notify::new(),
        })
    }

    async fn wait(&self) {
        self.started.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
        while !self.released.load(Ordering::SeqCst) {
            self.notify.notified().await;
        }
    }

    fn release(&self) {
        self.released.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }
}

struct ScriptedModel {
    gate: Arc<Gate>,
    replies: Mutex<VecDeque<Reply>>,
    attempts: AtomicUsize,
    captured: Mutex<Vec<Request>>,
}

impl ScriptedModel {
    fn new(gate: Arc<Gate>, replies: Vec<Reply>) -> Arc<ScriptedModel> {
        Arc::new(ScriptedModel {
            gate,
            replies: Mutex::new(VecDeque::from(replies)),
            attempts: AtomicUsize::new(0),
            captured: Mutex::new(Vec::new()),
        })
    }
}

impl Model for ScriptedModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        _cancel: CancelToken,
        _emit: Arc<dyn Fn(mote::contracts::Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let reply = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected model attempt: {:?}", req.input));
        self.captured.lock().unwrap().push((*req).clone());
        let held = self.attempts.fetch_add(1, Ordering::SeqCst) == 1;
        let gate = Arc::clone(&self.gate);
        Box::pin(async move {
            if held {
                gate.wait().await;
            }
            Ok(reply)
        })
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

fn committed_lines(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> Vec<String> {
    trace
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.kind == WriteKind::Committed)
        .flat_map(|e| e.lines.iter().cloned())
        .collect()
}

fn committed_counts(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> (usize, usize) {
    let entries = trace.lock().unwrap();
    let committed: Vec<&TraceEntry> = entries
        .iter()
        .filter(|e| e.kind == WriteKind::Committed)
        .collect();
    (
        committed.len(),
        committed.iter().map(|e| e.lines.len()).sum(),
    )
}

fn live_write_count(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> usize {
    trace
        .lock()
        .unwrap()
        .iter()
        .filter(|e| e.kind == WriteKind::Live)
        .count()
}

fn latest_live_frame(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> Option<Vec<String>> {
    trace
        .lock()
        .unwrap()
        .iter()
        .rev()
        .find(|e| e.kind == WriteKind::Live)
        .map(|e| e.lines.clone())
}

fn latest_live_contains(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
    latest_live_frame(trace).is_some_and(|frame| frame.iter().any(|line| line.contains(needle)))
}

fn count_containing(lines: &[String], needle: &str) -> usize {
    lines.iter().filter(|line| line.contains(needle)).count()
}

fn position_of(lines: &[String], needle: &str) -> Option<usize> {
    lines.iter().position(|line| line.contains(needle))
}

struct Fixture {
    _root: TempDir,
    store_root: PathBuf,
    work: PathBuf,
    home: PathBuf,
    init: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        let root = TempDir::new().unwrap();
        let work = root.path().join("work");
        let store_root = root.path().join("store");
        let home = root.path().join("home");
        let plugins = root.path().join("plugins");
        for dir in [&work, &store_root, &home, &plugins] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(work.join("alpha.txt"), format!("{ALPHA_MARKER}\n")).unwrap();
        std::fs::write(work.join("beta.txt"), "I recieve updates.\n").unwrap();
        std::fs::write(
            plugins.join("noop.luau"),
            "return { setup = function() end }\n",
        )
        .unwrap();
        let init = plugins.join("init.luau");
        std::fs::write(&init, "return { \"./noop.luau\" }\n").unwrap();
        let mut text = String::new();
        text.push_str(
            &json!({
                "mote_header": 1,
                "id": "s1",
                "directory": work.to_string_lossy(),
            })
            .to_string(),
        );
        text.push('\n');
        text.push_str(&json!({"pos": 1, "entry": {"kind": "user", "text": "u1"}}).to_string());
        text.push('\n');
        text.push_str(
            &json!({
                "pos": 2,
                "entry": {"kind": "assistant", "reply": {"text": "seed-tail-2", "calls": []}},
            })
            .to_string(),
        );
        text.push('\n');
        std::fs::write(store_root.join("s1.jsonl"), text).unwrap();
        Fixture {
            _root: root,
            store_root,
            work,
            home,
            init,
        }
    }

    fn headless(&self, model: Arc<ScriptedModel>) -> Arc<PersistentHeadless> {
        let observe: mote::contracts::Observe = Arc::new(|_turn, _event| {});
        Arc::new(PersistentHeadless::new(PersistentConfig {
            init: Some(self.init.clone()),
            home: Some(self.home.clone()),
            store_root: self.store_root.clone(),
            directory: self.work.clone(),
            model: model as Arc<dyn Model>,
            resolver: Arc::new(TestResolver) as Arc<dyn ModelResolver>,
            model_alias: None,
            limits: Limits {
                window: 1_000_000,
                reserve: 1_000,
                framing: 100,
            },
            observe,
        }))
    }
}

fn call(id: &str, name: &str, args: serde_json::Value) -> Call {
    Call {
        id: id.to_string(),
        name: name.to_string(),
        args: args.to_string(),
    }
}

#[tokio::test]
async fn adjacent_calls_render_as_one_group_live_then_committed() {
    let fx = Fixture::new();
    let gate = Gate::new();
    let calls_reply = Reply {
        usage: None,
        metadata: None,
        text: String::new(),
        calls: vec![
            call("call-alpha", "read", json!({"path": "alpha.txt"})),
            call(
                "call-edit",
                "edit",
                json!({"path": "beta.txt", "old": "recieve", "new": "receive"}),
            ),
        ],
    };
    let final_reply = Reply {
        usage: None,
        metadata: None,
        text: FINAL_TEXT.to_string(),
        calls: Vec::new(),
    };
    let model = ScriptedModel::new(Arc::clone(&gate), vec![calls_reply, final_reply]);
    let hl = fx.headless(model.clone());
    within(hl.resume("s1")).await.unwrap();
    assert!(
        hl.ui_host().is_some(),
        "UI host must be open after resume for bridge-owned tool rows"
    );

    let manual = Arc::new(ManualClock::new());
    let clock: Arc<dyn Clock> = manual.clone();
    let sink = CaptureSink::new(clock);
    let trace = sink.trace_handle();
    let input = SharedQueueInput::new();
    let handle = tokio::spawn(run_terminal(
        Arc::clone(&hl),
        input.clone(),
        sink,
        manual.clone() as Arc<dyn Clock>,
        LoopConfig {
            width: 80,
            height: 24,
            tick_interval: Duration::from_secs(3_600),
        },
    ));

    for ch in "inspect both files".chars() {
        input.push(InputEvent::Char(ch));
    }
    input.push(InputEvent::Enter);

    wait_for(|| {
        gate.started.load(Ordering::SeqCst)
            && latest_live_contains(&trace, GROUP_HEADER)
            && latest_live_contains(&trace, ALPHA_MARKER)
            && latest_live_contains(&trace, EDIT_MARKER)
    })
    .await;
    let live_before = latest_live_frame(&trace).expect("live frame while final held");
    let committed_before_release = committed_lines(&trace);
    eprintln!(
        "[group-trace] held: header_live={} alpha_live={} edit_live={} committed_alpha={} committed_edit={} final_committed={}",
        count_containing(&live_before, GROUP_HEADER),
        count_containing(&live_before, ALPHA_MARKER),
        count_containing(&live_before, EDIT_MARKER),
        count_containing(&committed_before_release, ALPHA_MARKER),
        count_containing(&committed_before_release, EDIT_MARKER),
        count_containing(&committed_before_release, FINAL_TEXT),
    );
    assert_eq!(
        count_containing(&live_before, GROUP_HEADER),
        1,
        "one group header in live frame: {live_before:?}"
    );
    assert!(
        live_before.iter().any(|line| line.contains("read")),
        "read identity visible live: {live_before:?}"
    );
    assert!(
        live_before.iter().any(|line| line.contains("edit")),
        "edit identity visible live: {live_before:?}"
    );
    assert_eq!(
        count_containing(&committed_before_release, FINAL_TEXT),
        0,
        "final text must not commit while its reply is held"
    );

    let (cw0, cl0) = committed_counts(&trace);
    let lw0 = live_write_count(&trace);
    input.push(InputEvent::Resize {
        width: 40,
        height: 24,
    });
    wait_for(|| live_write_count(&trace) > lw0).await;
    wait_for(|| {
        latest_live_contains(&trace, GROUP_HEADER)
            && latest_live_contains(&trace, ALPHA_MARKER)
            && latest_live_contains(&trace, EDIT_MARKER)
    })
    .await;
    let live_resized = latest_live_frame(&trace).expect("live frame after resize");
    assert!(
        live_resized.iter().all(|line| line.chars().count() <= 40),
        "post-resize live frame rewrapped to width 40: {live_resized:?}"
    );
    assert_eq!(
        count_containing(&live_resized, GROUP_HEADER),
        1,
        "group header survives resize exactly once: {live_resized:?}"
    );
    assert_eq!(
        committed_counts(&trace),
        (cw0, cl0),
        "resize committed no new writes/lines"
    );

    gate.release();
    wait_for(|| !hl.is_busy() && hl.confirmed_through() == EXPECTED_THROUGH).await;
    // Session confirmation can race the frontend: also wait until
    // the final text is actually committed to the trace before
    // reading it, so the committed-order asserts below cannot
    // observe a half-rendered turn.
    wait_for(|| {
        committed_lines(&trace)
            .iter()
            .any(|line| line.contains(FINAL_TEXT))
    })
    .await;
    assert_eq!(
        model.captured.lock().unwrap().len(),
        2,
        "exactly two attempts"
    );

    let committed = committed_lines(&trace);
    eprintln!("[group-trace] committed={committed:?}");
    assert_eq!(
        count_containing(&committed, FINAL_TEXT),
        1,
        "final text committed exactly once: {committed:?}"
    );
    assert_eq!(
        count_containing(&committed, GROUP_HEADER),
        1,
        "group header committed exactly once: {committed:?}"
    );
    assert_eq!(
        count_containing(&committed, ALPHA_MARKER),
        1,
        "alpha outcome committed exactly once (no per-tool duplicate): {committed:?}"
    );
    assert_eq!(
        count_containing(&committed, EDIT_MARKER),
        1,
        "edit outcome committed exactly once (no per-tool duplicate): {committed:?}"
    );
    assert!(
        !committed.iter().any(|line| line.contains("\"path\"")),
        "no legacy per-call argument lines committed: {committed:?}"
    );
    let header_at = position_of(&committed, GROUP_HEADER).expect("group header committed");
    let alpha_at = position_of(&committed, ALPHA_MARKER).expect("alpha outcome committed");
    let edit_at = position_of(&committed, EDIT_MARKER).expect("edit outcome committed");
    let final_at = position_of(&committed, FINAL_TEXT).expect("final text committed");
    assert!(
        header_at < alpha_at && header_at < edit_at,
        "group rows follow their header: header@{header_at} alpha@{alpha_at} edit@{edit_at}"
    );
    assert!(
        alpha_at < final_at && edit_at < final_at,
        "group committed before final text: alpha@{alpha_at} edit@{edit_at} final@{final_at}"
    );

    let captured = model.captured.lock().unwrap();
    let second = format!("{:?}", captured[1]);
    assert!(
        second.contains("call-alpha") && second.contains("call-edit"),
        "second request carries both call identities: {second}"
    );
    drop(captured);

    input.push(InputEvent::InterruptKey);
    within(async {
        while !handle.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    handle.await.expect("terminal task panicked").unwrap();
}
