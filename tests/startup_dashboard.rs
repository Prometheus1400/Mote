//! Strictly offline startup dashboard lifecycle coverage: bundled and
//! replaceable `mote.register_ui_startup`, fresh-vs-resumed eligibility, dismissal and
//! latch behavior, width/height safety, and full composer band padding.

#[path = "support/jsonl.rs"]
mod jsonl;

use std::{
    collections::VecDeque,
    future::Future,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use mote::contracts::{
    CallActivity, CallState, Entry, ExtensionEntry, InvokeOutcome, Limits, LiveEvent, Model,
    ModelAddress, ModelError, ModelResolver, Pending, Phase, Preview, Record, Reply, Request,
    ResultOf, Snapshot,
};
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::terminal::frontend::core::TerminalCore;
use mote::terminal::frontend::session_port::SessionPort;
use mote::terminal::frontend::styled::StyledLine;
use mote::terminal::frontend::theme::ColorCapability;
use mote::terminal::{
    CaptureSink, Clock, Effect, InputEvent, LoopConfig, ManualClock, SharedQueueInput, TraceEntry,
    TypedTraceEntry, WriteKind, display_width, run_terminal_with_theme,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const DEADLOCK: Duration = Duration::from_secs(20);

const FRESH_MARKERS: [&str; 4] = [
    "Mote ",
    "cwd ",
    "model ",
    "/model choose model   /help commands",
];

async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(DEADLOCK, future)
        .await
        .expect("deadlock guard expired")
}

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
    notify: tokio::sync::Notify,
}

impl Gate {
    fn new() -> Arc<Gate> {
        Arc::new(Gate {
            started: AtomicBool::new(false),
            released: AtomicBool::new(false),
            notify: tokio::sync::Notify::new(),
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

struct QueueModel {
    queue: Mutex<VecDeque<Reply>>,
    captured: Mutex<Vec<Request>>,
    attempts: AtomicUsize,
    gate: Option<Arc<Gate>>,
}

impl QueueModel {
    fn new() -> Arc<QueueModel> {
        Arc::new(Self {
            queue: Mutex::new(VecDeque::new()),
            captured: Mutex::new(Vec::new()),
            attempts: AtomicUsize::new(0),
            gate: None,
        })
    }

    fn gated(gate: Arc<Gate>) -> Arc<QueueModel> {
        Arc::new(Self {
            queue: Mutex::new(VecDeque::new()),
            captured: Mutex::new(Vec::new()),
            attempts: AtomicUsize::new(0),
            gate: Some(gate),
        })
    }

    fn reply(&self, text: &str) {
        self.queue.lock().unwrap().push_back(Reply {
            effort: None,
            replay: None,
            usage: None,
            metadata: None,
            text: text.to_string(),
            calls: Vec::new(),
        });
    }

    fn requests(&self) -> Vec<Request> {
        self.captured.lock().unwrap().clone()
    }

    fn check_exhausted(&self) {
        let remaining = self.queue.lock().unwrap().len();
        assert_eq!(remaining, 0, "{remaining} scripted attempt(s) never used");
    }
}

impl Model for QueueModel {
    fn attempt(
        &self,
        req: Arc<Request>,
        _cancel: mote::contracts::CancelToken,
        _emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        self.attempts.fetch_add(1, Ordering::SeqCst);
        let reply = self
            .queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected model attempt: {:?}", req.input));
        self.captured.lock().unwrap().push((*req).clone());
        let gate = self.gate.clone();
        Box::pin(async move {
            if let Some(gate) = gate {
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

struct Fixture {
    root: TempDir,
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
            root,
            work,
            store_root,
            home,
        }
    }

    fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.root.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    }

    fn headless_with_init(
        &self,
        model: Arc<QueueModel>,
        init: Option<PathBuf>,
    ) -> Arc<PersistentHeadless> {
        Arc::new(PersistentHeadless::new(PersistentConfig {
            init: Some(jsonl::init(&self.store_root, init)),
            home: Some(self.home.clone()),
            store_root: self.store_root.clone(),
            directory: self.work.clone(),
            model: model as Arc<dyn Model>,
            resolver: Arc::new(TestResolver) as Arc<dyn ModelResolver>,
            model_alias: None,
            limits: Limits {
                window: 100_000,
                reserve: 1_000,
                framing: 100,
            },
            observe: Arc::new(|_, _| {}),
        }))
    }

    fn headless(&self, model: Arc<QueueModel>) -> Arc<PersistentHeadless> {
        self.headless_with_init(model, None)
    }
}

fn records(store_root: &Path, filename: &str) -> Vec<Value> {
    let text = std::fs::read_to_string(store_root.join(filename)).expect("session JSONL");
    let mut lines = text.lines();
    let header: Value = serde_json::from_str(lines.next().expect("header line")).unwrap();
    assert_eq!(header["mote_header"], json!(1));
    lines
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("record line"))
        .collect()
}

fn loop_config(width: u16, height: u16) -> LoopConfig {
    LoopConfig {
        width,
        height,
        tick_interval: Duration::from_millis(1),
    }
}

struct Terminal {
    trace: Arc<Mutex<Vec<TraceEntry>>>,
    typed: Arc<Mutex<Vec<TypedTraceEntry>>>,
    input: SharedQueueInput,
    handle: tokio::task::JoinHandle<ResultOf<()>>,
}

impl Terminal {
    fn start(headless: Arc<PersistentHeadless>, width: u16, height: u16) -> Terminal {
        let manual = Arc::new(ManualClock::new());
        let clock: Arc<dyn Clock> = manual;
        let sink = CaptureSink::new(clock.clone());
        let trace = sink.trace_handle();
        let typed = sink.typed_trace_handle();
        let input = SharedQueueInput::new();
        let handle = tokio::spawn(run_terminal_with_theme(
            headless,
            input.clone(),
            sink,
            clock,
            loop_config(width, height),
            None,
            ColorCapability::TrueColor,
        ));
        Terminal {
            trace,
            typed,
            input,
            handle,
        }
    }

    fn latest_live(&self) -> Vec<StyledLine> {
        self.typed
            .lock()
            .unwrap()
            .iter()
            .rev()
            .find(|entry| entry.kind == WriteKind::Live)
            .map(|entry| entry.lines.clone())
            .unwrap_or_default()
    }

    fn live_count(&self) -> usize {
        self.typed
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Live)
            .count()
    }

    async fn wait_live<F: Fn(&[StyledLine]) -> bool>(&self, condition: F) {
        let typed = Arc::clone(&self.typed);
        let snapshot = Arc::clone(&self.typed);
        if tokio::time::timeout(DEADLOCK, async move {
            loop {
                let matched = typed
                    .lock()
                    .unwrap()
                    .iter()
                    .rev()
                    .find(|entry| entry.kind == WriteKind::Live)
                    .is_some_and(|entry| condition(&entry.lines));
                if matched {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .is_err()
        {
            let lives: Vec<Vec<String>> = snapshot
                .lock()
                .unwrap()
                .iter()
                .filter(|entry| entry.kind == WriteKind::Live)
                .map(|entry| {
                    entry
                        .lines
                        .iter()
                        .map(StyledLine::plain_text)
                        .collect::<Vec<_>>()
                })
                .collect();
            panic!("wait_live timeout; lives: {lives:?}");
        }
    }

    async fn wait_new_live<F: Fn(&[StyledLine]) -> bool>(&self, after_count: usize, condition: F) {
        let typed = Arc::clone(&self.typed);
        let snapshot = Arc::clone(&self.typed);
        if tokio::time::timeout(DEADLOCK, async move {
            loop {
                let matched = typed
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|entry| entry.kind == WriteKind::Live)
                    .nth(after_count)
                    .is_some_and(|entry| condition(&entry.lines));
                if matched {
                    return;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .is_err()
        {
            let lives: Vec<Vec<String>> = snapshot
                .lock()
                .unwrap()
                .iter()
                .filter(|entry| entry.kind == WriteKind::Live)
                .map(|entry| {
                    entry
                        .lines
                        .iter()
                        .map(StyledLine::plain_text)
                        .collect::<Vec<_>>()
                })
                .collect();
            panic!("wait_new_live timeout after {after_count}: {lives:?}");
        }
    }

    fn type_text(&self, text: &str) {
        for ch in text.chars() {
            self.input.push(InputEvent::Char(ch));
        }
    }

    async fn finish(self) {
        within(async move {
            for _ in 0..10_000 {
                self.input.push(InputEvent::InterruptKey);
                tokio::task::yield_now().await;
                if self.handle.is_finished() {
                    self.handle.await.unwrap().unwrap();
                    return;
                }
            }
            panic!("terminal did not finish after interrupt");
        })
        .await;
    }
}

fn row_texts(lines: &[StyledLine]) -> Vec<String> {
    lines.iter().map(StyledLine::plain_text).collect()
}

fn has_exact_row(lines: &[StyledLine], row: &str) -> bool {
    lines.iter().any(|line| line.plain_text() == row)
}

fn is_unpainted_blank(line: &StyledLine) -> bool {
    line.plain_text().is_empty()
        && line.background.is_none()
        && line.spans.iter().all(|span| span.background.is_none())
}

fn is_painted_band(line: &StyledLine) -> bool {
    line.background
        .as_ref()
        .is_some_and(|token| token.as_str() == "message.userBackground")
        || line.spans.iter().any(|span| {
            span.background
                .as_ref()
                .is_some_and(|token| token.as_str() == "message.userBackground")
        })
}

fn band_metrics(lines: &[StyledLine]) -> (usize, usize) {
    let start = lines
        .iter()
        .position(is_painted_band)
        .expect("composer painted band exists");
    let rows = lines[start..]
        .iter()
        .take_while(|line| is_painted_band(line))
        .count();
    (start, rows)
}

fn assert_rows_fit(lines: &[StyledLine], width: u16, context: &str) {
    for line in lines {
        let text = line.plain_text();
        let measured = display_width(&text);
        assert!(
            measured <= usize::from(width),
            "{context}: row overflows {width} columns ({measured}): {text:?}"
        );
    }
}

fn fresh_snapshot() -> Snapshot {
    Snapshot {
        session: Some("startup-session".to_string()),
        turn: None,
        phase: Phase::Idle,
        step: 0,
        attempt: 0,
        through: 0,
        confirmed_through: 0,
        pending_input: Vec::new(),
        partial_reply: String::new(),
        provisional_tool: None,
        calls: Vec::new(),
        effort: Default::default(),
    }
}

#[tokio::test]
async fn fresh_bundled_startup_is_ephemeral_adaptive_and_keeps_full_composer_band() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("STARTUP_PROMPT_ANSWER");
    let hl = fx.headless(Arc::clone(&model));
    within(hl.create("s1")).await.unwrap();
    assert!(SessionPort::session_fresh(&*hl));
    assert!(records(&fx.store_root, "s1.jsonl").is_empty());

    let terminal = Terminal::start(Arc::clone(&hl), 40, 24);
    terminal
        .wait_live(|lines| {
            FRESH_MARKERS
                .iter()
                .all(|marker| row_texts(lines).iter().any(|row| row.contains(marker)))
        })
        .await;
    let initial = terminal.latest_live();
    let initial_rows = row_texts(&initial);
    assert_rows_fit(&initial, 40, "fresh 40x24");
    assert!(
        initial_rows
            .iter()
            .any(|row| row.contains("model scripted")),
        "cached model fact is shown without model discovery: {initial_rows:?}"
    );
    assert!(
        initial_rows
            .iter()
            .any(|row| row.contains("connection scripted")),
        "cached connection fact is shown: {initial_rows:?}"
    );
    assert!(initial_rows.iter().any(|row| row.contains("cwd ")));
    assert!(
        initial_rows
            .iter()
            .any(|row| row == "/model choose model   /help commands"),
        "wide enough width uses the compact one-line hint: {initial_rows:?}"
    );
    assert_eq!(
        initial_rows
            .iter()
            .filter(|row| row.contains("choose model"))
            .count(),
        1,
        "startup hint is not duplicated"
    );
    let (band_start, band_rows) = band_metrics(&initial);
    assert_eq!(
        band_rows, 3,
        "fresh empty startup keeps the full painted composer band: {initial_rows:?}"
    );
    assert!(
        initial[band_start].plain_text().is_empty()
            && initial[band_start + 1].plain_text().contains('▏')
            && initial[band_start + 2].plain_text().is_empty(),
        "fresh composer band has painted top, content and bottom rows: {initial_rows:?}"
    );
    assert!(
        band_start >= 1 && is_unpainted_blank(&initial[band_start - 1]),
        "one unpainted separator between dashboard and composer: {initial_rows:?}"
    );
    assert!(
        initial_rows.iter().any(|row| row.contains('▏')),
        "caret remains accessible in the compact band: {initial_rows:?}"
    );
    assert!(
        terminal
            .trace
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .all(|entry| entry
                .lines
                .iter()
                .all(|line| !line.contains("choose model"))),
        "startup is live-only and never committed to scrollback"
    );
    assert!(model.requests().is_empty(), "no model work before input");
    assert!(records(&fx.store_root, "s1.jsonl").is_empty());

    for (width, height, check) in [(57u16, 12u16, 0u8), (100, 24, 0), (24, 12, 1), (40, 8, 2)] {
        let before_resize = terminal.live_count();
        terminal.input.push(InputEvent::Resize { width, height });
        terminal
            .wait_new_live(before_resize, |lines| match check {
                0 => has_exact_row(lines, "/model choose model   /help commands"),
                1 => {
                    has_exact_row(lines, "/help commands")
                        && has_exact_row(lines, "/model choose model")
                }
                _ => {
                    lines.len() <= usize::from(height)
                        && lines
                            .iter()
                            .any(|line| line.plain_text().contains("choose model"))
                }
            })
            .await;
        let live = terminal.latest_live();
        assert_rows_fit(&live, width, &format!("fresh {width}x{height}"));
        assert_eq!(
            band_metrics(&live).1,
            3,
            "{width}x{height}: fresh composer keeps its full painted band"
        );
        assert!(
            live.iter().any(|line| line.plain_text().contains('▏')),
            "{width}x{height}: caret stays accessible when height clips dashboard: {:?}",
            row_texts(&live)
        );
        if check == 1 {
            let rows = row_texts(&live);
            assert!(
                !rows.iter().any(|row| row.contains("choose model   /help")),
                "narrow width splits the mobile hint instead of clipping it: {rows:?}"
            );
        }
        assert!(model.requests().is_empty());
        assert!(records(&fx.store_root, "s1.jsonl").is_empty());
    }

    let before_grow = terminal.live_count();
    terminal.input.push(InputEvent::Resize {
        width: 40,
        height: 24,
    });
    terminal
        .wait_new_live(before_grow, |lines| {
            FRESH_MARKERS
                .iter()
                .all(|marker| row_texts(lines).iter().any(|row| row.contains(marker)))
        })
        .await;
    let before_draft = terminal.latest_live();
    terminal.type_text("draft in progress");
    terminal
        .wait_live(|lines| {
            row_texts(lines)
                .iter()
                .any(|row| row.contains("draft in progress"))
        })
        .await;
    assert!(
        FRESH_MARKERS
            .iter()
            .all(|marker| row_texts(&terminal.latest_live())
                .iter()
                .any(|row| row.contains(marker))),
        "typing alone does not dismiss the startup dashboard"
    );
    assert!(!before_draft.is_empty());
    assert!(model.requests().is_empty());
    assert!(records(&fx.store_root, "s1.jsonl").is_empty());

    terminal.input.push(InputEvent::Enter);
    let typed = Arc::clone(&terminal.typed);
    let trace = Arc::clone(&terminal.trace);
    let trace_wait = Arc::clone(&terminal.trace);
    within(async move {
        loop {
            let committed = trace_wait.lock().unwrap().iter().any(|entry| {
                entry.kind == WriteKind::Committed
                    && entry
                        .lines
                        .iter()
                        .any(|line| line.contains("STARTUP_PROMPT_ANSWER"))
            });
            let live_cleared = typed
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find(|entry| entry.kind == WriteKind::Live)
                .is_some_and(|entry| {
                    entry.lines.iter().all(|line| {
                        let text = line.plain_text();
                        !text.contains("choose model") && !text.contains("cwd ")
                    })
                });
            if committed && live_cleared {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;

    assert_eq!(model.requests().len(), 1, "first prompt reaches model once");
    model.check_exhausted();
    within(async {
        loop {
            if records(&fx.store_root, "s1.jsonl").len() == 2 {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    terminal
        .wait_live(|lines| {
            let rows = row_texts(lines);
            let (start, rows_in_band) = band_metrics(lines);
            rows_in_band == 3
                && start > 0
                && is_unpainted_blank(&lines[start - 1])
                && rows.iter().all(|row| !row.contains("working"))
                && rows.iter().all(|row| !row.contains("choose model"))
        })
        .await;
    let settled = terminal.latest_live();
    let settled_rows = row_texts(&settled);
    assert!(
        settled_rows
            .iter()
            .all(|row| !row.contains("choose model") && !row.contains("cwd ")),
        "submitted prompt dismisses the dashboard: {settled_rows:?}"
    );
    assert_eq!(
        records(&fx.store_root, "s1.jsonl").len(),
        2,
        "only the real user/assistant turn is recorded"
    );
    assert!(
        records(&fx.store_root, "s1.jsonl")
            .iter()
            .all(|record| !record.to_string().contains("choose model")),
        "ephemeral startup never enters history"
    );
    let (start, rows) = band_metrics(&settled);
    assert_eq!(
        rows, 3,
        "normal full composer band remains after startup: {settled_rows:?}"
    );
    assert!(
        start >= 1 && is_unpainted_blank(&settled[start - 1]),
        "normal transcript-to-composer gap is preserved: {settled_rows:?}"
    );
    assert!(
        trace
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .all(|entry| entry
                .lines
                .iter()
                .all(|line| !line.contains("choose model"))),
        "the initial dashboard never leaks into committed trace output"
    );

    terminal.finish().await;
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn resumed_empty_session_never_shows_startup_and_keeps_normal_empty_composer() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    let hl = fx.headless(Arc::clone(&model));
    within(hl.create("s1")).await.unwrap();
    assert!(SessionPort::session_fresh(&*hl));
    within(hl.resume("s1")).await.unwrap();
    assert!(
        !SessionPort::session_fresh(&*hl),
        "resumed session is not fresh even though its transcript is empty"
    );
    assert!(records(&fx.store_root, "s1.jsonl").is_empty());

    let terminal = Terminal::start(Arc::clone(&hl), 40, 24);
    terminal
        .wait_live(|lines| row_texts(lines).iter().any(|row| row.contains('▏')))
        .await;
    let initial = terminal.latest_live();
    let rows = row_texts(&initial);
    assert_rows_fit(&initial, 40, "resumed 40x24");
    for marker in FRESH_MARKERS {
        assert!(
            rows.iter().all(|row| !row.contains(marker)),
            "resumed empty session hides {marker:?}: {rows:?}"
        );
    }
    let (start, band) = band_metrics(&initial);
    assert_eq!(start, 0, "no startup and no leading blank: {rows:?}");
    assert_eq!(
        band, 3,
        "normal empty composer keeps its painted padding: {rows:?}"
    );
    assert!(model.requests().is_empty());

    terminal.input.push(InputEvent::Resize {
        width: 100,
        height: 12,
    });
    terminal
        .wait_live(|lines| lines.len() != initial.len() || row_texts(lines) != rows)
        .await;
    let resized = terminal.latest_live();
    let resized_rows = row_texts(&resized);
    assert_rows_fit(&resized, 100, "resumed 100x12");
    for marker in FRESH_MARKERS {
        assert!(resized_rows.iter().all(|row| !row.contains(marker)));
    }
    assert!(model.requests().is_empty());
    assert!(records(&fx.store_root, "s1.jsonl").is_empty());

    terminal.finish().await;
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn custom_startup_hook_overrides_bundled_and_latches_through_active_work_reload_and_resize() {
    let fx = Fixture::new();
    fx.write(
        "plugins/startup.lua",
        r#"return { setup = function()
    mote.register_ui_startup(function(ctx)
        local model = type(ctx.model) == "string" and ctx.model or "missing"
        return {
            spans = {
                {
                    text = "CUSTOM_STARTUP w=" .. tostring(ctx.width)
                        .. " v=" .. tostring(ctx.version)
                        .. " model=" .. model,
                    token = "accent",
                },
            },
        }
    end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./startup.lua" }"#);
    let gate = Gate::new();
    let model = QueueModel::gated(Arc::clone(&gate));
    model.reply("CUSTOM_STARTUP_ANSWER");
    let hl = fx.headless_with_init(Arc::clone(&model), Some(init));
    within(hl.create("s1")).await.unwrap();

    let terminal = Terminal::start(Arc::clone(&hl), 40, 10);
    terminal
        .wait_live(|lines| {
            row_texts(lines)
                .iter()
                .any(|row| row.contains("CUSTOM_STARTUP w=40"))
        })
        .await;
    let initial = terminal.latest_live();
    let rows = row_texts(&initial);
    assert!(
        rows.iter().any(|row| row.contains("v=0.0.0")),
        "public hook receives package version: {rows:?}"
    );
    assert!(
        rows.iter().any(|row| row.contains("model=script")),
        "rows: {rows:?}"
    );
    assert!(
        rows.iter()
            .all(|row| !row.contains("choose model") && !row.contains("cwd ")),
        "custom hook replaces the bundled dashboard: {rows:?}"
    );
    assert_eq!(band_metrics(&initial).1, 3);
    assert!(model.requests().is_empty());
    assert!(records(&fx.store_root, "s1.jsonl").is_empty());

    terminal.input.push(InputEvent::Resize {
        width: 57,
        height: 12,
    });
    terminal
        .wait_live(|lines| {
            row_texts(lines)
                .iter()
                .any(|row| row.contains("CUSTOM_STARTUP w=57"))
        })
        .await;
    assert_rows_fit(&terminal.latest_live(), 57, "custom 57x12");
    assert!(model.requests().is_empty());

    terminal.type_text("start active work");
    terminal.input.push(InputEvent::Enter);
    wait_for(|| gate.started.load(Ordering::SeqCst)).await;
    terminal
        .wait_live(|lines| {
            let rows = row_texts(lines);
            rows.iter().any(|row| row.contains('▏'))
                && rows.iter().all(|row| !row.contains("CUSTOM_STARTUP"))
        })
        .await;
    assert_eq!(model.requests().len(), 1);

    let active = terminal.latest_live();
    let active_rows = row_texts(&active);
    assert!(
        active_rows
            .iter()
            .all(|row| !row.contains("CUSTOM_STARTUP")),
        "active work dismisses the dashboard: {active_rows:?}"
    );
    assert!(
        band_metrics(&active).1 >= 3,
        "composer keeps its full band during active work: {active_rows:?}"
    );

    gate.release();
    let trace = Arc::clone(&terminal.trace);
    within(async move {
        loop {
            if trace.lock().unwrap().iter().any(|entry| {
                entry.kind == WriteKind::Committed
                    && entry
                        .lines
                        .iter()
                        .any(|line| line.contains("CUSTOM_STARTUP_ANSWER"))
            }) {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(model.requests().len(), 1);
    model.check_exhausted();
    let settled = terminal.latest_live();
    assert!(
        row_texts(&settled)
            .iter()
            .all(|row| !row.contains("CUSTOM_STARTUP")),
        "settled transcript does not restore startup"
    );
    assert_eq!(band_metrics(&settled).1, 3);

    within(async {
        loop {
            if records(&fx.store_root, "s1.jsonl").len() == 2 {
                return;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    let records_before_reload = records(&fx.store_root, "s1.jsonl").len();
    let host_before = SessionPort::ui_host(&*hl).expect("bundled host loaded");
    terminal
        .input
        .push(InputEvent::Paste("/reload".to_string()));
    tokio::time::sleep(Duration::from_millis(100)).await;
    terminal.input.push(InputEvent::Escape);
    tokio::time::sleep(Duration::from_millis(50)).await;
    terminal.input.push(InputEvent::Enter);
    wait_for(|| SessionPort::ui_host(&*hl).is_some_and(|host| !Arc::ptr_eq(&host, &host_before)))
        .await;
    // The new host is installed before the session reopens; freshness is
    // only meaningful once it has.
    wait_for(|| SessionPort::session_fresh(&*hl)).await;
    live_sleep().await;
    let reloaded = terminal.latest_live();
    let reloaded_rows = row_texts(&reloaded);
    assert!(
        reloaded_rows
            .iter()
            .all(|row| !row.contains("CUSTOM_STARTUP")),
        "dismissal latch survives /reload on a fresh VM: {reloaded_rows:?}"
    );
    assert_eq!(
        records(&fx.store_root, "s1.jsonl").len(),
        records_before_reload,
        "/reload does not persist dashboard or add records"
    );
    assert_eq!(model.requests().len(), 1);

    let before_resize = terminal.live_count();
    terminal.input.push(InputEvent::Resize {
        width: 40,
        height: 10,
    });
    terminal
        .wait_new_live(before_resize, |lines| {
            row_texts(lines)
                .iter()
                .all(|row| !row.contains("CUSTOM_STARTUP"))
        })
        .await;
    assert!(
        row_texts(&terminal.latest_live())
            .iter()
            .all(|row| !row.contains("CUSTOM_STARTUP")),
        "dismissal latch survives resize after reload"
    );
    assert_eq!(model.requests().len(), 1);
    terminal.finish().await;
    within(hl.shutdown()).await;
}

async fn live_sleep() {
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

#[test]
fn startup_latch_survives_overflow_reattach_and_resets_only_for_new_fresh_session() {
    let mut core = TerminalCore::new(80, 24);
    core.set_session_fresh(true);
    core.on_attached(fresh_snapshot());
    assert!(core.startup_active(), "fresh empty attach shows startup");

    core.on_input(InputEvent::Char('x'));
    assert!(core.startup_active(), "draft typing keeps startup visible");
    let effects = core.on_input(InputEvent::Enter);
    assert!(
        effects
            .iter()
            .any(|effect| matches!(effect, Effect::Prompt(_)))
    );
    assert!(
        !core.startup_active(),
        "first submitted prompt dismisses startup"
    );

    let overflow = core.on_live(LiveEvent::Overflow);
    assert!(
        overflow
            .iter()
            .any(|effect| matches!(effect, Effect::Attach)),
        "overflow requests a same-session reattach"
    );
    core.set_session_fresh(true);
    core.on_attached(fresh_snapshot());
    assert!(
        !core.startup_active(),
        "overflow reattach of the same fresh session preserves dismissal"
    );

    let mut next = fresh_snapshot();
    next.session = Some("startup-session-2".to_string());
    core.set_session_fresh(true);
    core.on_attached(next.clone());
    assert!(
        core.startup_active(),
        "a newly created fresh session (as after /new) may show startup"
    );

    core.on_input(InputEvent::Char('y'));
    core.on_input(InputEvent::Enter);
    assert!(!core.startup_active());
    core.on_attached(next);
    assert!(
        !core.startup_active(),
        "same-session reattach does not reopen dismissed startup"
    );

    let mut resumed = fresh_snapshot();
    resumed.session = Some("resumed-empty".to_string());
    core.set_session_fresh(false);
    core.on_attached(resumed);
    assert!(!core.startup_active(), "empty resumed session stays hidden");

    let mut active = fresh_snapshot();
    active.session = Some("active-work".to_string());
    active.turn = Some(1);
    core.set_session_fresh(true);
    core.on_attached(active);
    assert!(
        !core.startup_active(),
        "attaching into active work never shows startup"
    );
}

fn assert_dismissal_survives_reload_and_reattach(core: &mut TerminalCore, context: &str) {
    let reload = core.on_invoke_reply("reload", Ok(InvokeOutcome::Handled));
    assert!(
        reload.iter().any(|effect| matches!(effect, Effect::Attach)),
        "{context}: reload requests a same-session reattach: {reload:?}"
    );
    core.set_session_fresh(true);
    core.on_attached(fresh_snapshot());
    assert!(
        !core.startup_active(),
        "{context}: dismissal survives reload"
    );

    let overflow = core.on_live(LiveEvent::Overflow);
    assert!(
        overflow
            .iter()
            .any(|effect| matches!(effect, Effect::Attach)),
        "{context}: overflow requests a same-session reattach"
    );
    core.set_session_fresh(true);
    core.on_attached(fresh_snapshot());
    assert!(
        !core.startup_active(),
        "{context}: dismissal survives overflow reattach"
    );
}

#[test]
fn fresh_startup_dismisses_on_turn_zero_accepted_record_and_stays_hidden_after_reattach() {
    let mut core = TerminalCore::new(80, 24);
    core.set_session_fresh(true);
    core.on_attached(fresh_snapshot());
    assert!(core.startup_active(), "fresh empty attach shows startup");

    core.on_live(LiveEvent::Accepted {
        turn: 0,
        record: Record {
            pos: 1,
            entry: Entry::Extension(ExtensionEntry {
                owner: "ext".to_string(),
                kind: "note".to_string(),
                payload: Value::Null,
            }),
        },
    });
    assert!(
        !core.startup_active(),
        "turn-zero extension record is real activity and dismisses startup"
    );
    let effects = core.on_input(InputEvent::InterruptKey);
    assert!(
        effects.iter().any(|effect| matches!(effect, Effect::Quit)),
        "turn-zero activity still leaves the core idle"
    );

    assert_dismissal_survives_reload_and_reattach(&mut core, "turn-zero accepted record");
}

#[test]
fn fresh_startup_dismisses_on_nonempty_pending_or_child_call_activity() {
    let mut pending = TerminalCore::new(80, 24);
    pending.set_session_fresh(true);
    pending.on_attached(fresh_snapshot());
    pending.on_live(LiveEvent::PendingInput {
        pending_input: Vec::new(),
    });
    assert!(
        pending.startup_active(),
        "empty pending-input heartbeat is not activity"
    );
    pending.on_live(LiveEvent::PendingInput {
        pending_input: vec!["queued work".to_string()],
    });
    assert!(
        !pending.startup_active(),
        "nonempty pending input dismisses startup"
    );
    assert_dismissal_survives_reload_and_reattach(&mut pending, "pending input");

    let mut call = TerminalCore::new(80, 24);
    call.set_session_fresh(true);
    call.on_attached(fresh_snapshot());
    call.on_live(LiveEvent::Call {
        turn: 1,
        step: 1,
        attempt: 1,
        call: CallActivity {
            id: String::new(),
            name: String::new(),
            parent: None,
            state: CallState::Provisional,
            preview: None,
            outcome: None,
        },
    });
    assert!(
        call.startup_active(),
        "a blank call heartbeat is not activity"
    );
    call.on_live(LiveEvent::Call {
        turn: 1,
        step: 1,
        attempt: 1,
        call: CallActivity {
            id: "child-1".to_string(),
            name: "read".to_string(),
            parent: Some("parent-1".to_string()),
            state: CallState::Provisional,
            preview: None,
            outcome: None,
        },
    });
    assert!(
        !call.startup_active(),
        "child call activity dismisses startup"
    );
    assert_dismissal_survives_reload_and_reattach(&mut call, "child call activity");
}
