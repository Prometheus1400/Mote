//! Quiet transcript acceptance trace: real bundled UI, real native tools
//! and Code Mode, scripted model replies, and actual replay of the
//! accepted session through the terminal frontend at narrow and wide
//! widths. No live models, network services or ambient preferences.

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
    Call, CancelToken, Event, Limits, Model, ModelAddress, ModelError, ModelResolver, Pending,
    Preview, Reply, Request, ResultOf, TurnId,
};
use mote::headless::{PersistentConfig, PersistentHeadless};
use mote::terminal::frontend::theme::ColorCapability;
use mote::terminal::{
    CaptureSink, Clock, InputEvent, LoopConfig, ManualClock, SharedQueueInput, TraceEntry,
    TypedTraceEntry, WriteKind, display_width, run_terminal_with_theme,
};
use serde_json::{Value, json};
use tempfile::TempDir;

const DEADLOCK: Duration = Duration::from_secs(20);
const NARROW: u16 = 40;
const WIDE: u16 = 100;
const PROSE_ONE: &str = "QUIET_PROSE_ALPHA kept intact.";
const PROSE_TWO: &str = "QUIET_PROSE_BETA also intact.";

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
    gate: Option<(usize, Arc<Gate>)>,
}

impl QueueModel {
    fn new() -> Arc<QueueModel> {
        Self::with_gate(None)
    }

    fn gated(gate: Arc<Gate>, hold_attempt: usize) -> Arc<QueueModel> {
        Self::with_gate(Some((hold_attempt, gate)))
    }

    fn with_gate(gate: Option<(usize, Arc<Gate>)>) -> Arc<QueueModel> {
        Arc::new(QueueModel {
            queue: Mutex::new(VecDeque::new()),
            captured: Mutex::new(Vec::new()),
            attempts: AtomicUsize::new(0),
            gate,
        })
    }

    fn reply(&self, text: &str, calls: Vec<Call>) {
        self.queue.lock().unwrap().push_back(Reply {
            effort: None,
            replay: None,
            usage: None,
            metadata: None,
            text: text.to_string(),
            calls,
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
        _emit: Arc<dyn Fn(Preview) + Send + Sync>,
    ) -> Pending<'_, Result<Reply, ModelError>> {
        let attempt = self.attempts.fetch_add(1, Ordering::SeqCst);
        let reply = self
            .queue
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or_else(|| panic!("unexpected model attempt: {:?}", req.input));
        self.captured.lock().unwrap().push((*req).clone());
        let gate = self
            .gate
            .as_ref()
            .filter(|(held, _)| *held == attempt)
            .map(|(_, gate)| Arc::clone(gate));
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
        let events: Arc<Mutex<Vec<(TurnId, Event)>>> = Arc::new(Mutex::new(Vec::new()));
        let observe = {
            let events = Arc::clone(&events);
            Arc::new(move |turn: TurnId, event: Event| {
                events.lock().unwrap().push((turn, event));
            }) as mote::contracts::Observe
        };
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
            observe,
        }))
    }

    fn headless(&self, model: Arc<QueueModel>) -> Arc<PersistentHeadless> {
        self.headless_with_init(model, None)
    }
}

fn prepare_acceptance_workspace(fx: &Fixture) {
    fx.write(
        "work/README.md",
        "alpha README body\nbeta README body\ngamma README body\n",
    );
    fx.write("work/note.txt", "teh quiet note\n");
}

fn script_acceptance_turn(model: &QueueModel) {
    model.reply(
        "",
        vec![
            scripted_call("read-1", "read", json!({"path": "README.md"})),
            scripted_call(
                "edit-1",
                "edit",
                json!({"path": "note.txt", "old": "teh", "new": "the"}),
            ),
            scripted_call(
                "write-1",
                "write",
                json!({
                    "path": "out/draft.txt",
                    "content": "written draft\nbright second line\n",
                }),
            ),
            scripted_call(
                "codemode-1",
                "codemode",
                json!({
                    "code": "const ok = await tools.read({path:'README.md'}); \
                const missing = await tools.read({path:'nested-missing.txt'}); \
                return 'ok=' + ok.status + '; missing=' + missing.status;",
                }),
            ),
            scripted_call(
                "read-failed",
                "read",
                json!({"path": "top-level-missing.txt"}),
            ),
        ],
    );
    model.reply(&format!("{PROSE_ONE}\n\n{PROSE_TWO}"), vec![]);
}

fn session_bytes(store_root: &Path, filename: &str) -> Vec<u8> {
    std::fs::read(store_root.join(filename)).expect("session JSONL is readable")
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

fn tool_entry<'a>(records: &'a [Value], id: &str) -> &'a Value {
    records
        .iter()
        .find(|record| record["entry"]["kind"] == "tool" && record["entry"]["outcome"]["id"] == id)
        .map(|record| &record["entry"])
        .unwrap_or_else(|| panic!("no recorded tool entry {id}"))
}

fn scripted_call(id: &str, name: &str, args: Value) -> Call {
    Call {
        id: id.to_string(),
        name: name.to_string(),
        args: args.to_string(),
    }
}

fn loop_config(width: u16, height: u16) -> LoopConfig {
    LoopConfig {
        width,
        height,
        tick_interval: Duration::from_millis(1),
    }
}

async fn replay_at(
    headless: &Arc<PersistentHeadless>,
    width: u16,
    height: u16,
) -> (Vec<String>, Vec<TraceEntry>) {
    let (rows, entries, _) = replay_at_typed(
        headless,
        width,
        height,
        &["QUIET_PROSE_ALPHA", "QUIET_PROSE_BETA"],
    )
    .await;
    (rows, entries)
}

async fn replay_at_typed(
    headless: &Arc<PersistentHeadless>,
    width: u16,
    height: u16,
    settled_markers: &[&str],
) -> (Vec<String>, Vec<TraceEntry>, Vec<TypedTraceEntry>) {
    let manual = Arc::new(ManualClock::new());
    let clock: Arc<dyn Clock> = manual.clone();
    let sink = CaptureSink::new(clock.clone());
    let trace = sink.trace_handle();
    let typed = sink.typed_trace_handle();
    let input = SharedQueueInput::new();
    let handle = tokio::spawn(run_terminal_with_theme(
        Arc::clone(headless),
        input.clone(),
        sink,
        clock,
        loop_config(width, height),
        None,
        ColorCapability::TrueColor,
    ));

    wait_for(|| {
        let entries = trace.lock().unwrap();
        settled_markers.iter().all(|needle| {
            entries.iter().any(|entry| {
                entry.kind == WriteKind::Committed
                    && entry.lines.iter().any(|line| line.contains(needle))
            })
        })
    })
    .await;

    input.push(InputEvent::InterruptKey);
    let mut presses = 0usize;
    while !handle.is_finished() {
        tokio::task::yield_now().await;
        presses += 1;
        if presses % 1_000 == 0 {
            input.push(InputEvent::InterruptKey);
        }
    }
    handle.await.expect("terminal task panicked").unwrap();

    let entries = trace.lock().unwrap().clone();
    let mut rows = Vec::new();
    for entry in &entries {
        match entry.kind {
            WriteKind::Committed => rows.extend(entry.lines.iter().cloned()),
            WriteKind::Replaced => rows = entry.lines.clone(),
            _ => {}
        }
    }
    (rows, entries, typed.lock().unwrap().clone())
}

fn normalize(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn assert_fits(entries: &[TraceEntry], width: u16, label: &str) {
    for entry in entries {
        for line in &entry.lines {
            let measured = display_width(line);
            assert!(
                measured <= usize::from(width),
                "{label}: line overflows {width} columns ({measured}): {line:?}"
            );
        }
    }
}

fn print_plain(width: u16, rows: &[String]) {
    println!("\n=== quiet transcript replay at {width} columns ===");
    for (index, row) in rows.iter().enumerate() {
        println!("{:>3} |{}|", index + 1, row);
    }
}

#[tokio::test]
async fn quiet_transcript_replays_reads_edits_writes_codemode_and_failure_at_both_widths() {
    let fx = Fixture::new();
    prepare_acceptance_workspace(&fx);
    let note = fx.work.join("note.txt");
    let draft = fx.work.join("out/draft.txt");

    let model = QueueModel::new();
    script_acceptance_turn(&model);

    let hl = fx.headless(Arc::clone(&model));
    within(hl.create("s1")).await.unwrap();
    within(hl.turn("review this workspace".to_string()))
        .await
        .unwrap_or_else(|fault| panic!("scripted acceptance turn failed: {fault:?}"));

    assert_eq!(model.requests().len(), 2);
    model.check_exhausted();
    assert_eq!(
        std::fs::read_to_string(&note).unwrap(),
        "the quiet note\n",
        "the scripted edit ran through the real native tool"
    );
    assert_eq!(
        std::fs::read_to_string(&draft).unwrap(),
        "written draft\nbright second line\n",
        "the scripted write ran through the real native tool"
    );

    // The accepted session really contains the read, edit, write, nested
    // Code Mode children, and a failed call.
    let records = session_records(&fx.store_root, "s1.jsonl");
    let read = tool_entry(&records, "read-1");
    assert_eq!(read["outcome"]["status"], json!("succeeded"));
    let edit = tool_entry(&records, "edit-1");
    assert_eq!(edit["outcome"]["status"], json!("succeeded"));
    let write = tool_entry(&records, "write-1");
    assert_eq!(write["outcome"]["status"], json!("succeeded"));
    let codemode = tool_entry(&records, "codemode-1");
    assert_eq!(codemode["outcome"]["status"], json!("succeeded"));
    let children = codemode["children"]
        .as_array()
        .expect("nested child records");
    assert_eq!(children.len(), 2, "two nested Code Mode children");
    assert_eq!(children[0]["name"], json!("read"));
    assert_eq!(children[0]["status"], json!("succeeded"));
    assert_eq!(children[1]["name"], json!("read"));
    assert_eq!(children[1]["status"], json!("failed"));
    let failed = tool_entry(&records, "read-failed");
    assert_eq!(failed["outcome"]["status"], json!("failed"));

    // Remove/revert the live side effects before replay. A real replay
    // must neither rerun tools nor append session records or model calls.
    std::fs::write(&note, "teh quiet note\n").unwrap();
    std::fs::remove_file(&draft).unwrap();
    let log_before = session_bytes(&fx.store_root, "s1.jsonl");
    let recorded_rows = session_records(&fx.store_root, "s1.jsonl").len();

    for (width, height) in [(NARROW, 30), (WIDE, 30)] {
        let (rows, entries) = replay_at(&hl, width, height).await;
        print_plain(width, &rows);
        assert_fits(&entries, width, &format!("{width}-column replay"));

        let plain = rows.join("\n");
        let normalized = normalize(&plain);
        for marker in ["read", "edit", "write", "codemode"] {
            assert!(
                plain.to_ascii_lowercase().contains(marker),
                "{width} columns: missing {marker} marker in {rows:?}"
            );
        }
        assert!(
            plain.contains('▸'),
            "{width} columns: quiet tool marker missing from {rows:?}"
        );
        assert!(
            plain.contains("1 failed")
                && normalized.contains("failed to read top-level-missing.txt"),
            "{width} columns: recorded failure is not visible: {rows:?}"
        );
        assert!(
            !plain.contains("read README.md"),
            "{width} columns: per-call success header rendered alongside the group: {rows:?}"
        );
        assert!(
            normalize(PROSE_ONE)
                .split_whitespace()
                .all(|word| normalized.contains(word)),
            "{width} columns: assistant prose from the first paragraph is incomplete: {rows:?}"
        );
        assert!(
            normalized.contains(&normalize(PROSE_ONE)),
            "{width} columns: first assistant paragraph lost or changed: {rows:?}"
        );
        assert!(
            normalized.contains(&normalize(PROSE_TWO)),
            "{width} columns: second assistant paragraph lost or changed: {rows:?}"
        );
        assert_eq!(
            rows.iter()
                .map(|row| row.matches("QUIET_PROSE_ALPHA").count())
                .sum::<usize>(),
            1,
            "{width} columns: assistant prose replayed exactly once"
        );
        assert_eq!(
            rows.iter()
                .map(|row| row.matches("QUIET_PROSE_BETA").count())
                .sum::<usize>(),
            1,
            "{width} columns: second paragraph replayed exactly once"
        );

        assert_eq!(
            std::fs::read_to_string(&note).unwrap(),
            "teh quiet note\n",
            "{width} columns: replay must not execute the recorded edit"
        );
        assert!(
            !draft.exists(),
            "{width} columns: replay must not execute the recorded write"
        );
        assert_eq!(
            session_bytes(&fx.store_root, "s1.jsonl"),
            log_before,
            "{width} columns: replay must not rewrite the session"
        );
        assert_eq!(
            session_records(&fx.store_root, "s1.jsonl").len(),
            recorded_rows
        );
        assert_eq!(
            model.requests().len(),
            2,
            "{width} columns: replay must not call the model"
        );
        model.check_exhausted();
    }

    within(hl.shutdown()).await;
}

#[tokio::test]
async fn custom_tool_group_receives_consecutive_pairs_without_call_headers() {
    let fx = Fixture::new();
    prepare_acceptance_workspace(&fx);
    fx.write(
        "plugins/plugin.lua",
        r#"return { setup = function()
    mote.register_ui_tools(function(ctx)
        return { spans = { { text = "PER_CALL_HEADER " .. tostring(ctx.name or ""), token = "tool.name" } } }
    end)
    mote.register_ui_tool_group(function(ctx)
        local names = {}
        for i = 1, #(ctx.calls or {}) do
            names[#names + 1] = ctx.calls[i].name or "?"
        end
        return { spans = { {
            text = "CUSTOM_GROUP " .. tostring(#names) .. " " .. table.concat(names, " "),
            token = "accent",
        } } }
    end)
end }"#,
    );
    let init = fx.write("plugins/init.lua", r#"return { "./plugin.lua" }"#);
    let model = QueueModel::new();
    script_acceptance_turn(&model);
    let hl = fx.headless_with_init(Arc::clone(&model), Some(init));
    within(hl.create("s1")).await.unwrap();
    within(hl.turn("review this workspace".to_string()))
        .await
        .unwrap_or_else(|fault| panic!("scripted acceptance turn failed: {fault:?}"));
    assert_eq!(model.requests().len(), 2);
    model.check_exhausted();

    let log_before = session_bytes(&fx.store_root, "s1.jsonl");
    for (width, height) in [(NARROW, 30), (WIDE, 30)] {
        let (rows, entries) = replay_at(&hl, width, height).await;
        print_plain(width, &rows);
        assert_fits(
            &entries,
            width,
            &format!("custom-hook {width}-column replay"),
        );
        let normalized = normalize(&rows.join("\n"));
        assert!(
            normalized.contains("CUSTOM_GROUP 5 read edit write codemode read"),
            "{width} columns: custom tool_group did not receive consecutive pairs in order: {rows:?}"
        );
        assert!(
            !normalized.contains("PER_CALL_HEADER"),
            "{width} columns: per-call hook ran even though tool_group succeeded: {rows:?}"
        );
        assert!(normalized.contains(&normalize(PROSE_ONE)));
        assert!(normalized.contains(&normalize(PROSE_TWO)));
        assert_eq!(
            session_bytes(&fx.store_root, "s1.jsonl"),
            log_before,
            "{width} columns: replay must not rewrite the session"
        );
        assert_eq!(
            model.requests().len(),
            2,
            "{width} columns: replay must not call the model"
        );
    }

    within(hl.shutdown()).await;
}

const LEAD_PROSE_ONE: &str = "LEAD_PROSE_ALPHA before group.";
const LEAD_PROSE_TWO: &str = "LEAD_PROSE_BETA before group.";
const FOLLOW_PROSE: &str = "FOLLOW_PROSE after group.";

fn script_spacing_turn(model: &QueueModel) {
    model.reply(
        &format!("{LEAD_PROSE_ONE}\n\n{LEAD_PROSE_TWO}"),
        vec![
            scripted_call("read-1", "read", json!({"path": "README.md"})),
            scripted_call(
                "edit-1",
                "edit",
                json!({"path": "note.txt", "old": "teh", "new": "the"}),
            ),
            scripted_call(
                "write-1",
                "write",
                json!({"path": "out/draft.txt", "content": "written draft\n"}),
            ),
            scripted_call("shell-1", "shell", json!({"command": "echo shell-marker"})),
            scripted_call(
                "codemode-1",
                "codemode",
                json!({"code": "return 'code-marker';"}),
            ),
            scripted_call(
                "read-failed",
                "read",
                json!({"path": "top-level-missing.txt"}),
            ),
        ],
    );
    model.reply(FOLLOW_PROSE, vec![]);
}

fn latest_typed_live(
    typed: &[TypedTraceEntry],
) -> Option<Vec<mote::terminal::frontend::styled::StyledLine>> {
    typed
        .iter()
        .rev()
        .find(|entry| entry.kind == WriteKind::Live)
        .map(|entry| entry.lines.clone())
}

fn is_unpainted_blank(line: &mote::terminal::frontend::styled::StyledLine) -> bool {
    line.plain_text().is_empty()
        && line.background.is_none()
        && line.spans.iter().all(|span| span.background.is_none())
}

fn is_painted_band(line: &mote::terminal::frontend::styled::StyledLine) -> bool {
    line.background
        .as_ref()
        .is_some_and(|token| token.as_str() == "message.userBackground")
        || line.spans.iter().any(|span| {
            span.background
                .as_ref()
                .is_some_and(|token| token.as_str() == "message.userBackground")
        })
}

fn assert_group_spacing(rows: &[String], width: u16, context: &str) {
    let lead_end = rows
        .iter()
        .position(|row| row.contains("LEAD_PROSE_BETA"))
        .unwrap_or_else(|| panic!("{context} {width}: missing leading prose in {rows:?}"));
    assert!(
        rows.get(lead_end + 1).is_some_and(|row| row.is_empty()),
        "{context} {width}: exactly one blank after leading prose: {rows:?}"
    );
    let first_group = lead_end + 2;
    assert!(
        rows.get(first_group).is_some_and(|row| !row.is_empty()),
        "{context} {width}: group starts after one blank: {rows:?}"
    );
    let follow = rows
        .iter()
        .position(|row| row.contains("FOLLOW_PROSE"))
        .unwrap_or_else(|| panic!("{context} {width}: missing following prose in {rows:?}"));
    assert_eq!(
        follow.checked_sub(1).and_then(|index| rows.get(index)),
        Some(&String::new()),
        "{context} {width}: exactly one blank before following prose: {rows:?}"
    );
    let last_group = follow - 2;
    assert!(
        last_group >= first_group,
        "{context} {width}: group missing: {rows:?}"
    );
    for (index, row) in rows
        .iter()
        .enumerate()
        .take(last_group + 1)
        .skip(first_group)
    {
        assert!(
            !row.is_empty(),
            "{context} {width}: no internal or trailing group blank at {index}: {rows:?}"
        );
    }
    assert_eq!(
        rows.iter()
            .map(|row| row.matches("LEAD_PROSE_ALPHA").count())
            .sum::<usize>(),
        1
    );
    assert_eq!(
        rows.iter()
            .map(|row| row.matches("LEAD_PROSE_BETA").count())
            .sum::<usize>(),
        1
    );
    assert_eq!(
        rows.iter()
            .map(|row| row.matches("FOLLOW_PROSE").count())
            .sum::<usize>(),
        1
    );
    assert_eq!(
        rows.iter().filter(|row| row.contains("README.md")).count(),
        1,
        "{context} {width}: read row once: {rows:?}"
    );
    assert_eq!(
        rows.iter().filter(|row| row.contains("note.txt")).count(),
        1,
        "{context} {width}: edit row once: {rows:?}"
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("out/draft.txt"))
            .count(),
        1,
        "{context} {width}: write row once: {rows:?}"
    );
    assert_eq!(
        rows.iter()
            .filter(|row| row.contains("shell") && !row.starts_with('╰'))
            .count(),
        1,
        "{context} {width}: shell row once: {rows:?}"
    );
    assert_eq!(
        rows.iter().filter(|row| row.contains("codemode")).count(),
        1,
        "{context} {width}: codemode row once: {rows:?}"
    );
    assert_eq!(
        rows.last().map(|row| row.contains("FOLLOW_PROSE")),
        Some(true),
        "{context} {width}: committed rows end at following prose without an artificial trailing blank: {rows:?}"
    );
}

#[tokio::test]
async fn quiet_transcript_replay_spacing_prose_group_prose_and_composer_at_both_widths() {
    let fx = Fixture::new();
    prepare_acceptance_workspace(&fx);
    let model = QueueModel::new();
    script_spacing_turn(&model);
    let hl = fx.headless(Arc::clone(&model));
    within(hl.create("s1")).await.unwrap();
    within(hl.turn("check spacing".to_string()))
        .await
        .unwrap_or_else(|fault| panic!("scripted spacing turn failed: {fault:?}"));
    assert_eq!(model.requests().len(), 2);
    model.check_exhausted();

    let log_before = session_bytes(&fx.store_root, "s1.jsonl");
    for (width, height) in [(NARROW, 30), (WIDE, 30)] {
        let (rows, entries, typed) =
            replay_at_typed(&hl, width, height, &["LEAD_PROSE_ALPHA", "FOLLOW_PROSE"]).await;
        print_plain(width, &rows);
        assert_fits(&entries, width, &format!("spacing {width}-column replay"));
        assert_group_spacing(&rows, width, "replay");

        let live = latest_typed_live(&typed).expect("composer live frame");
        let first_band = live
            .iter()
            .position(is_painted_band)
            .expect("composer painted band present");
        assert!(
            first_band >= 1 && is_unpainted_blank(&live[first_band - 1]),
            "{width}: exactly one unpainted blank row directly above composer band: {live:?}"
        );
        assert!(
            live[..first_band - 1]
                .iter()
                .all(|line| !is_unpainted_blank(line)),
            "{width}: no extra unpainted blank gap above composer: {live:?}"
        );
        let band_rows = live[first_band..]
            .iter()
            .take_while(|line| is_painted_band(line))
            .count();
        assert!(
            band_rows >= 3,
            "{width}: composer band stays painted and contiguous: {live:?}"
        );
        assert!(
            live.get(first_band + band_rows)
                .is_some_and(|line| !is_painted_band(line)),
            "{width}: footer follows painted composer band: {live:?}"
        );

        assert_eq!(session_bytes(&fx.store_root, "s1.jsonl"), log_before);
        assert_eq!(model.requests().len(), 2);
    }
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn live_held_group_spacing_and_composer_gap_at_both_widths() {
    let fx = Fixture::new();
    prepare_acceptance_workspace(&fx);
    let gate = Gate::new();
    let model = QueueModel::gated(Arc::clone(&gate), 1);
    model.reply(
        LEAD_PROSE_ONE,
        vec![
            scripted_call("read-1", "read", json!({"path": "README.md"})),
            scripted_call("shell-1", "shell", json!({"command": "echo shell-marker"})),
            scripted_call(
                "codemode-1",
                "codemode",
                json!({"code": "return 'code-marker';"}),
            ),
        ],
    );
    model.reply(FOLLOW_PROSE, vec![]);
    let hl = fx.headless(Arc::clone(&model));
    within(hl.create("s1")).await.unwrap();

    let manual = Arc::new(ManualClock::new());
    let clock: Arc<dyn Clock> = manual.clone();
    let sink = CaptureSink::new(clock.clone());
    let trace = sink.trace_handle();
    let typed = sink.typed_trace_handle();
    let input = SharedQueueInput::new();
    let handle = tokio::spawn(run_terminal_with_theme(
        Arc::clone(&hl),
        input.clone(),
        sink,
        clock,
        loop_config(NARROW, 30),
        None,
        ColorCapability::TrueColor,
    ));
    for ch in "hold mixed group".chars() {
        input.push(InputEvent::Char(ch));
    }
    input.push(InputEvent::Enter);

    wait_for(|| {
        gate.started.load(Ordering::SeqCst)
            && typed
                .lock()
                .unwrap()
                .iter()
                .rev()
                .find(|entry| entry.kind == WriteKind::Live)
                .is_some_and(|entry| {
                    let text: Vec<String> =
                        entry.lines.iter().map(|line| line.plain_text()).collect();
                    text.iter().any(|line| line.contains("README.md"))
                        && text.iter().any(|line| line.contains("shell"))
                        && text.iter().any(|line| line.contains("codemode"))
                })
    })
    .await;
    assert!(
        trace
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .all(|entry| entry
                .lines
                .iter()
                .all(|line| !line.contains("FOLLOW_PROSE"))),
        "held final prose must not commit"
    );

    let mut previous_live_writes = trace
        .lock()
        .unwrap()
        .iter()
        .filter(|entry| entry.kind == WriteKind::Live)
        .count();
    for width in [NARROW, WIDE] {
        if width == WIDE {
            input.push(InputEvent::Resize {
                width: WIDE,
                height: 30,
            });
            wait_for(|| {
                trace
                    .lock()
                    .unwrap()
                    .iter()
                    .filter(|entry| entry.kind == WriteKind::Live)
                    .count()
                    > previous_live_writes
            })
            .await;
            wait_for(|| {
                typed
                    .lock()
                    .unwrap()
                    .iter()
                    .rev()
                    .find(|entry| entry.kind == WriteKind::Live)
                    .is_some_and(|entry| {
                        entry
                            .lines
                            .iter()
                            .any(|line| line.plain_text().contains("README.md"))
                    })
            })
            .await;
            previous_live_writes = trace
                .lock()
                .unwrap()
                .iter()
                .filter(|entry| entry.kind == WriteKind::Live)
                .count();
        }
        let live = latest_typed_live(&typed.lock().unwrap()).expect("live held frame");
        let first_group = live
            .iter()
            .position(|line| line.plain_text().contains("README.md"))
            .expect("group read row live");
        assert!(
            first_group >= 1 && is_unpainted_blank(&live[first_group - 1]),
            "{width}: exactly one blank before live group after leading prose: {live:?}"
        );
        assert!(
            first_group < 2 || !is_unpainted_blank(&live[first_group - 2]),
            "{width}: only one blank before group: {live:?}"
        );
        let first_band = live
            .iter()
            .position(is_painted_band)
            .expect("composer band present in held frame");
        assert!(
            first_band >= 2,
            "{width}: working indicator and separator stay above composer: {live:?}"
        );
        assert!(
            !is_unpainted_blank(&live[first_band - 1]),
            "{width}: no unpainted gap directly above painted composer while working: {live:?}"
        );
        assert!(
            live[first_band - 1].plain_text().contains("working"),
            "{width}: working indicator sits directly above painted composer: {live:?}"
        );
        assert_eq!(
            live[..first_band]
                .iter()
                .filter(|line| is_unpainted_blank(line))
                .count(),
            1,
            "{width}: exactly one separator above live activity: {live:?}"
        );
        let band_rows = live[first_band..]
            .iter()
            .take_while(|line| is_painted_band(line))
            .count();
        assert!(
            band_rows >= 3,
            "{width}: painted composer band contiguous: {live:?}"
        );
        assert!(
            live.get(first_band + band_rows)
                .is_some_and(|line| !is_painted_band(line)),
            "{width}: footer follows painted composer band: {live:?}"
        );
        for (index, line) in live
            .iter()
            .enumerate()
            .take(first_band - 1)
            .skip(first_group)
        {
            assert!(
                !line.plain_text().is_empty(),
                "{width}: no blank inside live group at row {index}: {live:?}"
            );
        }
        let text: Vec<String> = live.iter().map(|line| line.plain_text()).collect();
        assert_eq!(
            text.iter().filter(|row| row.contains("README.md")).count(),
            1
        );
        assert_eq!(
            text.iter()
                .filter(|row| row.contains("shell") && !row.starts_with('╰'))
                .count(),
            1
        );
        assert_eq!(
            text.iter().filter(|row| row.contains("codemode")).count(),
            1
        );
        assert!(
            live.iter()
                .all(|line| !line.plain_text().contains("FOLLOW_PROSE"))
        );
    }

    gate.release();
    wait_for(|| !hl.is_busy()).await;
    wait_for(|| {
        trace
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .any(|entry| entry.lines.iter().any(|line| line.contains("FOLLOW_PROSE")))
    })
    .await;
    input.push(InputEvent::InterruptKey);
    within(async {
        while !handle.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    handle.await.expect("terminal task panicked").unwrap();
    assert_eq!(model.requests().len(), 2);
    model.check_exhausted();
    within(hl.shutdown()).await;
}

async fn assert_running_turn_spacing(width: u16, height: u16) {
    let fx = Fixture::new();
    prepare_acceptance_workspace(&fx);
    let gate = Gate::new();
    let model = QueueModel::gated(Arc::clone(&gate), 0);
    model.reply("late held response", vec![]);
    let hl = fx.headless(Arc::clone(&model));
    within(hl.create("s1")).await.unwrap();

    let manual = Arc::new(ManualClock::new());
    let clock: Arc<dyn Clock> = manual;
    let sink = CaptureSink::new(clock.clone());
    let trace = sink.trace_handle();
    let typed = sink.typed_trace_handle();
    let input = SharedQueueInput::new();
    let handle = tokio::spawn(run_terminal_with_theme(
        Arc::clone(&hl),
        input.clone(),
        sink,
        clock,
        loop_config(width, height),
        None,
        ColorCapability::TrueColor,
    ));
    for ch in "hold this turn".chars() {
        input.push(InputEvent::Char(ch));
    }
    input.push(InputEvent::Enter);

    wait_for(|| gate.started.load(Ordering::SeqCst)).await;
    wait_for(|| {
        latest_typed_live(&typed.lock().unwrap()).is_some_and(|lines| {
            lines
                .iter()
                .any(|line| line.plain_text().contains("working"))
        })
    })
    .await;
    let live = latest_typed_live(&typed.lock().unwrap()).expect("running live frame");
    let first_band = live
        .iter()
        .position(is_painted_band)
        .expect("composer painted band in running frame");
    assert_eq!(
        first_band, 2,
        "{width}x{height}: running live rows are separator, working indicator, then composer: {live:?}"
    );
    assert!(
        is_unpainted_blank(&live[0]),
        "{width}x{height}: one unpainted separator follows the submitted transcript: {live:?}"
    );
    assert!(
        live[1].plain_text().contains("working"),
        "{width}x{height}: working indicator follows the separator: {live:?}"
    );
    assert!(
        !is_unpainted_blank(&live[first_band - 1]),
        "{width}x{height}: no unpainted separator between working indicator and composer: {live:?}"
    );
    let band_rows = live[first_band..]
        .iter()
        .take_while(|line| is_painted_band(line))
        .count();
    assert_eq!(
        band_rows, 3,
        "{width}x{height}: composer band keeps its painted rows: {live:?}"
    );
    assert!(
        live.get(first_band + band_rows)
            .is_some_and(|line| !is_painted_band(line)),
        "{width}x{height}: footer remains below composer band: {live:?}"
    );
    assert!(
        trace.lock().unwrap().iter().any(|entry| {
            entry.kind == WriteKind::Committed
                && entry
                    .lines
                    .iter()
                    .any(|line| line.contains("hold this turn"))
        }),
        "{width}x{height}: submitted user transcript committed before running activity"
    );

    let commits_before = trace
        .lock()
        .unwrap()
        .iter()
        .filter(|entry| entry.kind == WriteKind::Committed)
        .count();
    let live_before = trace
        .lock()
        .unwrap()
        .iter()
        .filter(|entry| entry.kind == WriteKind::Live)
        .count();
    let spinner_before = live[1].plain_text();
    input.push(InputEvent::Tick);
    wait_for(|| {
        trace
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Live)
            .count()
            > live_before
    })
    .await;
    let ticked = latest_typed_live(&typed.lock().unwrap()).expect("ticked running frame");
    let ticked_band = ticked
        .iter()
        .position(is_painted_band)
        .expect("composer band after tick");
    assert_eq!(
        ticked_band, 2,
        "{width}x{height}: tick keeps exact blank/working/composer order: {ticked:?}"
    );
    assert!(
        is_unpainted_blank(&ticked[0]),
        "{width}x{height}: tick keeps separator above working: {ticked:?}"
    );
    assert_ne!(
        ticked[1].plain_text(),
        spinner_before,
        "{width}x{height}: spinner tick updates the working indicator: {ticked:?}"
    );
    assert!(
        ticked[1].plain_text().contains("working"),
        "{width}x{height}: ticked row remains the working indicator: {ticked:?}"
    );
    assert!(
        !is_unpainted_blank(&ticked[ticked_band - 1]),
        "{width}x{height}: tick never inserts a gap above composer: {ticked:?}"
    );
    assert_eq!(
        trace
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| entry.kind == WriteKind::Committed)
            .count(),
        commits_before,
        "{width}x{height}: spinner ticks commit nothing"
    );

    gate.release();
    wait_for(|| !hl.is_busy()).await;
    input.push(InputEvent::InterruptKey);
    within(async {
        while !handle.is_finished() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    handle.await.expect("terminal task panicked").unwrap();
    assert_eq!(model.requests().len(), 1);
    model.check_exhausted();
    within(hl.shutdown()).await;
}

#[tokio::test]
async fn running_held_turn_places_single_gap_above_working_not_composer_at_widths_and_heights() {
    for (width, height) in [(NARROW, 8), (NARROW, 24), (WIDE, 8), (WIDE, 24)] {
        assert_running_turn_spacing(width, height).await;
    }
}
