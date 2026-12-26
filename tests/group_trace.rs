//! Phase 6D adjacent tool-call group regression (offline, ADR
//! 0080): a scripted model returns two adjacent tool calls in one
//! reply (`read` + `edit` against fixture files in the work dir,
//! executed by the real native tools), then a gated final-text
//! reply is held while the group is observed end to end through
//! the actual `run_terminal` over `PersistentHeadless`.
//!
//! Asserts, in order:
//!   1. while the final reply is held, the live frame shows the
//!      read summary and standalone edit diff for both calls with
//!      their settled outcomes, and the final text is absent;
//!   2. after a terminal resize, the latest live frame is stable:
//!      same rows and diff, zero new committed writes/lines from
//!      the resize itself;
//!   3. after releasing the final text, the rows and diff commit
//!      exactly once in call order before the final text, with no
//!      duplicate committed per-tool lines and no legacy per-call
//!      argument lines;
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
const READ_PATH: &str = "alpha.txt";
const EDIT_PATH: &str = "beta.txt";
const EDIT_REMOVED: &str = "recieve";
const EDIT_ADDED: &str = "receive";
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
            plugins.join("noop.lua"),
            "return { setup = function() end }\n",
        )
        .unwrap();
        let init = plugins.join("init.lua");
        std::fs::write(
            &init,
            "return {{name='bundled.store',opts={backend='jsonl'}}, \"./noop.lua\" }\n",
        )
        .unwrap();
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
        effort: None,
        replay: None,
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
        effort: None,
        replay: None,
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
            && latest_live_contains(&trace, READ_PATH)
            && latest_live_contains(&trace, EDIT_PATH)
            && latest_live_contains(&trace, EDIT_REMOVED)
            && latest_live_contains(&trace, EDIT_ADDED)
    })
    .await;
    let live_before = latest_live_frame(&trace).expect("live frame while final held");
    let committed_before_release = committed_lines(&trace);
    eprintln!(
        "[group-trace] held: read_live={} edit_live={} removed_live={} added_live={} committed_removed={} committed_added={} final_committed={}",
        count_containing(&live_before, READ_PATH),
        count_containing(&live_before, EDIT_PATH),
        count_containing(&live_before, EDIT_REMOVED),
        count_containing(&live_before, EDIT_ADDED),
        count_containing(&committed_before_release, EDIT_REMOVED),
        count_containing(&committed_before_release, EDIT_ADDED),
        count_containing(&committed_before_release, FINAL_TEXT),
    );
    assert_eq!(
        count_containing(&live_before, READ_PATH),
        1,
        "one read summary in live frame: {live_before:?}"
    );
    assert_eq!(
        count_containing(&live_before, EDIT_PATH),
        1,
        "one edit summary in live frame: {live_before:?}"
    );
    assert_eq!(
        count_containing(&live_before, EDIT_REMOVED),
        1,
        "removed edit line visible live once: {live_before:?}"
    );
    assert_eq!(
        count_containing(&live_before, EDIT_ADDED),
        1,
        "added edit line visible live once: {live_before:?}"
    );
    assert!(
        live_before
            .iter()
            .any(|line| line.contains("read") && line.contains(READ_PATH)),
        "read identity visible live: {live_before:?}"
    );
    assert!(
        live_before
            .iter()
            .any(|line| line.contains("edit") && line.contains(EDIT_PATH)),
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
        latest_live_contains(&trace, READ_PATH)
            && latest_live_contains(&trace, EDIT_PATH)
            && latest_live_contains(&trace, EDIT_REMOVED)
            && latest_live_contains(&trace, EDIT_ADDED)
    })
    .await;
    let live_resized = latest_live_frame(&trace).expect("live frame after resize");
    assert!(
        live_resized.iter().all(|line| line.chars().count() <= 40),
        "post-resize live frame rewrapped to width 40: {live_resized:?}"
    );
    assert_eq!(
        count_containing(&live_resized, READ_PATH),
        1,
        "read summary survives resize exactly once: {live_resized:?}"
    );
    assert_eq!(
        count_containing(&live_resized, EDIT_PATH),
        1,
        "edit summary survives resize exactly once: {live_resized:?}"
    );
    assert_eq!(
        count_containing(&live_resized, EDIT_REMOVED),
        1,
        "removed edit line survives resize exactly once: {live_resized:?}"
    );
    assert_eq!(
        count_containing(&live_resized, EDIT_ADDED),
        1,
        "added edit line survives resize exactly once: {live_resized:?}"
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
        count_containing(&committed, READ_PATH),
        1,
        "read summary committed exactly once: {committed:?}"
    );
    assert_eq!(
        count_containing(&committed, EDIT_PATH),
        1,
        "edit summary committed exactly once (no per-tool duplicate): {committed:?}"
    );
    assert_eq!(
        count_containing(&committed, EDIT_REMOVED),
        1,
        "removed edit line committed exactly once: {committed:?}"
    );
    assert_eq!(
        count_containing(&committed, EDIT_ADDED),
        1,
        "added edit line committed exactly once: {committed:?}"
    );
    assert!(
        !committed.iter().any(|line| line.contains("\"path\"")),
        "no legacy per-call argument lines committed: {committed:?}"
    );
    let read_at = position_of(&committed, READ_PATH).expect("read summary committed");
    let edit_at = position_of(&committed, EDIT_PATH).expect("edit summary committed");
    let removed_at = position_of(&committed, EDIT_REMOVED).expect("removed edit line committed");
    let added_at = position_of(&committed, EDIT_ADDED).expect("added edit line committed");
    let final_at = position_of(&committed, FINAL_TEXT).expect("final text committed");
    assert!(
        read_at < edit_at && edit_at < removed_at && edit_at < added_at,
        "group rows follow call and diff order: read@{read_at} edit@{edit_at} removed@{removed_at} added@{added_at}"
    );
    assert!(
        read_at < final_at && edit_at < final_at && added_at < final_at,
        "group committed before final text: read@{read_at} edit@{edit_at} added@{added_at} final@{final_at}"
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
