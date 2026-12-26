//! Phase 6D spinner trace (offline, ADR 0080): the same seeded
//! histories as `experiments/03-inline-terminal-rendering/
//! release_probe.py` (10 vs 10000 entries, alternating user /
//! assistant records, final `seed-tail-<n>` marker) driven through
//! the actual `run_terminal` over the real `PersistentHeadless`
//! session port, a held (gated) scripted model, `ManualClock`, and
//! `CaptureSink`.
//!
//! The loop's own spinner interval is parked (3600s) so every live
//! redraw between snapshots comes from an explicit
//! `InputEvent::Tick` under test control — no sleeps anywhere: all
//! waits are bounded polls on observable barriers (model gate
//! started, seeded-tail line committed, live-write counts) under a
//! deadlock guard. The tick baseline is non-vacuous: before it, an
//! unrelated disk widget must already have rendered (its live
//! trace line visible and its render counter > 0), and each of the
//! three manual ticks must advance that widget zero times while
//! the spinner glyph in the live frame changes every tick, with
//! exactly three live writes and zero committed writes/lines.
//!
//! Run: `CARGO_INCREMENTAL=0 cargo test --locked --test spinner_trace -- --nocapture`
//! The `[spinner-trace]` lines are the measurement output.

#[path = "support/jsonl.rs"]
mod jsonl;

use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use mote::contracts::{
    CancelToken, Limits, Model, ModelAddress, ModelError, ModelResolver, Pending, Reply, Request,
    ResultOf,
};
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::terminal::{
    CaptureSink, Clock, InputEvent, LoopConfig, ManualClock, SharedQueueInput, TraceEntry,
    WriteKind, run_terminal,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::Notify;

const DEADLOCK: Duration = Duration::from_secs(120);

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

// ---------------------------------------------------------------------
// Seeded histories (same shape as release_probe.py: header + one
// JSON RecordData per line, contiguous positions from 1).
// ---------------------------------------------------------------------

fn seed_store(store_root: &Path, work: &Path, entries: usize) {
    assert!(entries >= 2 && entries % 2 == 0);
    std::fs::create_dir_all(store_root).unwrap();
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
    let mut pos = 0u64;
    for i in 1..=(entries / 2) {
        pos += 1;
        text.push_str(
            &json!({"pos": pos, "entry": {"kind": "user", "text": format!("u{i}")}}).to_string(),
        );
        text.push('\n');
        pos += 1;
        let body = if pos as usize == entries {
            format!("seed-tail-{entries}")
        } else {
            format!("a{i}")
        };
        text.push_str(
            &json!({
                "pos": pos,
                "entry": {"kind": "assistant", "reply": {"text": body, "calls": []}},
            })
            .to_string(),
        );
        text.push('\n');
    }
    std::fs::write(store_root.join("s1.jsonl"), text).unwrap();
}

const WIDGET_LUA: &str = r#"return { setup = function()
    local renders = 0
    mote.register_view({ id = "probe", area = "above-composer", focusable = false,
        render = function(arg)
            renders = renders + 1
            return { lines = { "probe-widget renders=" .. renders } }
        end })
    mote.register_action("probe-count", function() return renders end,
        { scope = "global" })
end }"#;

// ---------------------------------------------------------------------
// Held scripted model: one gated attempt, panics on any extra.
// ---------------------------------------------------------------------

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

struct HeldModel {
    gate: Arc<Gate>,
    replies: Mutex<VecDeque<Reply>>,
    captured: Mutex<Vec<Request>>,
}

impl HeldModel {
    fn new(gate: Arc<Gate>, reply: Reply) -> Arc<HeldModel> {
        Arc::new(HeldModel {
            gate,
            replies: Mutex::new(VecDeque::from([reply])),
            captured: Mutex::new(Vec::new()),
        })
    }
}

impl Model for HeldModel {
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
        let gate = Arc::clone(&self.gate);
        Box::pin(async move {
            gate.wait().await;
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

// ---------------------------------------------------------------------
// Trace helpers.
// ---------------------------------------------------------------------

fn trace_counts(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> (usize, usize, usize, usize) {
    let entries = trace.lock().unwrap();
    let committed: Vec<&TraceEntry> = entries
        .iter()
        .filter(|e| e.kind == WriteKind::Committed)
        .collect();
    let live: Vec<&TraceEntry> = entries
        .iter()
        .filter(|e| e.kind == WriteKind::Live)
        .collect();
    (
        committed.len(),
        committed.iter().map(|e| e.lines.len()).sum(),
        live.len(),
        live.iter().map(|e| e.lines.len()).sum(),
    )
}

fn trace_contains(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
    trace
        .lock()
        .unwrap()
        .iter()
        .any(|e| e.lines.iter().any(|line| line.contains(needle)))
}

fn trace_live_contains(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
    trace
        .lock()
        .unwrap()
        .iter()
        .any(|e| e.kind == WriteKind::Live && e.lines.iter().any(|line| line.contains(needle)))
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

/// Braille spinner sequence shared by the core (`SPINNER` in
/// `src/frontend/core.rs`) and the bundled status widget; a tick
/// advances it by one frame.
const SPINNER_GLYPHS: [char; 10] = [
    '\u{280b}', '\u{2819}', '\u{2839}', '\u{2838}', '\u{283c}', '\u{2834}', '\u{2826}', '\u{2827}',
    '\u{2807}', '\u{280f}',
];

fn spinner_glyph_in_frame(frame: &[String]) -> Option<char> {
    frame
        .iter()
        .flat_map(|line| line.chars())
        .find(|c| SPINNER_GLYPHS.contains(c))
}

async fn probe_callbacks(hl: &PersistentHeadless) -> i64 {
    let loaded = hl
        .ui_host()
        .expect("VM opened after resume: probe widget must be loaded");
    let action = loaded
        .action_registrations()
        .into_iter()
        .find(|a| a.action_name == "probe-count")
        .expect("probe-count action registered by disk widget");
    let value = loaded
        .invoke_action(&action.owner, "probe-count", vec![json!({})], None)
        .await
        .expect("probe-count invokes");
    value.as_i64().unwrap_or(-1)
}

fn typed_events(text: &str) -> Vec<InputEvent> {
    let mut events: Vec<InputEvent> = text.chars().map(InputEvent::Char).collect();
    events.push(InputEvent::Enter);
    events
}

struct Fixture {
    _root: TempDir,
    store_root: PathBuf,
    work: PathBuf,
    home: PathBuf,
    init: PathBuf,
}

impl Fixture {
    fn new(entries: usize) -> Fixture {
        let root = TempDir::new().unwrap();
        let work = root.path().join("work");
        let store_root = root.path().join("store");
        let home = root.path().join("home");
        let plugins = root.path().join("plugins");
        for dir in [&work, &store_root, &home, &plugins] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(plugins.join("probe_widget.lua"), WIDGET_LUA).unwrap();
        let init = plugins.join("init.lua");
        std::fs::write(&init, "return { \"./probe_widget.lua\" }\n").unwrap();
        seed_store(&store_root, &work, entries);
        Fixture {
            _root: root,
            store_root,
            work,
            home,
            init,
        }
    }

    fn headless(&self, model: Arc<HeldModel>) -> Arc<PersistentHeadless> {
        let observe: mote::contracts::Observe = Arc::new(|_turn, _event| {});
        Arc::new(PersistentHeadless::new(PersistentConfig {
            init: Some(jsonl::init(&self.store_root, Some(self.init.clone()))),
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

async fn run_history(entries: usize) {
    let fx = Fixture::new(entries);
    let gate = Gate::new();
    let model = HeldModel::new(
        Arc::clone(&gate),
        Reply {
            effort: None,
            replay: None,
            usage: None,
            metadata: None,
            text: "trace reply".to_string(),
            calls: Vec::new(),
        },
    );
    let hl = fx.headless(model.clone());
    within(hl.resume("s1")).await.unwrap();

    // The disk widget plugin loaded through the real init.
    let loaded = hl.ui_host().expect("ui host after resume");
    assert!(
        loaded
            .view_registrations()
            .iter()
            .any(|v| v.view_id == "probe"),
        "probe widget view registered: {:?}",
        loaded.view_registrations()
    );
    drop(loaded);

    let manual = Arc::new(ManualClock::new());
    let clock: Arc<dyn Clock> = manual.clone();
    let sink = CaptureSink::new(clock);
    let trace = sink.trace_handle();
    let input = SharedQueueInput::new();
    // Manual ticks only: park the loop interval far beyond the
    // guard so every live redraw below is one explicit Tick input.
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

    for event in typed_events("trace probe") {
        input.push(event);
    }
    // Barriers: the held attempt has started AND initial paging has
    // committed the seeded tail, so tick snapshots cannot race a
    // late history commit.
    let tail = format!("seed-tail-{entries}");
    wait_for(|| gate.started.load(Ordering::SeqCst) && trace_contains(&trace, &tail)).await;

    // Non-vacuous baseline: the unrelated disk widget must actually
    // have rendered into a live frame (and run its callback) before
    // any tick is measured. Without loop view integration this
    // barrier is never reached and the deadlock guard fails red.
    wait_for(|| trace_live_contains(&trace, "probe-widget renders=")).await;
    assert!(
        trace_live_contains(&trace, "probe-widget renders="),
        "probe widget line not visible in any live frame before baseline"
    );
    let cb0 = probe_callbacks(&hl).await;
    assert!(
        cb0 > 0,
        "probe widget render counter is {cb0} before baseline: \
         widget never rendered, tick comparison would be vacuous"
    );
    let (cw0, cl0, lw0, ll0) = trace_counts(&trace);
    let mut tick_glyphs: Vec<char> = Vec::new();
    for tick in 1..=3 {
        manual.advance(Duration::from_millis(120));
        input.push(InputEvent::Tick);
        wait_for(|| trace_counts(&trace).2 >= lw0 + tick).await;
        let frame =
            latest_live_frame(&trace).unwrap_or_else(|| panic!("no live frame after tick {tick}"));
        let glyph = spinner_glyph_in_frame(&frame).unwrap_or_else(|| {
            panic!("no spinner glyph in live frame after tick {tick}: {frame:?}")
        });
        tick_glyphs.push(glyph);
    }
    let (cw1, cl1, lw1, ll1) = trace_counts(&trace);
    let cb1 = probe_callbacks(&hl).await;
    eprintln!(
        "[spinner-trace] entries={entries} live_writes={lw0}->{lw1} \
         live_lines={ll0}->{ll1} committed_writes={cw0}->{cw1} \
         committed_lines={cl0}->{cl1} unrelated_callbacks={cb0}->{cb1} \
         delta_callbacks={} spinner_glyphs={tick_glyphs:?}",
        cb1 - cb0
    );
    assert!(
        tick_glyphs.windows(2).all(|pair| pair[0] != pair[1]),
        "spinner glyph did not change between ticks: {tick_glyphs:?}"
    );
    assert_eq!(lw1, lw0 + 3, "exactly one live redraw per manual tick");
    assert_eq!(
        (cw1, cl1),
        (cw0, cl0),
        "spinner ticks committed zero writes/lines at {entries} entries"
    );
    assert_eq!(cb1, cb0, "unrelated widget callback ran during ticks");

    // Release the held reply; the turn lands exactly two entries.
    gate.release();
    wait_for(|| !hl.is_busy() && hl.confirmed_through() == (entries + 2) as u64).await;
    assert_eq!(model.captured.lock().unwrap().len(), 1);

    // Quit on the idle, empty composer.
    input.push(InputEvent::InterruptKey);
    within(async {
        while !handle.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    handle.await.expect("terminal task panicked").unwrap();
}

#[tokio::test]
async fn spinner_ticks_short_vs_long_history() {
    run_history(10).await;
    run_history(10_000).await;
}

// Keep the JSON import used even if fixture shapes evolve.
#[allow(dead_code)]
fn _value_shape() -> Value {
    json!({"kind": "user"})
}
