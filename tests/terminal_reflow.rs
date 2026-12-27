//! Phase 9E: rebuildable inline transcript integration over the real
//! offline `PersistentHeadless` session, real Lua plugins and stores,
//! and real terminal loop. The model is a strict scripted queue (an
//! unexpected attempt panics), waits are bounded polls under a
//! deadlock guard, and no sleeps, network services or ambient
//! preferences are used.

use mote::headless::PreparedRoute;
use std::{
    collections::VecDeque,
    future::Future,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use mote::contracts::{
    Call, CancelToken, Event, Limits, Model, ModelAddress, ModelError, ModelResolver, Pending,
    Preview, Reply, Request, ResultOf, TurnId,
};
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::terminal::frontend::clock::TRANSCRIPT_REFLOW_DEBOUNCE;
use mote::terminal::frontend::theme::{ColorCapability, load_preference, preference_path};
use mote::terminal::{
    CaptureSink, Clock, InputEvent, LoopConfig, ManualClock, SharedQueueInput, TraceEntry,
    WriteKind, run_terminal_with_theme,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const DEADLOCK: Duration = Duration::from_secs(20);
const EARLIER_NOTICE: &str = "older messages hidden · /history <n> or /history all";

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

struct QueueItem {
    result: Result<Reply, ModelError>,
    gate: Option<tokio::sync::watch::Receiver<bool>>,
    preview: Option<String>,
}

struct QueueModel {
    queue: Mutex<VecDeque<QueueItem>>,
    captured: Mutex<Vec<Request>>,
}

impl QueueModel {
    fn new() -> Arc<QueueModel> {
        Arc::new(QueueModel {
            queue: Mutex::new(VecDeque::new()),
            captured: Mutex::new(Vec::new()),
        })
    }

    fn reply(&self, text: &str, calls: Vec<Call>) {
        self.queue.lock().unwrap().push_back(QueueItem {
            result: Ok(Reply {
                sources: Vec::new(),
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: text.to_string(),
                calls,
            }),
            gate: None,
            preview: None,
        });
    }

    fn reply_gated_preview(
        &self,
        preview: &str,
        text: &str,
        gate: tokio::sync::watch::Receiver<bool>,
    ) {
        self.queue.lock().unwrap().push_back(QueueItem {
            result: Ok(Reply {
                sources: Vec::new(),
                effort: None,
                replay: None,
                usage: None,
                metadata: None,
                text: text.to_string(),
                calls: Vec::new(),
            }),
            gate: Some(gate),
            preview: Some(preview.to_string()),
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
        _cancel: CancelToken,
        emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let item = self
            .queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected model attempt: {:?}", req.input));
        self.captured.lock().unwrap().push((*req).clone());
        Box::pin(async move {
            if let Some(preview) = item.preview {
                emit(Preview::Text(preview));
            }
            if let Some(mut gate) = item.gate {
                let _ = gate.wait_for(|open| *open).await;
            }
            item.result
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
    settings: PathBuf,
}

impl Fixture {
    fn new() -> Fixture {
        let root = TempDir::new().unwrap();
        let work = root.path().join("work");
        let store_root = root.path().join("store");
        let home = root.path().join("home");
        let settings = root.path().join("settings");
        for dir in [&work, &store_root, &home, &settings] {
            std::fs::create_dir_all(dir).unwrap();
        }
        Fixture {
            root,
            work,
            store_root,
            home,
            settings,
        }
    }

    fn write(&self, rel: &str, contents: &str) -> PathBuf {
        let path = self.root.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, contents).unwrap();
        path
    }

    fn jsonl_init(&self, init: Option<PathBuf>) -> PathBuf {
        let source = init
            .map(|path| std::fs::read_to_string(path).unwrap())
            .unwrap_or_else(|| "return {}".to_string());
        let source = source.replacen(
            "return {",
            "return {{name='bundled.store',opts={backend='jsonl'}},",
            1,
        );
        self.write("plugins/jsonl-init.lua", &source)
    }

    fn headless(&self, model: Arc<QueueModel>, init: Option<PathBuf>) -> Arc<PersistentHeadless> {
        let events: Arc<Mutex<Vec<(TurnId, Event)>>> = Arc::new(Mutex::new(Vec::new()));
        let observe = {
            let events = Arc::clone(&events);
            Arc::new(move |turn: TurnId, event: Event| {
                events.lock().unwrap().push((turn, event));
            }) as mote::contracts::Observe
        };
        Arc::new(PersistentHeadless::new(PersistentConfig {
            init: Some(self.jsonl_init(init)),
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

fn session_bytes(store_root: &Path, filename: &str) -> Vec<u8> {
    let path = store_root.join(filename);
    std::fs::read(&path).unwrap_or_else(|err| panic!("cannot read {}: {err}", path.display()))
}

fn session_records(store_root: &Path, filename: &str) -> Vec<Value> {
    let text = String::from_utf8(session_bytes(store_root, filename)).unwrap();
    let mut lines = text.lines();
    let header: Value = serde_json::from_str(lines.next().expect("header line")).unwrap();
    assert_eq!(header["mote_header"], json!(1), "first line is the header");
    lines
        .filter(|line| !line.trim().is_empty())
        .map(|line| serde_json::from_str(line).expect("record line decodes"))
        .collect()
}

async fn turn_ok(headless: &PersistentHeadless, text: &str) {
    within(headless.turn(text.to_string()))
        .await
        .unwrap_or_else(|fault| panic!("turn {text:?} failed: {fault:?}"));
}

fn scripted_call(id: &str, name: &str, args: Value) -> Call {
    Call {
        id: id.to_string(),
        name: name.to_string(),
        args: args.to_string(),
    }
}

fn keys(text: &str) -> Vec<InputEvent> {
    text.chars().map(InputEvent::Char).collect()
}

fn prompt(text: &str) -> Vec<InputEvent> {
    let mut events = keys(text);
    events.push(InputEvent::Enter);
    events
}

fn push_events(input: &SharedQueueInput, events: Vec<InputEvent>) {
    for event in events {
        input.push(event);
    }
}

fn loop_config(width: u16, height: u16) -> LoopConfig {
    LoopConfig {
        width,
        height,
        tick_interval: Duration::from_millis(1),
    }
}

struct RunningTerminal {
    input: SharedQueueInput,
    trace: Arc<Mutex<Vec<TraceEntry>>>,
    manual: Arc<ManualClock>,
    handle: tokio::task::JoinHandle<ResultOf<()>>,
}

impl RunningTerminal {
    fn start(
        headless: &Arc<PersistentHeadless>,
        config: LoopConfig,
        settings: Option<PathBuf>,
    ) -> RunningTerminal {
        let manual = Arc::new(ManualClock::new());
        let clock: Arc<dyn Clock> = manual.clone();
        let sink = CaptureSink::new(clock.clone());
        let trace = sink.trace_handle();
        let input = SharedQueueInput::new();
        let handle = tokio::spawn(run_terminal_with_theme(
            Arc::clone(headless),
            input.clone(),
            sink,
            clock,
            config,
            settings,
            ColorCapability::TrueColor,
        ));
        RunningTerminal {
            input,
            trace,
            manual,
            handle,
        }
    }

    fn advance(&self, duration: Duration) {
        self.manual.advance(duration);
        self.input.push(InputEvent::Tick);
    }

    async fn finish(self) -> ResultOf<()> {
        finish_terminal(self.input, self.handle).await
    }
}

/// Quit the idle terminal with Ctrl-C, re-pressing while it drains any
/// still-pending live work (the first press can interrupt instead).
async fn finish_terminal(
    input: SharedQueueInput,
    handle: tokio::task::JoinHandle<ResultOf<()>>,
) -> ResultOf<()> {
    input.push(InputEvent::InterruptKey);
    let mut presses = 0usize;
    while !handle.is_finished() {
        tokio::task::yield_now().await;
        presses += 1;
        if presses % 1_000 == 0 {
            input.push(InputEvent::InterruptKey);
        }
    }
    handle.await.expect("terminal task panicked")
}

fn entries(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> Vec<TraceEntry> {
    trace.lock().unwrap().clone()
}

fn replaced_count(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> usize {
    entries(trace)
        .iter()
        .filter(|entry| entry.kind == WriteKind::Replaced)
        .count()
}

fn committed_count(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> usize {
    entries(trace)
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .count()
}

fn latest_replaced(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> Vec<String> {
    entries(trace)
        .iter()
        .rev()
        .find(|entry| entry.kind == WriteKind::Replaced)
        .map(|entry| entry.lines.clone())
        .unwrap_or_default()
}

fn latest_live(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> Vec<String> {
    entries(trace)
        .iter()
        .rev()
        .find(|entry| entry.kind == WriteKind::Live)
        .map(|entry| entry.lines.clone())
        .unwrap_or_default()
}

fn latest_live_contains(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
    latest_live(trace).iter().any(|line| line.contains(needle))
}

fn any_committed_contains(trace: &Arc<Mutex<Vec<TraceEntry>>>, needle: &str) -> bool {
    entries(trace)
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .any(|entry| entry.lines.iter().any(|line| line.contains(needle)))
}

fn transcript(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> Vec<String> {
    let mut rows = Vec::new();
    for entry in entries(trace) {
        match entry.kind {
            WriteKind::Committed => rows.extend(entry.lines),
            WriteKind::Replaced => rows = entry.lines,
            _ => {}
        }
    }
    rows
}

fn count_occurrences(lines: &[String], needle: &str) -> usize {
    lines.iter().map(|line| line.matches(needle).count()).sum()
}

fn live_count(trace: &Arc<Mutex<Vec<TraceEntry>>>) -> usize {
    entries(trace)
        .iter()
        .filter(|entry| entry.kind == WriteKind::Live)
        .count()
}

fn resize_seen(trace: &Arc<Mutex<Vec<TraceEntry>>>, width: u16, height: u16) -> bool {
    entries(trace)
        .iter()
        .any(|entry| entry.kind == WriteKind::Resize { width, height })
}

const PLUGIN_FILE: &str = "plugins/plugin.lua";
const INIT_FILE: &str = "plugins/init.lua";

fn plugin_source(user: &str, assistant: &str, tool: &str) -> String {
    format!(
        r#"return {{ setup = function()
    mote.register_ui_messages(function(ctx)
        if ctx.role == "assistant" then
            return {{ spans = {{ {{ text = "{assistant}", token = "accent" }} }} }}
        end
        return {{ spans = {{ {{ text = "{user}", token = "message.user" }} }} }}
    end)
    mote.register_ui_tools(function(ctx)
        return {{ spans = {{
            {{ text = "{tool}", token = "tool.name" }},
            {{ text = tostring(ctx.name or ""), token = "tool.name" }},
        }} }}
    end)
end }}"#
    )
}

fn write_plugin(fx: &Fixture, user: &str, assistant: &str, tool: &str) {
    fx.write(PLUGIN_FILE, &plugin_source(user, assistant, tool));
}

fn write_setup_probe_plugin(fx: &Fixture, version: &str) {
    fx.write(
        PLUGIN_FILE,
        &format!(
            r#"local setups = 0
return {{ setup = function()
    setups = setups + 1
    local tag = "{version}S" .. tostring(setups) .. "> "
    mote.register_ui_messages(function(ctx)
        if ctx.role == "assistant" then
            return {{ spans = {{ {{ text = tag .. "assistant", token = "accent" }} }} }}
        end
        return {{ spans = {{ {{ text = tag .. "user", token = "message.user" }} }} }}
    end)
end }}"#
        ),
    );
}

fn plugin_init(fx: &Fixture) -> PathBuf {
    fx.write(INIT_FILE, r#"return { "./plugin.lua" }"#)
}

// ---------------------------------------------------------------------------
// Real plugin reload: past and future rows use the new hooks while the
// session log and execution side effects stay unchanged.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn real_reload_rebuilds_past_and_future_rows_without_replaying_work() {
    let fx = Fixture::new();
    write_plugin(&fx, "U1> ", "A1> ", "T1 ");
    let init = plugin_init(&fx);
    let note = fx.write("work/note.txt", "old\n");

    let model = QueueModel::new();
    model.reply(
        "",
        vec![scripted_call(
            "edit-1",
            "edit",
            json!({"path": "note.txt", "old": "old", "new": "new"}),
        )],
    );
    model.reply("First turn done", vec![]);
    let hl = fx.headless(Arc::clone(&model), Some(init));
    within(hl.create("s1")).await.unwrap();

    let term = RunningTerminal::start(&hl, loop_config(80, 24), None);
    push_events(&term.input, prompt("change the note"));
    wait_for(|| hl.confirmed_through() == 4 && !hl.is_busy()).await;
    assert_eq!(std::fs::read_to_string(&note).unwrap(), "new\n");
    assert_eq!(model.requests().len(), 2);
    assert!(
        transcript(&term.trace)
            .iter()
            .any(|line| line.contains("A1> ")),
        "initial rows use the first plugin: {:?}",
        transcript(&term.trace)
    );
    let log_before = session_bytes(&fx.store_root, "s1.jsonl");
    let records_before = session_records(&fx.store_root, "s1.jsonl").len();

    // The executed edit is still on disk in the transcript source, but
    // restoring the original proves a replay never invokes the tool again.
    std::fs::write(&note, "old\n").unwrap();
    write_plugin(&fx, "U2> ", "A2> ", "T2 ");
    push_events(&term.input, prompt("/reload"));
    wait_for(|| {
        replaced_count(&term.trace) == 1
            && latest_replaced(&term.trace)
                .iter()
                .any(|line| line.contains("A2> "))
    })
    .await;

    let replaced = latest_replaced(&term.trace);
    assert!(
        replaced.iter().any(|line| line.contains("U2> ")),
        "replayed user row: {replaced:?}"
    );
    assert!(
        replaced.iter().any(|line| line.contains("T2 edit")),
        "replayed tool header: {replaced:?}"
    );
    assert!(
        !replaced
            .iter()
            .any(|line| line.contains("U1> ") || line.contains("A1> ") || line.contains("T1 ")),
        "no old hook output survives replacement: {replaced:?}"
    );
    assert_eq!(
        session_bytes(&fx.store_root, "s1.jsonl"),
        log_before,
        "/reload must not rewrite or append session records"
    );
    assert_eq!(
        session_records(&fx.store_root, "s1.jsonl").len(),
        records_before
    );
    assert_eq!(
        std::fs::read_to_string(&note).unwrap(),
        "old\n",
        "replaying the recorded edit must not execute it again"
    );
    assert_eq!(model.requests().len(), 2, "replay must not call the model");

    // A future turn uses the same reloaded host generation.
    model.reply("Second turn done", vec![]);
    push_events(&term.input, prompt("follow up"));
    wait_for(|| hl.confirmed_through() == 6 && !hl.is_busy()).await;
    wait_for(|| {
        transcript(&term.trace)
            .iter()
            .any(|line| line.contains("A2> ") && line.contains("Second turn done"))
    })
    .await;
    let final_rows = transcript(&term.trace);
    assert!(
        !final_rows
            .iter()
            .any(|line| line.contains("U1> ") || line.contains("A1> ") || line.contains("T1 ")),
        "old hook output never returns through incremental appends: {final_rows:?}"
    );
    assert_eq!(
        model.requests().len(),
        3,
        "only the new user turn reached the model"
    );
    model.check_exhausted();
    within(term.finish()).await.unwrap();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn broken_hook_falls_back_only_that_surface_and_reports_its_owner() {
    let fx = Fixture::new();
    write_plugin(&fx, "U1> ", "A1> ", "T1 ");
    let init = plugin_init(&fx);
    fx.write("work/readme.md", "readable body\n");

    let model = QueueModel::new();
    model.reply(
        "",
        vec![scripted_call(
            "read-1",
            "read",
            json!({"path": "readme.md"}),
        )],
    );
    model.reply("Read body ready", vec![]);
    let hl = fx.headless(Arc::clone(&model), Some(init));
    within(hl.create("s1")).await.unwrap();

    let term = RunningTerminal::start(&hl, loop_config(80, 24), None);
    push_events(&term.input, prompt("read the file"));
    wait_for(|| hl.confirmed_through() == 4 && !hl.is_busy()).await;

    // Messages stay valid, but the tools hook returns an invalid shape.
    fx.write(
        PLUGIN_FILE,
        r#"return { setup = function()
    mote.register_ui_messages(function(ctx)
        if ctx.role == "assistant" then
            return { spans = { { text = "M2> ", token = "accent" } } }
        end
        return { spans = { { text = "USER2> ", token = "message.user" } } }
    end)
    mote.register_ui_tools(function(_ctx)
        return { spans = "not an array" }
    end)
end }"#,
    );
    push_events(&term.input, prompt("/reload"));
    wait_for(|| {
        replaced_count(&term.trace) == 1
            && latest_replaced(&term.trace)
                .iter()
                .any(|line| line.contains("M2> "))
    })
    .await;

    let host = hl.ui_host().expect("reloaded host");
    let diagnostics = host.live_diagnostics();
    assert!(
        diagnostics.iter().any(|diagnostic| {
            diagnostic
                .owner
                .as_deref()
                .is_some_and(|owner| owner.contains("plugin.lua"))
                && diagnostic
                    .message
                    .contains("ui.tools callback returned invalid data")
                && diagnostic.message.contains("'spans' must be an array")
        }),
        "attributed broken-tool diagnostic missing: {diagnostics:?}"
    );
    let replaced = latest_replaced(&term.trace);
    assert!(
        replaced.iter().any(|line| line.contains("M2> ")),
        "the valid messages hook still uses its new output: {replaced:?}"
    );
    assert!(
        replaced.iter().any(|line| line.contains("read")),
        "the fallback tool row still renders the call: {replaced:?}"
    );
    assert!(
        !replaced
            .iter()
            .any(|line| line.contains("T1 ") || line.contains("A1> ")),
        "broken surface fell back and old output was replaced: {replaced:?}"
    );
    assert_eq!(
        model.requests().len(),
        2,
        "reloading a broken hook executes no model turn"
    );
    model.check_exhausted();
    within(term.finish()).await.unwrap();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Resize debounce, bounded replay, and geometry parity.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn initial_attach_over_64_records_commits_ordinary_bounded_rows() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    const TURNS: usize = 36;
    for index in 0..TURNS {
        model.reply(&format!("answer {index:02}"), vec![]);
    }
    let hl = fx.headless(Arc::clone(&model), None);
    within(hl.create("s1")).await.unwrap();
    for index in 0..TURNS {
        turn_ok(&hl, &format!("question {index:02}")).await;
    }
    assert_eq!(session_records(&fx.store_root, "s1.jsonl").len(), TURNS * 2);

    let term = RunningTerminal::start(&hl, loop_config(80, 24), None);
    wait_for(|| {
        any_committed_contains(&term.trace, "answer 35")
            && any_committed_contains(&term.trace, "question 00")
    })
    .await;
    assert_eq!(
        replaced_count(&term.trace),
        0,
        "initial attach uses the ordinary commit path"
    );
    assert!(
        committed_count(&term.trace) >= 1,
        "history pages become one ordinary bounded commit"
    );
    assert_eq!(model.requests().len(), TURNS);
    model.check_exhausted();
    within(term.finish()).await.unwrap();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn bounded_replay_reports_older_history_and_keeps_the_newest_rows() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    const TURNS: usize = 30;
    for index in 0..TURNS {
        model.reply(&format!("answer {index:02}"), vec![]);
    }
    let long_reply = format!(
        "```\n{}\n```",
        (0..1_100)
            .map(|index| format!("long line {index:03}"))
            .collect::<Vec<_>>()
            .join("\n")
    );
    model.reply(&long_reply, vec![]);
    let hl = fx.headless(Arc::clone(&model), None);
    within(hl.create("s1")).await.unwrap();
    for index in 0..TURNS {
        turn_ok(&hl, &format!("question {index:02}")).await;
    }
    turn_ok(&hl, "one long answer").await;

    let term = RunningTerminal::start(&hl, loop_config(80, 24), None);
    wait_for(|| any_committed_contains(&term.trace, "long line 1099")).await;
    let rows = transcript(&term.trace);
    assert!(
        rows.iter().any(|line| line.contains(EARLIER_NOTICE)),
        "bounded fallback points to /history: {rows:?}"
    );
    assert!(
        !rows.iter().any(|line| line.contains("question 00")),
        "oldest rows beyond the budget are omitted: {rows:?}"
    );
    assert!(
        rows.len() <= 1_000,
        "rendered rows stay within the documented budget: {}",
        rows.len()
    );
    assert_eq!(
        model.requests().len(),
        TURNS + 1,
        "replay itself never calls the model"
    );
    model.check_exhausted();
    within(term.finish()).await.unwrap();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn resize_bursts_debounce_to_one_replacement_and_match_a_fresh_width() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    const TURNS: usize = 12;
    for index in 0..TURNS {
        model.reply(
            &format!("answer {index:02} with a sentence that wraps differently at narrow widths"),
            vec![],
        );
    }
    let hl = fx.headless(Arc::clone(&model), None);
    within(hl.create("s1")).await.unwrap();
    for index in 0..TURNS {
        turn_ok(&hl, &format!("question {index:02}")).await;
    }

    let term = RunningTerminal::start(&hl, loop_config(80, 24), None);
    wait_for(|| any_committed_contains(&term.trace, "answer 11")).await;
    assert_eq!(replaced_count(&term.trace), 0);

    // Resize burst inside one 75 ms quiet window.
    term.input.push(InputEvent::Resize {
        width: 64,
        height: 22,
    });
    term.input.push(InputEvent::Resize {
        width: 52,
        height: 20,
    });
    term.input.push(InputEvent::Resize {
        width: 54,
        height: 20,
    });
    term.input.push(InputEvent::Resize {
        width: 50,
        height: 20,
    });
    // A duplicate of the final size is not a second change.
    term.input.push(InputEvent::Resize {
        width: 50,
        height: 20,
    });
    wait_for(|| resize_seen(&term.trace, 50, 20)).await;
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    term.advance(Duration::from_millis(74));
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        replaced_count(&term.trace),
        0,
        "replacement waits for the 75 ms quiet window"
    );
    term.advance(Duration::from_millis(2));
    wait_for(|| replaced_count(&term.trace) == 1).await;
    let replacement = latest_replaced(&term.trace);
    assert!(
        replacement.iter().any(|line| line.contains("question 00"))
            && replacement.iter().any(|line| line.contains("answer 11")),
        "replacement contains the accepted transcript: {replacement:?}"
    );
    assert!(
        !replacement
            .iter()
            .any(|line| line.contains("question 00") && line.chars().count() > 50),
        "rows were laid out at the final width"
    );

    // Identical geometry and later clock ticks do nothing.
    term.input.push(InputEvent::Resize {
        width: 50,
        height: 20,
    });
    term.advance(TRANSCRIPT_REFLOW_DEBOUNCE * 2);
    for _ in 0..12 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        replaced_count(&term.trace),
        1,
        "identical geometry never schedules another replay"
    );

    within(term.finish()).await.unwrap();

    // Fresh terminal at the same 50-column geometry must lay out the
    // same accepted rows.
    let fresh = RunningTerminal::start(&hl, loop_config(50, 20), None);
    wait_for(|| any_committed_contains(&fresh.trace, "answer 11")).await;
    let fresh_rows = transcript(&fresh.trace);
    assert_eq!(
        replacement, fresh_rows,
        "replayed rows at 50 columns match a fresh launch at that width"
    );
    assert_eq!(model.requests().len(), TURNS);
    model.check_exhausted();
    within(fresh.finish()).await.unwrap();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn resize_keeps_installed_host_and_each_reload_runs_setup_once() {
    let fx = Fixture::new();
    write_setup_probe_plugin(&fx, "V1");
    let init = plugin_init(&fx);
    let model = QueueModel::new();
    model.reply("first answer", vec![]);
    let hl = fx.headless(Arc::clone(&model), Some(init));
    within(hl.create("s1")).await.unwrap();

    let term = RunningTerminal::start(&hl, loop_config(80, 24), None);
    push_events(&term.input, prompt("first question"));
    wait_for(|| {
        hl.confirmed_through() == 2 && !hl.is_busy() && any_committed_contains(&term.trace, "V1S")
    })
    .await;
    let initial = transcript(&term.trace);
    assert!(
        initial.iter().any(|line| line.contains("V1S1> ")),
        "initial setup runs exactly once: {initial:?}"
    );
    assert!(
        !initial.iter().any(|line| line.contains("V1S2> ")),
        "initial setup is not repeated: {initial:?}"
    );
    let host1 = hl.ui_host().expect("installed plugin host");

    // Change the plugin on disk without reloading. Resize must replay
    // through the already-installed host, whose hook still reports the
    // original version and a setup count of one.
    write_setup_probe_plugin(&fx, "V2");
    term.input.push(InputEvent::Resize {
        width: 60,
        height: 20,
    });
    wait_for(|| resize_seen(&term.trace, 60, 20)).await;
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    term.advance(TRANSCRIPT_REFLOW_DEBOUNCE + Duration::from_millis(1));
    wait_for(|| replaced_count(&term.trace) == 1).await;

    let host_after_resize = hl.ui_host().expect("installed plugin host");
    assert!(
        Arc::ptr_eq(&host1, &host_after_resize),
        "resize keeps the installed plugin host"
    );
    let resized = latest_replaced(&term.trace);
    assert!(
        resized.iter().any(|line| line.contains("V1S1> ")),
        "resize replays with the installed V1 hooks: {resized:?}"
    );
    assert!(
        !resized
            .iter()
            .any(|line| line.contains("V2") || line.contains("V1S2> ")),
        "resize neither reloads the new plugin nor reruns setup: {resized:?}"
    );

    push_events(&term.input, prompt("/reload"));
    wait_for(|| {
        replaced_count(&term.trace) == 2
            && hl.ui_host().is_some_and(|host| !Arc::ptr_eq(&host, &host1))
    })
    .await;
    let host2 = hl.ui_host().expect("first reloaded host");
    assert!(
        !Arc::ptr_eq(&host1, &host2),
        "/reload installs a fresh host"
    );
    let reloaded = latest_replaced(&term.trace);
    assert!(
        reloaded.iter().any(|line| line.contains("V2S1> ")),
        "first /reload runs the new setup exactly once: {reloaded:?}"
    );
    assert!(
        !reloaded.iter().any(|line| line.contains("V2S2> ")),
        "first /reload does not rerun setup: {reloaded:?}"
    );

    write_setup_probe_plugin(&fx, "V3");
    push_events(&term.input, prompt("/reload"));
    wait_for(|| {
        replaced_count(&term.trace) == 3
            && hl.ui_host().is_some_and(|host| !Arc::ptr_eq(&host, &host2))
    })
    .await;
    let host3 = hl.ui_host().expect("second reloaded host");
    assert!(
        !Arc::ptr_eq(&host2, &host3),
        "each /reload installs its own host"
    );
    let reloaded_again = latest_replaced(&term.trace);
    assert!(
        reloaded_again.iter().any(|line| line.contains("V3S1> ")),
        "second /reload also runs setup exactly once: {reloaded_again:?}"
    );
    assert!(
        !reloaded_again.iter().any(|line| line.contains("V3S2> ")),
        "second /reload does not rerun setup: {reloaded_again:?}"
    );
    assert_eq!(model.requests().len(), 1, "reload and resize call no model");
    model.check_exhausted();
    within(term.finish()).await.unwrap();
    within(hl.shutdown()).await;
}

// ---------------------------------------------------------------------------
// Live streaming survives a replacement; saved theme changes replace
// once after a coalesced resize.
// ---------------------------------------------------------------------------

#[tokio::test]
async fn replacement_during_live_stream_preserves_stream_and_draft_once() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    let (gate_tx, gate_rx) = tokio::sync::watch::channel(false);
    model.reply_gated_preview("STREAM-PARTIAL", "STREAM-FINAL completed", gate_rx);
    let hl = fx.headless(Arc::clone(&model), None);
    within(hl.create("s1")).await.unwrap();

    let term = RunningTerminal::start(&hl, loop_config(80, 24), None);
    push_events(&term.input, prompt("stream this"));
    wait_for(|| latest_live_contains(&term.trace, "STREAM-PARTIAL") && model.requests().len() == 1)
        .await;
    push_events(&term.input, keys("DRAFT-KEEP"));
    wait_for(|| latest_live_contains(&term.trace, "DRAFT-KEEP")).await;

    term.input.push(InputEvent::Resize {
        width: 60,
        height: 20,
    });
    wait_for(|| resize_seen(&term.trace, 60, 20)).await;
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    term.advance(TRANSCRIPT_REFLOW_DEBOUNCE + Duration::from_millis(1));
    wait_for(|| replaced_count(&term.trace) == 1).await;
    let replacement = latest_replaced(&term.trace);
    assert!(
        count_occurrences(&replacement, "stream this") == 1,
        "accepted user row appears once in the replacement: {replacement:?}"
    );
    wait_for(|| {
        let live = latest_live(&term.trace);
        live.iter().any(|line| line.contains("STREAM-PARTIAL"))
            && live.iter().any(|line| line.contains("DRAFT-KEEP"))
    })
    .await;

    gate_tx.send(true).unwrap();
    wait_for(|| hl.confirmed_through() == 2 && !hl.is_busy()).await;
    wait_for(|| any_committed_contains(&term.trace, "STREAM-FINAL")).await;
    wait_for(|| latest_live_contains(&term.trace, "DRAFT-KEEP")).await;
    let rows = transcript(&term.trace);
    assert!(
        rows.iter()
            .any(|line| line.contains("STREAM-FINAL completed")),
        "the final answer commits once after streaming: {rows:?}"
    );
    assert_eq!(
        count_occurrences(&rows, "stream this"),
        1,
        "accepted user row is not duplicated after the live replacement: {rows:?}"
    );
    assert_eq!(
        replaced_count(&term.trace),
        1,
        "only the settled resize caused playback"
    );
    assert_eq!(model.requests().len(), 1);
    model.check_exhausted();
    within(term.finish()).await.unwrap();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn saved_theme_and_pending_resize_coalesce_into_one_replacement() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("theme history one", vec![]);
    model.reply("theme history two", vec![]);
    let hl = fx.headless(Arc::clone(&model), None);
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "first question").await;
    turn_ok(&hl, "second question").await;

    let term = RunningTerminal::start(&hl, loop_config(80, 24), Some(fx.settings.clone()));
    wait_for(|| any_committed_contains(&term.trace, "theme history two")).await;

    // Schedule a debounced resize, then confirm a changed theme before
    // the clock reaches the resize deadline.
    term.input.push(InputEvent::Resize {
        width: 64,
        height: 20,
    });
    push_events(&term.input, prompt("/theme"));
    push_events(&term.input, keys("default-light"));
    push_events(&term.input, prompt(""));
    wait_for(|| {
        replaced_count(&term.trace) == 1
            && load_preference(&fx.settings).0.as_deref() == Some("default-light")
    })
    .await;
    assert_eq!(
        load_preference(&fx.settings).0.as_deref(),
        Some("default-light"),
        "confirm saved the changed preference"
    );
    assert!(preference_path(&fx.settings).exists());
    let replacement = latest_replaced(&term.trace);
    assert!(
        replacement
            .iter()
            .any(|line| line.contains("theme history one"))
            && replacement
                .iter()
                .any(|line| line.contains("theme history two")),
        "the coalesced replacement retained history: {replacement:?}"
    );

    // The old resize deadline no longer triggers a second rebuild.
    term.advance(TRANSCRIPT_REFLOW_DEBOUNCE * 2);
    for _ in 0..16 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        replaced_count(&term.trace),
        1,
        "saved theme and pending resize coalesced into one replacement"
    );
    assert_eq!(model.requests().len(), 2);
    model.check_exhausted();
    within(term.finish()).await.unwrap();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn theme_preview_and_cancel_never_replay_the_transcript() {
    let fx = Fixture::new();
    let model = QueueModel::new();
    model.reply("stable theme row", vec![]);
    let hl = fx.headless(Arc::clone(&model), None);
    within(hl.create("s1")).await.unwrap();
    turn_ok(&hl, "theme question").await;

    let term = RunningTerminal::start(&hl, loop_config(80, 24), Some(fx.settings.clone()));
    wait_for(|| any_committed_contains(&term.trace, "stable theme row")).await;
    let before_open = live_count(&term.trace);
    push_events(&term.input, prompt("/theme"));
    wait_for(|| live_count(&term.trace) > before_open).await;
    let before_preview = live_count(&term.trace);
    term.input.push(InputEvent::Down);
    wait_for(|| live_count(&term.trace) > before_preview).await;
    let before_cancel = live_count(&term.trace);
    term.input.push(InputEvent::Escape);
    wait_for(|| live_count(&term.trace) > before_cancel).await;
    term.advance(TRANSCRIPT_REFLOW_DEBOUNCE * 2);
    for _ in 0..12 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        replaced_count(&term.trace),
        0,
        "preview and cancel must not replay the transcript"
    );
    assert!(
        !preference_path(&fx.settings).exists(),
        "cancel persists no theme preference"
    );
    assert_eq!(model.requests().len(), 1);
    model.check_exhausted();
    within(term.finish()).await.unwrap();
    within(hl.shutdown()).await;
}
