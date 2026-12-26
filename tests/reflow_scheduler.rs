//! Phase 9D terminal reflow scheduler: coalesced resize, stale replay
//! discard, session switch, reload and theme confirmation races over a
//! scripted SessionPort. Offline and deterministic with an injected manual
//! clock; no model or provider is called.
//!
//! Race cases are adapted from Codex's `codex-rs/tui/src/transcript_reflow.rs`
//! and terminal tests (openai/codex commit 16dc7ef1e1e334790a685683969d64c4190d66e7),
//! modified for Mote's SessionPort pages, deferred viewer, replay faults,
//! live acceptance and reload/theme capture boundaries.

use std::{
    collections::VecDeque,
    future::Future,
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::Duration,
};

use mote::commands::CommandDefinition;
use mote::contracts::{
    ControlReply, Entry, Fault, InvokeOutcome, LiveEvent, Page, Pending, Phase, Pos, Preview,
    Record, Reply, ResultOf, SessionId, Snapshot, TurnId,
};
use mote::extensions::assets::BundledSources;
use mote::extensions::host::{self, Loaded};
use mote::terminal::frontend::clock::TRANSCRIPT_REFLOW_DEBOUNCE;
use mote::terminal::frontend::input::InputSource;
use mote::terminal::frontend::session_port::LiveSource;
use mote::terminal::frontend::theme::{ColorCapability, load_preference};
use mote::terminal::{
    Attached, CaptureSink, InputEvent, LoopConfig, ManualClock, SessionPort, TraceEntry, WriteKind,
    run_terminal, run_terminal_with_theme,
};

const DEADLOCK: Duration = Duration::from_secs(5);

#[derive(Clone, Debug)]
struct PageRequest {
    session: Option<SessionId>,
    through: Pos,
    cursor: Pos,
    limit: usize,
}

struct PortState {
    session: Mutex<String>,
    records: Mutex<Vec<Record>>,
    attach_count: AtomicUsize,
    page_open: Mutex<bool>,
    page_notify: tokio::sync::Notify,
    page_requests: Mutex<Vec<PageRequest>>,
    invoke_fail: AtomicBool,
    invoke_names: Mutex<Vec<String>>,
    page_fail: AtomicBool,
    live_events: Mutex<VecDeque<LiveEvent>>,
    live_notify: tokio::sync::Notify,
}

impl PortState {
    fn new(session: &str, records: Vec<Record>) -> Arc<PortState> {
        Arc::new(PortState {
            session: Mutex::new(session.to_string()),
            records: Mutex::new(records),
            attach_count: AtomicUsize::new(0),
            page_open: Mutex::new(true),
            page_notify: tokio::sync::Notify::new(),
            page_requests: Mutex::new(Vec::new()),
            invoke_fail: AtomicBool::new(false),
            invoke_names: Mutex::new(Vec::new()),
            page_fail: AtomicBool::new(false),
            live_events: Mutex::new(VecDeque::new()),
            live_notify: tokio::sync::Notify::new(),
        })
    }

    fn set_page_open(&self, open: bool) {
        *self.page_open.lock().unwrap() = open;
        self.page_notify.notify_waiters();
    }

    fn requests(&self) -> Vec<PageRequest> {
        self.page_requests.lock().unwrap().clone()
    }

    fn switch_to(&self, session: &str, records: Vec<Record>) {
        *self.session.lock().unwrap() = session.to_string();
        *self.records.lock().unwrap() = records;
    }

    fn push_live(&self, event: LiveEvent) {
        self.live_events.lock().unwrap().push_back(event);
        self.live_notify.notify_waiters();
    }
}

struct FakePort {
    state: Arc<PortState>,
    host: Option<Arc<Loaded>>,
}

impl SessionPort for FakePort {
    fn attach(&self) -> Pending<'_, ResultOf<Attached>> {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            state.attach_count.fetch_add(1, Ordering::SeqCst);
            let session = state.session.lock().unwrap().clone();
            let records = state.records.lock().unwrap().clone();
            let through = records.last().map(|record| record.pos).unwrap_or(0);
            let snapshot = Snapshot {
                session: Some(session),
                turn: None,
                phase: Phase::Idle,
                step: 0,
                attempt: 0,
                through,
                confirmed_through: through,
                pending_input: Vec::new(),
                partial_reply: String::new(),
                provisional_tool: None,
                calls: Vec::new(),
                effort: Default::default(),
            };
            Ok(Attached {
                snapshot,
                source: Box::new(PortSource {
                    state: Arc::clone(&state),
                }),
            })
        })
    }

    fn page(
        &self,
        session: Option<SessionId>,
        through: Pos,
        cursor: Pos,
        limit: usize,
    ) -> Pending<'_, ResultOf<Page>> {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            state.page_requests.lock().unwrap().push(PageRequest {
                session,
                through,
                cursor,
                limit,
            });
            loop {
                let notified = state.page_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if *state.page_open.lock().unwrap() {
                    break;
                }
                notified.await;
            }
            if state.page_fail.load(Ordering::SeqCst) {
                return Err(Fault::Read("page unavailable".to_string()));
            }
            let records: Vec<Record> = state
                .records
                .lock()
                .unwrap()
                .iter()
                .filter(|record| record.pos >= cursor && record.pos <= through)
                .take(limit)
                .cloned()
                .collect();
            Ok(Page {
                records,
                next: None,
            })
        })
    }

    fn invoke(&self, name: &str, _arguments: Vec<String>) -> Pending<'_, ResultOf<InvokeOutcome>> {
        let state = Arc::clone(&self.state);
        let name = name.to_string();
        Box::pin(async move {
            state.invoke_names.lock().unwrap().push(name);
            if state.invoke_fail.load(Ordering::SeqCst) {
                Err(Fault::Read("reload unavailable".to_string()))
            } else {
                Ok(InvokeOutcome::Handled)
            }
        })
    }

    fn command_definitions(&self) -> Pending<'_, ResultOf<Vec<CommandDefinition>>> {
        Box::pin(async { Ok(mote::commands::builtin_definitions()) })
    }

    fn complete_argument(
        &self,
        _name: &str,
        _prefix: &str,
        _preceding: Vec<String>,
    ) -> Pending<'_, ResultOf<Vec<String>>> {
        Box::pin(async { Ok(Vec::new()) })
    }

    fn ui_command(
        &self,
        _name: &str,
        _arguments: Vec<String>,
        _draft: String,
    ) -> Pending<'_, ResultOf<Option<String>>> {
        Box::pin(async { Ok(None) })
    }

    fn prompt(&self, _text: String) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(async { Ok(ControlReply::Started(1)) })
    }

    fn steer(&self, turn: TurnId, _text: String) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(async move { Ok(ControlReply::Queued(turn)) })
    }

    fn followup(&self, _text: String) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(async { Ok(ControlReply::QueuedForLater) })
    }

    fn interrupt(&self, turn: TurnId) -> Pending<'_, ResultOf<ControlReply>> {
        Box::pin(async move { Ok(ControlReply::Stopping(turn)) })
    }

    fn resume_followups(&self) -> Pending<'_, ResultOf<()>> {
        Box::pin(async { Ok(()) })
    }

    fn remove_followup(&self, _index: usize) -> Pending<'_, ResultOf<String>> {
        Box::pin(async { Ok(String::new()) })
    }

    fn ui_host(&self) -> Option<Arc<Loaded>> {
        self.host.clone()
    }
}

struct PortSource {
    state: Arc<PortState>,
}

impl LiveSource for PortSource {
    fn recv(&mut self) -> Pending<'_, Option<LiveEvent>> {
        let state = Arc::clone(&self.state);
        Box::pin(async move {
            loop {
                let notified = state.live_notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if let Some(event) = state.live_events.lock().unwrap().pop_front() {
                    return Some(event);
                }
                notified.await;
            }
        })
    }
}

#[derive(Clone)]
struct InputSender {
    queue: Arc<Mutex<VecDeque<InputEvent>>>,
    closed: Arc<AtomicBool>,
    notify: Arc<tokio::sync::Notify>,
}

struct HeldInput {
    sender: InputSender,
}

impl InputSender {
    fn new() -> (InputSender, HeldInput) {
        let sender = InputSender {
            queue: Arc::new(Mutex::new(VecDeque::new())),
            closed: Arc::new(AtomicBool::new(false)),
            notify: Arc::new(tokio::sync::Notify::new()),
        };
        (sender.clone(), HeldInput { sender })
    }

    fn push(&self, event: InputEvent) {
        self.queue.lock().unwrap().push_back(event);
        self.notify.notify_one();
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.notify.notify_waiters();
    }

    fn len(&self) -> usize {
        self.queue.lock().unwrap().len()
    }
}

impl InputSource for HeldInput {
    fn next(&mut self) -> Pending<'_, Option<InputEvent>> {
        let sender = self.sender.clone();
        Box::pin(async move {
            loop {
                let notified = sender.notify.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if let Some(event) = sender.queue.lock().unwrap().pop_front() {
                    return Some(event);
                }
                if sender.closed.load(Ordering::SeqCst) {
                    return None;
                }
                notified.await;
            }
        })
    }
}

fn record(pos: Pos, text: &str) -> Record {
    Record {
        pos,
        entry: Entry::User(text.to_string()),
    }
}

fn assistant(pos: Pos, text: &str) -> Record {
    Record {
        pos,
        entry: Entry::Assistant(Reply {
            effort: None,
            replay: None,
            text: text.to_string(),
            calls: Vec::new(),
            usage: None,
            metadata: None,
        }),
    }
}

fn config(width: u16, height: u16) -> LoopConfig {
    LoopConfig {
        width,
        height,
        tick_interval: Duration::from_millis(120),
    }
}

fn trace(handle: &Arc<Mutex<Vec<TraceEntry>>>) -> Vec<TraceEntry> {
    handle.lock().unwrap().clone()
}

fn committed_count(entries: &[TraceEntry]) -> usize {
    entries
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .count()
}

fn replaced_count(entries: &[TraceEntry]) -> usize {
    entries
        .iter()
        .filter(|entry| entry.kind == WriteKind::Replaced)
        .count()
}

fn resize_widths(entries: &[TraceEntry]) -> Vec<(u16, u16)> {
    entries
        .iter()
        .filter_map(|entry| match entry.kind {
            WriteKind::Resize { width, height } => Some((width, height)),
            _ => None,
        })
        .collect()
}

fn live_entries(entries: &[TraceEntry]) -> Vec<&TraceEntry> {
    entries
        .iter()
        .filter(|entry| entry.kind == WriteKind::Live)
        .collect()
}

fn live_contains(handle: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
    live_entries(&trace(handle))
        .iter()
        .flat_map(|entry| entry.lines.iter())
        .any(|line| line.contains(needle))
}

fn transcript(handle: &Arc<Mutex<Vec<TraceEntry>>>) -> Vec<String> {
    let mut rows = Vec::new();
    for entry in trace(handle) {
        match entry.kind {
            WriteKind::Committed => rows.extend(entry.lines.iter().cloned()),
            WriteKind::Replaced => rows = entry.lines.clone(),
            _ => {}
        }
    }
    rows
}

async fn within<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(DEADLOCK, future)
        .await
        .expect("reflow test deadlock guard expired")
}

async fn wait_until(label: &str, condition: impl Fn() -> bool) {
    tokio::time::timeout(DEADLOCK, async move {
        while !condition() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {label}"));
}

fn keys(text: &str) -> Vec<InputEvent> {
    text.chars().map(InputEvent::Char).collect()
}

#[tokio::test]
async fn held_initial_read_does_not_block_input_and_resize_burst_replays_once_at_latest_geometry() {
    let state = PortState::new(
        "s1",
        vec![record(1, "first history"), record(2, "second history")],
    );
    state.set_page_open(false);
    let port = FakePort {
        state: Arc::clone(&state),
        host: None,
    };
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace_handle = sink.trace_handle();
    let typed_handle = sink.typed_trace_handle();
    let (sender, input) = InputSender::new();
    let run = tokio::spawn(run_terminal(
        Arc::new(port),
        input,
        sink,
        clock.clone(),
        config(80, 24),
    ));

    wait_until("initial page requested", || state.requests().len() == 1).await;
    assert_eq!(committed_count(&trace(&trace_handle)), 0);

    // The page read is still held while input updates geometry and the draft.
    for (width, height) in [(50, 20), (60, 20), (72, 20)] {
        sender.push(InputEvent::Resize { width, height });
    }
    sender.push(InputEvent::Char('d'));
    wait_until("draft and resizes visible while page is held", || {
        live_contains(&trace_handle, "d")
            && resize_widths(&trace(&trace_handle)).contains(&(72, 20))
    })
    .await;
    assert_eq!(sender.len(), 0);
    assert_eq!(
        state.requests().len(),
        1,
        "held stale request is not repeated"
    );

    // A burst coalesces to one read only after the full 75 ms quiet period.
    clock.advance(Duration::from_millis(70));
    sender.push(InputEvent::Tick);
    wait_until("70 ms tick processed", || entries_have_tick(&trace_handle)).await;
    assert_eq!(state.requests().len(), 1, "not due before debounce");

    clock.advance(TRANSCRIPT_REFLOW_DEBOUNCE - Duration::from_millis(70));
    sender.push(InputEvent::Tick);
    wait_until("latest geometry replay requested", || {
        state.requests().len() == 2
    })
    .await;

    state.set_page_open(true);
    wait_until("initial resume commits once", || {
        committed_count(&trace(&trace_handle)) == 1
    })
    .await;
    wait_until("draft survives replay", || {
        live_contains(&trace_handle, "d")
    })
    .await;

    // Repeated ticks never commit history again.
    sender.push(InputEvent::Tick);
    sender.push(InputEvent::Tick);
    wait_until("ticks drained", || sender.len() == 0).await;
    tokio::task::yield_now().await;

    let entries = trace(&trace_handle);
    assert_eq!(committed_count(&entries), 1, "history commits once");
    assert_eq!(replaced_count(&entries), 0);
    let resizes = resize_widths(&entries);
    assert!(resizes.contains(&(50, 20)));
    assert!(resizes.contains(&(60, 20)));
    assert!(resizes.contains(&(72, 20)));
    let final_rows = transcript(&trace_handle);
    assert!(final_rows.iter().any(|row| row.contains("first history")));
    assert!(final_rows.iter().any(|row| row.contains("second history")));
    let typed = typed_handle.lock().unwrap().clone();
    let committed_typed: Vec<_> = typed
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .collect();
    assert_eq!(
        committed_typed.len(),
        1,
        "no spinner/reflow history rewrites"
    );

    sender.close();
    let result = within(run).await.expect("loop task joins");
    assert!(result.is_ok(), "loop completes: {result:?}");
}

fn entries_have_tick(handle: &Arc<Mutex<Vec<TraceEntry>>>) -> bool {
    // A manual Tick produces a live redraw; require at least one live frame.
    live_entries(&trace(handle)).iter().any(|entry| {
        entry
            .lines
            .iter()
            .any(|line| line.contains('d') || line.contains("Write a message"))
    })
}

#[tokio::test]
async fn stale_inflight_replacement_is_discarded_and_latest_resize_replaces_once() {
    let state = PortState::new("s1", vec![record(1, "replace me once")]);
    let port = FakePort {
        state: Arc::clone(&state),
        host: None,
    };
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace_handle = sink.trace_handle();
    let (sender, input) = InputSender::new();
    let run = tokio::spawn(run_terminal(
        Arc::new(port),
        input,
        sink,
        clock.clone(),
        config(80, 24),
    ));

    wait_until("initial history committed", || {
        committed_count(&trace(&trace_handle)) == 1
    })
    .await;
    assert_eq!(state.requests().len(), 1);

    sender.push(InputEvent::Char('z'));
    wait_until("draft rendered", || live_contains(&trace_handle, "z")).await;

    // Start one replacement and hold its read.
    state.set_page_open(false);
    sender.push(InputEvent::Resize {
        width: 50,
        height: 20,
    });
    wait_until("resize applied", || {
        resize_widths(&trace(&trace_handle)).contains(&(50, 20))
    })
    .await;
    clock.advance(TRANSCRIPT_REFLOW_DEBOUNCE);
    sender.push(InputEvent::Tick);
    wait_until("replacement read in flight", || state.requests().len() == 2).await;

    // Newer geometry and input arrive while that read is still held.
    sender.push(InputEvent::Resize {
        width: 64,
        height: 20,
    });
    sender.push(InputEvent::Char('y'));
    wait_until("resize and draft over held read", || {
        resize_widths(&trace(&trace_handle)).contains(&(64, 20))
            && live_contains(&trace_handle, "zy")
    })
    .await;
    assert_eq!(state.requests().len(), 2, "stale in-flight result dropped");

    clock.advance(Duration::from_millis(70));
    sender.push(InputEvent::Tick);
    wait_until("partial quiet tick drained", || sender.len() == 0).await;
    tokio::task::yield_now().await;
    assert_eq!(state.requests().len(), 2, "coalesces behind in-flight read");

    clock.advance(Duration::from_millis(5));
    sender.push(InputEvent::Tick);
    wait_until("latest replacement requested", || {
        state.requests().len() == 3
    })
    .await;
    state.set_page_open(true);
    wait_until("latest replacement applied once", || {
        replaced_count(&trace(&trace_handle)) == 1
    })
    .await;
    wait_until("draft survives replacement", || {
        live_contains(&trace_handle, "zy")
    })
    .await;

    for _ in 0..3 {
        sender.push(InputEvent::Tick);
    }
    wait_until("ticks drained after replacement", || sender.len() == 0).await;
    tokio::task::yield_now().await;

    let entries = trace(&trace_handle);
    assert_eq!(
        committed_count(&entries),
        1,
        "replacement is not ordinary commit"
    );
    assert_eq!(replaced_count(&entries), 1, "latest event replays once");
    let rows = transcript(&trace_handle);
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("replace me once"))
            .count(),
        1,
        "latest replacement has no duplicates: {rows:?}"
    );

    sender.close();
    let result = within(run).await.expect("loop task joins");
    assert!(result.is_ok(), "loop completes: {result:?}");
}

#[tokio::test]
async fn session_switch_discards_inflight_replacement_and_replaces_with_new_history() {
    let state = PortState::new("s1", vec![record(1, "old session history")]);
    let port = FakePort {
        state: Arc::clone(&state),
        host: None,
    };
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace_handle = sink.trace_handle();
    let (sender, input) = InputSender::new();
    let run = tokio::spawn(run_terminal(
        Arc::new(port),
        input,
        sink,
        clock.clone(),
        config(80, 24),
    ));

    wait_until("initial history committed", || {
        committed_count(&trace(&trace_handle)) == 1
    })
    .await;
    state.set_page_open(false);
    sender.push(InputEvent::Resize {
        width: 50,
        height: 20,
    });
    wait_until("resize applied", || {
        resize_widths(&trace(&trace_handle)).contains(&(50, 20))
    })
    .await;
    clock.advance(TRANSCRIPT_REFLOW_DEBOUNCE);
    sender.push(InputEvent::Tick);
    wait_until("replacement read in flight", || state.requests().len() == 2).await;

    state.switch_to("s2", vec![record(1, "new session history")]);
    for event in keys("/fork x") {
        sender.push(event);
    }
    sender.push(InputEvent::Enter);
    wait_until("switched-session initial read requested", || {
        state.requests().len() == 3
    })
    .await;
    sender.push(InputEvent::Char('k'));
    wait_until("draft accepted while new session read is held", || {
        live_contains(&trace_handle, "k")
    })
    .await;

    state.set_page_open(true);
    wait_until("new session replacement applied", || {
        replaced_count(&trace(&trace_handle)) == 1
    })
    .await;
    wait_until("draft preserved across replacement", || {
        live_contains(&trace_handle, "k")
    })
    .await;

    let entries = trace(&trace_handle);
    assert_eq!(state.attach_count.load(Ordering::SeqCst), 2);
    assert_eq!(
        committed_count(&entries),
        2,
        "initial history plus the session-switch banner"
    );
    assert_eq!(replaced_count(&entries), 1, "switch replaces once");
    let requests = state.requests();
    assert_eq!(requests[2].session.as_deref(), Some("s2"));
    assert_eq!(requests[2].cursor, 1);
    let rows = transcript(&trace_handle);
    assert!(rows.iter().any(|row| row.contains("new session history")));
    assert!(!rows.iter().any(|row| row.contains("old session history")));
    assert_eq!(
        state.requests().len(),
        3,
        "only fresh session read completes"
    );

    sender.close();
    let result = within(run).await.expect("loop task joins");
    assert!(result.is_ok(), "loop completes: {result:?}");
}

#[tokio::test]
async fn failed_reload_keeps_history_then_successful_reload_replaces_once() {
    let state = PortState::new("s1", vec![record(1, "original history")]);
    let port = FakePort {
        state: Arc::clone(&state),
        host: None,
    };
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace_handle = sink.trace_handle();
    let (sender, input) = InputSender::new();
    let run = tokio::spawn(run_terminal(
        Arc::new(port),
        input,
        sink,
        clock.clone(),
        config(80, 24),
    ));
    wait_until("initial history committed", || {
        committed_count(&trace(&trace_handle)) == 1
    })
    .await;

    state.invoke_fail.store(true, Ordering::SeqCst);
    for event in keys("/reload") {
        sender.push(event);
    }
    sender.push(InputEvent::Enter);
    wait_until("failed reload handled", || {
        !state.invoke_names.lock().unwrap().is_empty()
    })
    .await;
    tokio::task::yield_now().await;
    let after_failure = trace(&trace_handle);
    assert_eq!(
        state.attach_count.load(Ordering::SeqCst),
        1,
        "no attach on failure"
    );
    assert_eq!(replaced_count(&after_failure), 0, "no replay on failure");
    assert_eq!(committed_count(&after_failure), 1, "history remains intact");
    assert_eq!(state.requests().len(), 1, "no extra read on failure");
    assert!(
        transcript(&trace_handle)
            .iter()
            .any(|row| row.contains("original history"))
    );

    state.invoke_fail.store(false, Ordering::SeqCst);
    state
        .records
        .lock()
        .unwrap()
        .push(record(2, "reloaded history"));
    // The failed command restored its submitted text; Enter retries it.
    sender.push(InputEvent::Enter);
    wait_until("successful reload replacement applied", || {
        replaced_count(&trace(&trace_handle)) == 1
    })
    .await;
    wait_until("successful reload read settled", || {
        state.requests().len() == 2
    })
    .await;

    let entries = trace(&trace_handle);
    assert_eq!(state.attach_count.load(Ordering::SeqCst), 2);
    assert_eq!(committed_count(&entries), 1);
    assert_eq!(
        replaced_count(&entries),
        1,
        "successful reload rebuilds once"
    );
    let rows = transcript(&trace_handle);
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("original history"))
            .count(),
        1,
        "reload does not duplicate history: {rows:?}"
    );
    assert!(rows.iter().any(|row| row.contains("reloaded history")));

    sender.close();
    let result = within(run).await.expect("loop task joins");
    assert!(result.is_ok(), "loop completes: {result:?}");
}

const THEME_OWNERS: [&str; 6] = [
    "bundled.theme.default-dark",
    "bundled.theme.default-light",
    "bundled.theme.terminal",
    "bundled.theme.catppuccin",
    "bundled.theme.tokyo-night",
    "bundled.theme.rose-pine",
];

async fn load_theme_host() -> Arc<Loaded> {
    let specs = BundledSources::embedded_only().specs_for(&THEME_OWNERS);
    Arc::new(
        host::load_with_home(None, specs, None)
            .await
            .expect("bundled themes load offline"),
    )
}

#[tokio::test]
async fn changed_saved_theme_replays_once_while_preview_and_cancel_do_not() {
    let host = load_theme_host().await;
    let state = PortState::new("themes", vec![record(1, "theme history")]);
    let port = FakePort {
        state: Arc::clone(&state),
        host: Some(Arc::clone(&host)),
    };
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace_handle = sink.trace_handle();
    let dir = tempfile::tempdir().unwrap();
    let settings: PathBuf = dir.path().to_path_buf();
    let (sender, input) = InputSender::new();

    // Open the picker, toggle a preview highlight and cancel: no replay.
    for event in keys("/theme") {
        sender.push(event);
    }
    sender.push(InputEvent::Enter);
    sender.push(InputEvent::Down);
    sender.push(InputEvent::Escape);
    // Then confirm a changed highlight: save succeeds and replays once.
    for event in keys("/theme") {
        sender.push(event);
    }
    sender.push(InputEvent::Enter);
    sender.push(InputEvent::Down);
    sender.push(InputEvent::Enter);
    sender.close();

    let result = within(run_terminal_with_theme(
        Arc::new(port),
        input,
        sink,
        clock,
        config(60, 12),
        Some(settings.clone()),
        ColorCapability::TrueColor,
    ))
    .await;
    assert!(result.is_ok(), "theme loop result: {result:?}");

    let entries = trace(&trace_handle);
    assert_eq!(committed_count(&entries), 1, "initial history commits once");
    assert_eq!(
        replaced_count(&entries),
        1,
        "preview/cancel do not replay; changed saved theme replays once"
    );
    assert_eq!(state.attach_count.load(Ordering::SeqCst), 1);
    assert_eq!(
        state.requests().len(),
        2,
        "one initial read and one confirmed-theme rebuild"
    );
    let (saved, error) = load_preference(&settings);
    assert!(error.is_none(), "preference saved without error: {error:?}");
    assert!(saved.is_some(), "confirmed theme preference persisted");
    assert_ne!(saved.as_deref(), Some("default-dark"));
}

#[tokio::test]
async fn viewer_defers_resize_replay_until_exit_and_merges_pending_geometry() {
    let state = PortState::new("s1", vec![record(1, "viewer history")]);
    let port = FakePort {
        state: Arc::clone(&state),
        host: None,
    };
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace_handle = sink.trace_handle();
    let (sender, input) = InputSender::new();
    let run = tokio::spawn(run_terminal(
        Arc::new(port),
        input,
        sink,
        clock.clone(),
        config(80, 24),
    ));
    wait_until("initial history committed", || {
        committed_count(&trace(&trace_handle)) == 1
    })
    .await;

    sender.push(InputEvent::OpenViewer);
    wait_until("viewer entered", || {
        trace(&trace_handle)
            .iter()
            .any(|entry| entry.kind == WriteKind::EnterViewer)
    })
    .await;
    wait_until("viewer page rendered", || {
        trace(&trace_handle)
            .iter()
            .any(|entry| entry.kind == WriteKind::Viewer)
    })
    .await;
    let requests_after_open = state.requests().len();
    assert_eq!(
        replaced_count(&trace(&trace_handle)),
        0,
        "opening the viewer alone never triggers replay"
    );
    assert_eq!(
        committed_count(&trace(&trace_handle)),
        1,
        "viewer open adds no inline history commit"
    );

    // Several sizes while the alternate screen is open only resize it in place.
    for (width, height) in [(50, 20), (62, 18)] {
        sender.push(InputEvent::Resize { width, height });
        wait_until("viewer resized in place", || {
            resize_widths(&trace(&trace_handle)).contains(&(width, height))
        })
        .await;
    }
    clock.advance(TRANSCRIPT_REFLOW_DEBOUNCE);
    sender.push(InputEvent::Tick);
    wait_until("tick while viewer open drained", || sender.len() == 0).await;
    tokio::task::yield_now().await;
    assert_eq!(
        state.requests().len(),
        requests_after_open,
        "inline replay waits behind the viewer"
    );
    assert_eq!(replaced_count(&trace(&trace_handle)), 0);
    clock.advance(Duration::from_millis(1));
    sender.push(InputEvent::Tick);
    wait_until("tick while viewer still open drained", || sender.len() == 0).await;
    tokio::task::yield_now().await;
    assert_eq!(state.requests().len(), requests_after_open);

    // Returning merges both sizes into one replay at the final geometry.
    sender.push(InputEvent::Escape);
    wait_until("pending viewer exit replay applied once", || {
        replaced_count(&trace(&trace_handle)) == 1
    })
    .await;
    wait_until("viewer exit replay read settled", || {
        state.requests().len() == requests_after_open + 1
    })
    .await;
    let entries = trace(&trace_handle);
    assert_eq!(
        state.requests().len(),
        requests_after_open + 1,
        "two resizes merge into one post-viewer replay"
    );
    assert_eq!(replaced_count(&entries), 1);
    assert_eq!(committed_count(&entries), 1);
    assert_eq!(
        resize_widths(&entries)
            .iter()
            .rev()
            .take(2)
            .copied()
            .collect::<Vec<_>>(),
        vec![(62, 18), (50, 20)]
    );
    let rows = transcript(&trace_handle);
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("viewer history"))
            .count(),
        1,
        "merged replay does not duplicate history: {rows:?}"
    );

    for _ in 0..2 {
        sender.push(InputEvent::Tick);
    }
    wait_until("post-exit ticks drained", || sender.len() == 0).await;
    tokio::task::yield_now().await;
    assert_eq!(committed_count(&trace(&trace_handle)), 1);
    assert_eq!(replaced_count(&trace(&trace_handle)), 1);

    sender.close();
    let result = within(run).await.expect("loop task joins");
    assert!(result.is_ok(), "loop completes: {result:?}");
}

#[tokio::test]
async fn page_faults_keep_display_and_draft_and_retry_on_resize() {
    let state = PortState::new("s1", vec![record(1, "retry history")]);
    state.page_fail.store(true, Ordering::SeqCst);
    let port = FakePort {
        state: Arc::clone(&state),
        host: None,
    };
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace_handle = sink.trace_handle();
    let (sender, input) = InputSender::new();
    let run = tokio::spawn(run_terminal(
        Arc::new(port),
        input,
        sink,
        clock.clone(),
        config(80, 24),
    ));

    wait_until("initial page failure reported", || {
        live_contains(&trace_handle, "history replay failed")
    })
    .await;
    assert_eq!(state.requests().len(), 1);
    assert_eq!(committed_count(&trace(&trace_handle)), 0);

    sender.push(InputEvent::Char('r'));
    wait_until("draft survives failed initial page", || {
        live_contains(&trace_handle, "r")
    })
    .await;

    // A failed initial page is not retried in a loop; resize explicitly retries.
    clock.advance(TRANSCRIPT_REFLOW_DEBOUNCE + Duration::from_millis(1));
    sender.push(InputEvent::Tick);
    wait_until("failed initial read idle tick drained", || {
        sender.len() == 0
    })
    .await;
    tokio::task::yield_now().await;
    assert_eq!(state.requests().len(), 1, "failure does not spin retries");

    state.page_fail.store(false, Ordering::SeqCst);
    sender.push(InputEvent::Resize {
        width: 50,
        height: 20,
    });
    wait_until("retry resize applied", || {
        resize_widths(&trace(&trace_handle)).contains(&(50, 20))
    })
    .await;
    clock.advance(TRANSCRIPT_REFLOW_DEBOUNCE - Duration::from_millis(1));
    sender.push(InputEvent::Tick);
    wait_until("initial retry debounce tick drained", || sender.len() == 0).await;
    tokio::task::yield_now().await;
    assert_eq!(state.requests().len(), 1, "resize retry waits for quiet");

    clock.advance(Duration::from_millis(1));
    sender.push(InputEvent::Tick);
    wait_until("initial history retry commits once", || {
        committed_count(&trace(&trace_handle)) == 1
    })
    .await;
    assert_eq!(state.requests().len(), 2);
    wait_until("draft preserved after retry", || {
        live_contains(&trace_handle, "r")
    })
    .await;

    // A failed replacement keeps the displayed history intact and offers retry.
    sender.push(InputEvent::Char('s'));
    wait_until("draft before replacement fault", || {
        live_contains(&trace_handle, "rs")
    })
    .await;
    state.page_fail.store(true, Ordering::SeqCst);
    sender.push(InputEvent::Resize {
        width: 60,
        height: 20,
    });
    wait_until("faulting resize applied", || {
        resize_widths(&trace(&trace_handle)).contains(&(60, 20))
    })
    .await;
    clock.advance(TRANSCRIPT_REFLOW_DEBOUNCE);
    sender.push(InputEvent::Tick);
    wait_until("replacement page failure reported", || {
        live_contains(&trace_handle, "transcript replay failed")
    })
    .await;
    assert_eq!(replaced_count(&trace(&trace_handle)), 0);
    assert_eq!(committed_count(&trace(&trace_handle)), 1);
    assert!(
        transcript(&trace_handle)
            .iter()
            .any(|row| row.contains("retry history")),
        "existing display remains intact after page fault"
    );

    state.page_fail.store(false, Ordering::SeqCst);
    sender.push(InputEvent::Resize {
        width: 52,
        height: 20,
    });
    wait_until("retry replacement resize applied", || {
        resize_widths(&trace(&trace_handle)).contains(&(52, 20))
    })
    .await;
    clock.advance(TRANSCRIPT_REFLOW_DEBOUNCE);
    sender.push(InputEvent::Tick);
    wait_until("replacement retry applies at latest geometry", || {
        replaced_count(&trace(&trace_handle)) == 1
    })
    .await;
    wait_until("draft survives replacement retry", || {
        live_contains(&trace_handle, "rs")
    })
    .await;

    let entries = trace(&trace_handle);
    assert_eq!(committed_count(&entries), 1);
    assert_eq!(replaced_count(&entries), 1);
    let rows = transcript(&trace_handle);
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("retry history"))
            .count(),
        1,
        "replacement retry has no duplicates: {rows:?}"
    );
    assert!(resize_widths(&entries).contains(&(52, 20)));

    sender.close();
    let result = within(run).await.expect("loop task joins");
    assert!(result.is_ok(), "loop completes: {result:?}");
}

#[tokio::test]
async fn overflow_reattach_while_replacement_is_held_appends_new_history_once() {
    let state = PortState::new("s1", vec![record(1, "before overflow")]);
    state.set_page_open(false);
    let port = FakePort {
        state: Arc::clone(&state),
        host: None,
    };
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace_handle = sink.trace_handle();
    let (sender, input) = InputSender::new();
    let run = tokio::spawn(run_terminal(
        Arc::new(port),
        input,
        sink,
        clock.clone(),
        config(80, 24),
    ));
    wait_until("initial page requested", || state.requests().len() == 1).await;
    state.set_page_open(true);
    wait_until("initial history committed", || {
        committed_count(&trace(&trace_handle)) == 1
    })
    .await;

    // Hold a replacement from a resize, then let the live channel overflow.
    state.set_page_open(false);
    sender.push(InputEvent::Resize {
        width: 50,
        height: 20,
    });
    wait_until("overflow test resize applied", || {
        resize_widths(&trace(&trace_handle)).contains(&(50, 20))
    })
    .await;
    clock.advance(TRANSCRIPT_REFLOW_DEBOUNCE);
    sender.push(InputEvent::Tick);
    wait_until("replacement read in flight", || state.requests().len() == 2).await;
    state
        .records
        .lock()
        .unwrap()
        .push(record(2, "overflow arrival"));
    state.push_live(LiveEvent::Overflow);
    wait_until("same-session overflow reattach requested", || {
        state.attach_count.load(Ordering::SeqCst) == 2
    })
    .await;
    wait_until("ordinary catch-up page requested", || {
        state.requests().len() == 3
    })
    .await;
    assert_eq!(
        replaced_count(&trace(&trace_handle)),
        0,
        "held replacement did not commit stale history"
    );

    // Releasing pages appends the newer record incrementally, once.
    state.set_page_open(true);
    wait_until("overflow record appended", || {
        committed_count(&trace(&trace_handle)) == 2
    })
    .await;
    assert_eq!(
        replaced_count(&trace(&trace_handle)),
        0,
        "reattach does not replace before the debounce settles"
    );
    let rows = transcript(&trace_handle);
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("overflow arrival"))
            .count(),
        1,
        "catch-up appends newer record once: {rows:?}"
    );

    // The pending replacement still runs at the new accepted boundary.
    clock.advance(TRANSCRIPT_REFLOW_DEBOUNCE);
    sender.push(InputEvent::Tick);
    wait_until("post-reattach replacement applied once", || {
        replaced_count(&trace(&trace_handle)) == 1
    })
    .await;
    let entries = trace(&trace_handle);
    assert_eq!(committed_count(&entries), 2);
    assert_eq!(replaced_count(&entries), 1);
    let rows = transcript(&trace_handle);
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("before overflow"))
            .count(),
        1,
        "reattach does not duplicate older history: {rows:?}"
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("overflow arrival"))
            .count(),
        1,
        "replacement retains newer accepted record once: {rows:?}"
    );

    sender.close();
    let result = within(run).await.expect("loop task joins");
    assert!(result.is_ok(), "loop completes: {result:?}");
}

#[tokio::test]
async fn streaming_acceptance_during_held_replacement_commits_once_and_replays_latest() {
    let state = PortState::new("s1", vec![record(1, "older history")]);
    let port = FakePort {
        state: Arc::clone(&state),
        host: None,
    };
    let clock = Arc::new(ManualClock::new());
    let sink = CaptureSink::new(clock.clone());
    let trace_handle = sink.trace_handle();
    let (sender, input) = InputSender::new();
    let run = tokio::spawn(run_terminal(
        Arc::new(port),
        input,
        sink,
        clock.clone(),
        config(80, 24),
    ));
    wait_until("initial history committed", || {
        committed_count(&trace(&trace_handle)) == 1
    })
    .await;
    sender.push(InputEvent::Char('q'));
    wait_until("draft before held replacement", || {
        live_contains(&trace_handle, "q")
    })
    .await;

    state.set_page_open(false);
    sender.push(InputEvent::Resize {
        width: 50,
        height: 20,
    });
    wait_until("streaming test resize applied", || {
        resize_widths(&trace(&trace_handle)).contains(&(50, 20))
    })
    .await;
    clock.advance(TRANSCRIPT_REFLOW_DEBOUNCE);
    sender.push(InputEvent::Tick);
    wait_until("replacement read held", || state.requests().len() == 2).await;

    // Preview stays incremental while the read is held.
    state.push_live(LiveEvent::Preview {
        turn: 1,
        step: 1,
        attempt: 1,
        preview: Preview::Text("stream tail".to_string()),
    });
    wait_until("preview visible during held replacement", || {
        live_contains(&trace_handle, "stream tail")
    })
    .await;
    assert_eq!(committed_count(&trace(&trace_handle)), 1);
    assert_eq!(state.requests().len(), 2);

    // Acceptance makes the held boundary stale; the next read uses it.
    let accepted = assistant(2, "stream tail");
    state.records.lock().unwrap().push(accepted.clone());
    state.push_live(LiveEvent::Accepted {
        turn: 1,
        record: accepted,
    });
    wait_until("accepted stream committed incrementally", || {
        committed_count(&trace(&trace_handle)) == 2
    })
    .await;
    wait_until("stale replacement rescheduled at accepted boundary", || {
        state.requests().len() == 3
    })
    .await;
    assert_eq!(
        replaced_count(&trace(&trace_handle)),
        0,
        "stale held replacement was discarded"
    );

    state.set_page_open(true);
    wait_until("latest boundary replacement applied once", || {
        replaced_count(&trace(&trace_handle)) == 1
    })
    .await;
    let entries = trace(&trace_handle);
    assert_eq!(
        committed_count(&entries),
        2,
        "accepted text appended once: {:?}",
        entries
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .map(|entry| entry.lines.clone())
            .collect::<Vec<_>>()
    );
    assert_eq!(replaced_count(&entries), 1, "latest boundary replayed once");
    let requests = state.requests();
    assert_eq!(requests.len(), 3, "no stale read applied");
    assert_eq!(requests[2].through, 2, "replay targets accepted boundary");
    assert!(requests[2].limit > 0, "replay pages are bounded");
    let rows = transcript(&trace_handle);
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("stream tail"))
            .count(),
        1,
        "streamed acceptance appears once after replacement: {rows:?}"
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("older history"))
            .count(),
        1,
        "older history remains once: {rows:?}"
    );

    for _ in 0..3 {
        sender.push(InputEvent::Tick);
    }
    wait_until("ticks after streaming replacement drained", || {
        sender.len() == 0
    })
    .await;
    tokio::task::yield_now().await;
    assert_eq!(committed_count(&trace(&trace_handle)), 2);
    wait_until("draft survives streaming replacement", || {
        live_contains(&trace_handle, "q")
    })
    .await;

    sender.close();
    let result = within(run).await.expect("loop task joins");
    assert!(result.is_ok(), "loop completes: {result:?}");
}
